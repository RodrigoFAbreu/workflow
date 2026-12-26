//! The parity-harness operations of the forge slice: the `forge.<function>` ops of
//! `workflow-core-parity-shim`, mirroring the `forge_*` wrappers of
//! `rust/parity/adapters/parity_wrappers.py`. Each op runs the optional `setup` steps, sets
//! `PATH`/`TMPDIR` in the process environment from `env` (the shim is single-threaded here),
//! calls the function with the real seams, and answers `{"result": ...}` or
//! `{"raised": "Class: message"}` with the real paths of the `parity` argument, `HOME` and the
//! working directory written `<PARITY>`, `<HOME>` and `<CWD>`.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::fingerprint_ops::Frame;
use crate::forge::{self as fg, Forge, GhLocation, GhRunner, SystemEnviron};
use crate::git::{SystemGit, Timeout};
use crate::pure_state_ops::{json_frame, BadArgs, Call};
use crate::pyfmt::os::py_realpath;
use crate::temp::SystemTempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// The ops that run git or gh: they need an explicit `PATH` list (the no-network guard).
const NEEDS_PATH: &[&str] = &[
    "git",
    "origin_repository",
    "worktree_roots",
    "resolve_gh",
    "default_run",
    "query_forge_pr_facts",
];

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// `_fg_expand`: `{HOME}` and `{CWD}` in every string.
fn expand(v: &Value, home: &str) -> Value {
    match v {
        Value::String(s) => {
            let cwd = std::env::current_dir()
                .map(|d| crate::pyfmt::os::path_text(&d))
                .unwrap_or_default();
            Value::String(s.replace("{HOME}", home).replace("{CWD}", &cwd))
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| expand(x, home)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), expand(x, home)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `_fg_prepare(op, setup, env)`.
fn prepare(op: &str, setup: Option<&Value>, env: Option<&Value>) -> Result<(), BadArgs> {
    let home = home();
    // `shutil.which("git")` on the inherited PATH, before `env` changes it.
    let git = fg::which(&SystemEnviron, "git").map_err(|e| e.message())?;
    if let Some(steps) = setup.filter(|s| !s.is_null()) {
        let steps = expand(steps, &home);
        for step in steps.as_array().ok_or("setup must be a list")? {
            let obj = step.as_object().ok_or("a setup step is an object")?;
            if let Some(p) = obj.get("chmod") {
                use std::os::unix::fs::PermissionsExt;
                let p = p.as_str().ok_or("chmod needs a path")?;
                let mode = obj
                    .get("mode")
                    .and_then(Value::as_u64)
                    .ok_or("chmod needs an int mode")? as u32;
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
                    .map_err(|e| format!("setup: chmod {p}: {e}"))?;
            } else if let Some(d) = obj.get("gitlink") {
                let d = d.as_str().ok_or("gitlink needs a path")?;
                let git = git.as_ref().ok_or("setup: no git on PATH")?;
                std::fs::create_dir_all(d).map_err(|e| format!("setup: mkdir {d}: {e}"))?;
                std::os::unix::fs::symlink(git, Path::new(d).join("git"))
                    .map_err(|e| format!("setup: gitlink {d}: {e}"))?;
            } else {
                crate::gate_policy_history_ops::run_steps(Some(&Value::Array(vec![step.clone()])))?;
            }
        }
    }
    let empty = Map::new();
    let env = match env {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(m)) => m,
        Some(_) => return Err("env must be an object".into()),
    };
    if NEEDS_PATH.contains(&op) && !env.get("PATH").is_some_and(Value::is_array) {
        return Err(format!("forge_{op} needs an explicit env PATH list"));
    }
    for name in ["PATH", "TMPDIR"] {
        let Some(value) = env.get(name) else {
            continue;
        };
        match expand(value, &home) {
            Value::Null => std::env::remove_var(name),
            Value::String(s) => std::env::set_var(name, s),
            Value::Array(items) => {
                let parts: Vec<String> = items
                    .iter()
                    .map(|x| {
                        x.as_str()
                            .map(str::to_owned)
                            .ok_or("a PATH entry is a string")
                    })
                    .collect::<Result<_, _>>()?;
                std::env::set_var(name, parts.join(":"));
            }
            _ => return Err(format!("env {name} must be a string, a list or null")),
        }
    }
    Ok(())
}

/// `_fg_rel`: every string with the real paths replaced (keys stay).
fn rel(v: Value, pairs: &[(String, &str)]) -> Value {
    match v {
        Value::String(mut s) => {
            for (real, token) in pairs {
                s = s.replace(real.as_str(), token);
            }
            Value::String(s)
        }
        Value::Array(a) => Value::Array(a.into_iter().map(|x| rel(x, pairs)).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, x)| (k, rel(x, pairs))).collect()),
        other => other,
    }
}

fn real_text(p: &Path) -> String {
    py_realpath(p)
        .map(|r| crate::pyfmt::os::path_text(&r))
        .unwrap_or_default()
}

/// `_fg_call(op, call, setup, env, parity, extra)`.
fn fg_call(
    c: &Call,
    op: &str,
    call: impl FnOnce(&dyn Fn(&Value) -> Value) -> Result<R<Value>, BadArgs>,
    extra: Option<&dyn Fn() -> Map<String, Value>>,
) -> Result<Option<Frame>, BadArgs> {
    let mut pairs: Vec<(String, &str)> = vec![
        (real_text(Path::new(&home())), "<HOME>"),
        (
            real_text(&std::env::current_dir().map_err(|e| e.to_string())?),
            "<CWD>",
        ),
    ];
    if let Some(Value::String(p)) = c.kwargs.get("parity") {
        if !p.is_empty() {
            pairs.push((real_text(Path::new(p)), "<PARITY>"));
        }
    }
    pairs.sort_by_key(|(real, _)| std::cmp::Reverse(real.chars().count()));
    prepare(op, c.kwargs.get("setup"), c.kwargs.get("env"))?;
    let home = home();
    let x = move |v: &Value| expand(v, &home);
    let mut out = Map::new();
    match call(&x)? {
        Ok(v) => out.insert("result".into(), v),
        Err(e) => out.insert(
            "raised".into(),
            Value::String(format!("{}: {}", e.class_name(), e.message())),
        ),
    };
    if let Some(extra) = extra {
        out.extend(extra());
    }
    let mut out = rel(Value::Object(out), &pairs);
    if op == "temp_roots" {
        // answered sorted after the tokens replace the real paths (DIV-HASH-SEED-ORDER)
        if let Some(Value::Array(items)) = out.get_mut("result") {
            items.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
    }
    Ok(Some(json_frame(&out)))
}

fn path_of(v: &Value, what: &str) -> Result<PathBuf, BadArgs> {
    v.as_str()
        .map(PathBuf::from)
        .ok_or_else(|| format!("{what} must be a string"))
}

fn object_of<'a>(v: &'a Value, what: &str) -> Result<&'a Map<String, Value>, BadArgs> {
    v.as_object()
        .ok_or_else(|| format!("{what} must be an object"))
}

fn path_list(paths: Vec<PathBuf>) -> Value {
    Value::Array(
        paths
            .iter()
            .map(|p| Value::String(crate::pyfmt::os::path_text(p)))
            .collect(),
    )
}

/// The canned `run` of `forge_query_forge_pr_facts`: answers `stdout` to the first call and,
/// to every later one, `ForgeUnavailableError(owner_fails)` when that is given, else
/// `owner_stdout` when given, else `stdout`; records each call.
struct Canned {
    stdout: String,
    owner_stdout: Option<String>,
    owner_fails: Option<String>,
    seen: RefCell<Vec<Value>>,
}

impl GhRunner for Canned {
    fn run(&self, argv: &[Value], timeout: Timeout) -> R<String> {
        let timeout = match timeout {
            Timeout::Int(n) => json!(n),
            Timeout::Float(f) => json!(f),
        };
        let first = self.seen.borrow().is_empty();
        self.seen
            .borrow_mut()
            .push(json!({"argv": argv, "timeout": timeout}));
        if first {
            return Ok(self.stdout.clone());
        }
        if let Some(message) = &self.owner_fails {
            return Err(Error::workflow("ForgeUnavailableError", message.clone()));
        }
        Ok(self
            .owner_stdout
            .clone()
            .unwrap_or_else(|| self.stdout.clone()))
    }
}

/// Run the op `forge.<name>`; `Ok(None)` for a name this layer does not have.
pub fn call(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadArgs> {
    let name = op.strip_prefix("forge.").unwrap_or(op);
    let c = Call { args, kwargs };
    let (git, temp, environ) = (SystemGit::default(), SystemTempRoot, SystemEnviron);
    let f = Forge {
        git: &git,
        temp: &temp,
        environ: &environ,
    };
    let a = |i: usize, n: &str| c.value(Some(i), n);
    match name {
        "gh_argv" => {
            let (repo, commit) = (a(0, "repository")?, a(1, "queried_commit")?);
            let gh = args.get(2).cloned().unwrap_or_else(|| json!("gh"));
            fg_call(
                &c,
                name,
                |_| Ok(Ok(Value::Array(fg::gh_argv(repo, commit, &gh)))),
                None,
            )
        }
        "git" => {
            let (root, list) = (a(0, "repo_root")?, a(1, "args")?);
            fg_call(
                &c,
                name,
                |x| {
                    let root = path_of(&x(root), "repo_root")?;
                    let list: Vec<String> = x(list)
                        .as_array()
                        .ok_or("args must be a list")?
                        .iter()
                        .map(|v| {
                            v.as_str()
                                .map(str::to_owned)
                                .ok_or("args holds a non-string")
                        })
                        .collect::<Result<_, _>>()?;
                    let refs: Vec<&str> = list.iter().map(String::as_str).collect();
                    Ok(fg::git_text(&f, &root, &refs).map(Value::String))
                },
                None,
            )
        }
        "origin_repository" => {
            let root = a(0, "repo_root")?;
            fg_call(
                &c,
                name,
                |x| {
                    let root = path_of(&x(root), "repo_root")?;
                    Ok(fg::origin_repository(&f, &root).map(Value::String))
                },
                None,
            )
        }
        "under" => {
            let (p, q) = (
                path_of(a(0, "path")?, "path")?,
                path_of(a(1, "parent")?, "parent")?,
            );
            fg_call(&c, name, |_| Ok(Ok(Value::Bool(fg::under(&p, &q)))), None)
        }
        "world_writable" => {
            let p = a(0, "path")?;
            fg_call(
                &c,
                name,
                |x| {
                    let p = path_of(&x(p), "path")?;
                    Ok(fg::world_writable(&p).map(Value::Bool))
                },
                None,
            )
        }
        "temp_roots" => fg_call(&c, name, |_| Ok(fg::temp_roots(&f).map(path_list)), None),
        "worktree_roots" => {
            let root = a(0, "repo_root")?;
            fg_call(
                &c,
                name,
                |x| {
                    let root = path_of(&x(root), "repo_root")?;
                    Ok(fg::worktree_roots(&f, &root).map(path_list))
                },
                None,
            )
        }
        "resolve_gh" => {
            let root = a(0, "repo_root")?;
            fg_call(
                &c,
                name,
                |x| {
                    let root = path_of(&x(root), "repo_root")?;
                    Ok(fg::resolve_gh(&f, &root)
                        .map(|g| json!({"path": g.path, "sha256": g.sha256})))
                },
                None,
            )
        }
        "default_run" => {
            let (argv, timeout) = (a(0, "argv")?, a(1, "timeout")?);
            let timeout = Timeout::Int(timeout.as_u64().ok_or("timeout must be an int")?);
            fg_call(
                &c,
                name,
                |x| {
                    let argv = x(argv);
                    let argv = argv.as_array().ok_or("argv must be a list")?;
                    Ok(fg::DefaultRun
                        .run_with(&SystemEnviron, argv, timeout)
                        .map(Value::String))
                },
                None,
            )
        }
        "check_state" => {
            let e = object_of(a(0, "entry")?, "entry")?;
            fg_call(&c, name, |_| Ok(Ok(json!(fg::check_state(e)))), None)
        }
        "check_time" => {
            let v = a(0, "value")?;
            fg_call(
                &c,
                name,
                |_| {
                    Ok(Ok(fg::check_time(v).map_or(Value::Null, |m| {
                        json!(i64::try_from(m).expect("an instant within year 9999"))
                    })))
                },
                None,
            )
        }
        "check_identity" => {
            let e = object_of(a(0, "entry")?, "entry")?;
            fg_call(
                &c,
                name,
                |_| {
                    Ok(Ok(match fg::check_identity(e) {
                        fg::Identity::Check(w, n) => json!(["check", w, n]),
                        fg::Identity::Context(t) => json!(["context", t]),
                    }))
                },
                None,
            )
        }
        "standing_state" => {
            let group: Vec<&Map<String, Value>> = a(0, "group")?
                .as_array()
                .ok_or("group must be a list")?
                .iter()
                .map(|e| object_of(e, "a group entry"))
                .collect::<Result<_, _>>()?;
            if group.is_empty() {
                return Err("group must not be empty".into());
            }
            fg_call(
                &c,
                name,
                |_| Ok(Ok(json!(fg::standing_state(&group)))),
                None,
            )
        }
        "checks" => {
            let r = a(0, "rollup")?;
            fg_call(&c, name, |_| Ok(fg::checks(r)), None)
        }
        "derive" => {
            let r = object_of(a(0, "record")?, "record")?;
            let owner = c.get(Some(1), "owner_type").unwrap_or(&Value::Null);
            fg_call(&c, name, |_| Ok(fg::derive(r, owner)), None)
        }
        "parse_forge_raw" => {
            let (raw, repo, commit) = (a(0, "raw")?, a(1, "repository")?, a(2, "queried_commit")?);
            let owner = c.get(Some(3), "owner_type").unwrap_or(&Value::Null);
            fg_call(
                &c,
                name,
                |_| Ok(fg::parse_forge_raw(raw, repo, commit, owner)),
                None,
            )
        }
        "owner_argv" => {
            let repo = a(0, "repository")?;
            let gh = args.get(1).cloned().unwrap_or_else(|| json!("gh"));
            fg_call(
                &c,
                name,
                |_| Ok(Ok(Value::Array(fg::owner_argv(repo, &gh)))),
                None,
            )
        }
        "parse_owner_raw" => {
            let raw = a(0, "raw")?;
            fg_call(
                &c,
                name,
                |_| {
                    Ok(Ok(
                        fg::parse_owner_raw(raw).map_or(Value::Null, |t| json!(t))
                    ))
                },
                None,
            )
        }
        "query_forge_pr_facts" => {
            let (root, commit) = (a(0, "repo_root")?, a(1, "queried_commit")?);
            let canned = match c.kwargs.get("run") {
                None | Some(Value::Null) => None,
                Some(Value::Object(m)) => {
                    let text = |key: &str| -> Result<Option<String>, BadArgs> {
                        match m.get(key) {
                            None => Ok(None),
                            Some(Value::String(s)) => Ok(Some(s.clone())),
                            Some(_) => Err(format!("run.{key} must be a string")),
                        }
                    };
                    Some(Canned {
                        stdout: text("stdout")?.ok_or("run.stdout must be a string")?,
                        owner_stdout: text("owner_stdout")?,
                        owner_fails: text("owner_fails")?,
                        seen: RefCell::new(Vec::new()),
                    })
                }
                Some(_) => return Err("run must be an object or null".into()),
            };
            let resolve = c.kwargs.get("resolve").filter(|v| !v.is_null()).cloned();
            let extra_fn;
            let extra: Option<&dyn Fn() -> Map<String, Value>> = match &canned {
                Some(k) => {
                    extra_fn = move || {
                        let mut m = Map::new();
                        m.insert("runs".into(), Value::Array(k.seen.borrow().clone()));
                        m
                    };
                    Some(&extra_fn)
                }
                None => None,
            };
            fg_call(
                &c,
                name,
                |x| {
                    let root = path_of(&x(root), "repo_root")?;
                    let fixed = match &resolve {
                        Some(v) => {
                            let v = x(v);
                            let s = |k: &str| {
                                v.get(k)
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                                    .ok_or_else(|| format!("resolve.{k} must be a string"))
                            };
                            Some(GhLocation {
                                path: s("path")?,
                                sha256: s("sha256")?,
                            })
                        }
                        None => None,
                    };
                    let hook = |_: &Path| Ok(fixed.clone().expect("a canned resolve"));
                    let resolve: Option<fg::Resolve> =
                        if fixed.is_some() { Some(&hook) } else { None };
                    let run: &dyn GhRunner = match &canned {
                        Some(k) => k,
                        None => &fg::DefaultRun,
                    };
                    Ok(fg::query_forge_pr_facts(&f, &root, commit, run, resolve))
                },
                extra,
            )
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Else a case could run a `git` or `gh` that is not its own.
    #[test]
    fn a_program_runs_only_with_a_path_of_the_case() {
        for op in NEEDS_PATH {
            for env in [json!(null), json!({}), json!({"PATH": "/bin"})] {
                let refused = prepare(op, None, Some(&env)).unwrap_err();
                assert!(refused.ends_with("needs an explicit env PATH list"));
            }
        }
    }
}
