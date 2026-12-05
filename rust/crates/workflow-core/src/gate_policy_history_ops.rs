//! The parity-harness operations of slice GP-2: the `gate_policy.<function>` ops of
//! `workflow-core-parity-shim` for the git-history half of `workflow_gate_policy`, mirroring the
//! `gp2_*` wrappers of `rust/parity/adapters/parity_wrappers.py`. Every op runs the optional
//! `setup` steps in the working directory, then the call against the real git with one
//! [`GpCache`] for the whole process (Python's module caches). With `twice` the call is made twice
//! and both outcomes come back. Bytes travel as Latin-1 strings.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{Map, Value};

use crate::fingerprint_ops::Frame;
use crate::gate_policy_history::{self as h, Gp, GpCache, History};
use crate::git::{GitRunner, SystemGit};
use crate::pure_state_ops::{json_frame, str_frame, BadArgs, Call};
use crate::pyfmt::os::py_normalize;
use crate::pyfmt::py_truthy;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn latin1(bytes: &[u8]) -> Value {
    Value::String(bytes.iter().map(|b| char::from(*b)).collect())
}

fn exception_text(e: &Error) -> String {
    format!("{}: {}", e.class_name(), e.message())
}

fn frame(r: R<Value>) -> Frame {
    match r {
        Ok(Value::String(s)) => str_frame(s),
        Ok(v) => json_frame(&v),
        Err(e) => Frame {
            tag: "exception",
            payload: exception_text(&e).into_bytes(),
        },
    }
}

/// `_gp2_outcome(call, twice, between)`: with `twice`, the `between` steps run after the first call.
fn outcome(
    twice: bool,
    between: Option<&Value>,
    mut call: impl FnMut() -> R<Value>,
) -> Result<R<Value>, BadArgs> {
    if !twice {
        return Ok(call());
    }
    let mut out = Vec::new();
    for n in 0..2 {
        if n == 1 {
            run_steps(between)?;
        }
        let mut m = Map::new();
        match call() {
            Ok(v) => m.insert("result".into(), v),
            Err(e) => m.insert("raised".into(), Value::String(exception_text(&e))),
        };
        out.push(Value::Object(m));
    }
    Ok(Ok(Value::Array(out)))
}

fn bytes_of(v: &Value) -> Result<Vec<u8>, BadArgs> {
    v.as_str()
        .ok_or("a bytes argument must be a string")?
        .chars()
        .map(|c| u8::try_from(c as u32).map_err(|_| "a byte above U+00FF".to_owned()))
        .collect()
}

/// `_gp2_setup(steps)`.
pub(crate) fn run_steps(steps: Option<&Value>) -> Result<(), BadArgs> {
    let steps = match steps {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Array(s)) => s,
        Some(_) => return Err("setup must be a list".into()),
    };
    let s = |v: Option<&Value>| -> Result<String, BadArgs> {
        v.and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "a setup path must be a string".to_owned())
    };
    let parent = |p: &str| -> Result<(), BadArgs> {
        match Path::new(p).parent() {
            Some(d) if !d.as_os_str().is_empty() => {
                std::fs::create_dir_all(d).map_err(|e| format!("setup: mkdir: {e}"))
            }
            _ => Ok(()),
        }
    };
    for step in steps {
        let Value::Object(step) = step else {
            return Err("a setup step is an object".into());
        };
        if let Some(p) = step.get("write") {
            let p = s(Some(p))?;
            parent(&p)?;
            let data = match (step.get("b64"), step.get("text")) {
                (Some(b), _) => crate::pyfmt::conv::py_b64decode(b)
                    .map_err(|e| format!("setup: b64: {}", e.message()))?,
                (None, Some(Value::String(t))) => t.clone().into_bytes(),
                _ => return Err("a write step needs text or b64".into()),
            };
            std::fs::write(&p, data).map_err(|e| format!("setup: write {p}: {e}"))?;
        } else if let Some(p) = step.get("symlink") {
            let p = s(Some(p))?;
            parent(&p)?;
            std::os::unix::fs::symlink(s(step.get("to"))?, &p)
                .map_err(|e| format!("setup: symlink {p}: {e}"))?;
        } else if let Some(p) = step.get("mkdir") {
            std::fs::create_dir_all(s(Some(p))?).map_err(|e| format!("setup: mkdir: {e}"))?;
        } else if let Some(p) = step.get("remove") {
            let p = s(Some(p))?;
            std::fs::remove_file(&p).map_err(|e| format!("setup: remove {p}: {e}"))?;
        } else if let Some(Value::Array(argv)) = step.get("git") {
            let argv: Vec<&str> = argv.iter().filter_map(Value::as_str).collect();
            let done = std::process::Command::new("git")
                .args(&argv)
                .output()
                .map_err(|e| format!("setup: git: {e}"))?;
            if !done.status.success() {
                return Err(format!("setup: git {argv:?} failed"));
            }
        } else {
            return Err("unknown setup step".into());
        }
    }
    Ok(())
}

fn strs(v: &Value, what: &str) -> Result<Vec<String>, BadArgs> {
    v.as_array()
        .ok_or_else(|| format!("{what} must be a list"))?
        .iter()
        .map(|x| {
            x.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{what} holds a non-string"))
        })
        .collect()
}

fn opt_strs(v: &Value, what: &str) -> Result<Vec<Option<String>>, BadArgs> {
    v.as_array()
        .ok_or_else(|| format!("{what} must be a list"))?
        .iter()
        .map(|x| match x {
            Value::Null => Ok(None),
            Value::String(s) => Ok(Some(s.clone())),
            _ => Err(format!("{what} holds a non-string")),
        })
        .collect()
}

fn opt_string(v: Option<String>) -> Value {
    v.map_or(Value::Null, Value::String)
}

fn pair((a, b): (Value, Value)) -> Value {
    Value::Array(vec![a, b])
}

fn blobs_json(cache: &GpCache, root: &Path) -> Value {
    Value::Object(
        cache
            .blobs_of(root)
            .into_iter()
            .map(|(k, v)| (k, latin1(&v)))
            .collect(),
    )
}

fn blob_map(m: &std::collections::HashMap<String, Option<String>>) -> Value {
    Value::Object(
        m.iter()
            .map(|(k, v)| (k.clone(), opt_string(v.clone())))
            .collect(),
    )
}

fn arg(args: &[Value], i: usize) -> Result<&Value, BadArgs> {
    args.get(i)
        .ok_or_else(|| format!("missing call argument {i}"))
}

fn arg_str(args: &[Value], i: usize) -> Result<String, BadArgs> {
    arg(args, i)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("call argument {i} must be a string"))
}

fn no_history(attr: &str) -> Error {
    Error::builtin(
        "AttributeError",
        format!("'NoneType' object has no attribute '{attr}'"),
    )
}

/// `gp2_history_call`'s dispatch.
fn history_call(
    cx: Gp<'_>,
    root: &Path,
    hist: Option<&Rc<History>>,
    call: &str,
    args: &[Value],
) -> Result<R<Value>, BadArgs> {
    let need = |attr: &str| hist.map(|x| &**x).ok_or_else(|| no_history(attr));
    let hv = hist.map(|x| &**x);
    Ok(match call {
        "gp" => {
            let c = arg_str(args, 0)?;
            need("gp").and_then(|x| x.gp(cx, &c)).map(pair)
        }
        "first_parent_gp" => {
            let c = arg_str(args, 0)?;
            need("first_parent_gp")
                .and_then(|x| x.first_parent_gp(cx, &c))
                .map(pair)
        }
        "other_parents" => {
            let c = arg_str(args, 0)?;
            need("other_parents")
                .and_then(|x| x.other_parents(&c))
                .map(|v| Value::Array(v.into_iter().map(Value::String).collect()))
        }
        "policy_blob" => {
            let c = arg_str(args, 0)?;
            need("policy_blob").map(|x| opt_string(x.policy_blob(&c)))
        }
        "_adoption_digests_held" => {
            let c = arg_str(args, 0)?;
            need("other_parents")
                .and_then(|x| h::adoption_digests_held(cx, x, &c))
                .map(|set| {
                    let mut v: Vec<String> = set.into_iter().collect();
                    v.sort();
                    Value::Array(v.into_iter().map(Value::String).collect())
                })
        }
        "_introduces_adoption" => {
            let c = arg_str(args, 0)?;
            let adoption = arg(args, 1)?;
            // `isinstance` checks come before the history is touched.
            match hv {
                Some(x) => h::introduces_adoption(cx, x, &c, adoption).map(Value::Bool),
                None => {
                    let shaped = adoption
                        .as_object()
                        .is_some_and(|a| a.get("sha256").is_some_and(Value::is_string));
                    if shaped {
                        Err(no_history("other_parents"))
                    } else {
                        Ok(Value::Bool(false))
                    }
                }
            }
        }
        "_check_adoption_change" => {
            let c = arg_str(args, 0)?;
            need("gp")
                .and_then(|x| h::check_adoption_change(cx, x, &c))
                .map(opt_string)
        }
        "_check_floor_change" => {
            let c = arg_str(args, 0)?;
            need("gp")
                .and_then(|x| h::check_floor_change(cx, x, &c))
                .map(opt_string)
        }
        "_merge_bases" => {
            let c = arg_str(args, 0)?;
            let o = arg_str(args, 1)?;
            need("parents")
                .and_then(|x| h::merge_bases(cx, x, &c, &o))
                .map(|v| Value::Array(v.into_iter().map(Value::String).collect()))
        }
        "_range_for_floor" => need("commits")
            .and_then(|x| h::range_for_floor(cx, x))
            .map(|v| Value::Array(v.into_iter().map(Value::String).collect())),
        "_committed_gp" => h::committed_gp(cx, hv).map(pair),
        "observed_file_versions" => {
            let include = py_truthy(arg(args, 0)?);
            h::observed_file_versions(cx, root, hv, include).map(Value::Array)
        }
        "_virtual_floor" => {
            let state = arg(args, 0)?;
            let base = arg(args, 1)?;
            let include = py_truthy(arg(args, 2)?);
            h::virtual_floor(cx, root, state, hv, base, include).map(|(f, o)| {
                Value::Array(vec![
                    f.unwrap_or(Value::Null),
                    Value::Array(o.into_iter().map(Value::String).collect()),
                ])
            })
        }
        other => return Err(format!("unknown call {other:?}")),
    })
}

/// Run the GP-2 op `gate_policy.<name>`; `Ok(None)` when `name` is not one of them.
pub(crate) fn call(name: &str, c: &Call<'_>) -> Result<Option<Frame>, BadArgs> {
    const OPS: [&str; 21] = [
        "_git",
        "_git_text",
        "head_commit",
        "_blob_shas",
        "_prefetch_blobs",
        "_blob",
        "_load_gp",
        "_gp_fields",
        "_history",
        "_History",
        "_commit_trailer",
        "adoption_merge_cause",
        "verify_gate_policy_provenance",
        "assert_gate_policy_fields_unchanged_or_tightened",
        "gate_lowering_event",
        "read_policy_file",
        "working_file_differs_from_head",
        "effective_policy",
        "record_gate_policy_floor",
        "verify_check",
        "clear_caches",
    ];
    if !OPS.contains(&name) {
        return Ok(None);
    }
    let a0 = Some(0);
    let root_text = c.string(a0, "repo_root")?;
    // `Path(repo_root)`.
    let root: PathBuf = py_normalize(Path::new(root_text));
    let root = root.as_path();
    run_steps(c.get(None, "setup"))?;
    let between = c.get(None, "between");
    let git = SystemGit::default();
    let cache = GpCache::new();
    let cx = Gp::new(&git as &dyn GitRunner, &cache);
    let twice = c.get(None, "twice").is_some_and(py_truthy);
    let null = Value::Null;
    let kw = |k: &str| c.get(None, k).unwrap_or(&null);
    let result: R<Value> = match name {
        "_git" => {
            let args = strs(c.value(Some(1), "args")?, "args")?;
            let input = match c.get(None, "input") {
                None | Some(Value::Null) => None,
                Some(v) => Some(bytes_of(v)?),
            };
            let check = c.get(None, "check").is_none_or(py_truthy);
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            h::git(cx, root, &refs, input.as_deref(), check).map(|r| {
                let mut m = Map::new();
                m.insert("returncode".into(), Value::from(r.returncode));
                m.insert("stdout".into(), latin1(&r.stdout));
                m.insert("stderr".into(), latin1(&r.stderr));
                Value::Object(m)
            })
        }
        "_git_text" => {
            let args = strs(c.value(Some(1), "args")?, "args")?;
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            h::git_text(cx, root, &refs).map(Value::String)
        }
        "head_commit" => {
            let head = Value::String("HEAD".into());
            let rev = c.get(None, "rev").unwrap_or(&head);
            h::head_commit(cx, root, rev).map(opt_string)
        }
        "_blob_shas" => {
            let commits = strs(c.value(Some(1), "commits")?, "commits")?;
            let path = py_normalize(Path::new(c.string(Some(2), "path")?));
            h::blob_shas(cx, root, &commits, &path.to_string_lossy())
                .map(|v| Value::Object(v.into_iter().map(|(k, s)| (k, opt_string(s))).collect()))
        }
        "_prefetch_blobs" => {
            let shas = opt_strs(c.value(Some(1), "shas")?, "shas")?;
            outcome(twice, between, || {
                h::prefetch_blobs(cx, root, shas.iter().map(Option::as_deref))?;
                Ok(blobs_json(&cache, root))
            })?
        }
        "_blob" => {
            let sha = c.string(Some(1), "sha")?.to_owned();
            outcome(twice, between, || {
                h::blob(cx, root, &sha).map(|b| latin1(&b))
            })?
        }
        "_load_gp" => {
            let shas = opt_strs(c.value(Some(1), "shas")?, "shas")?;
            let chunk = match c.get(None, "chunk") {
                None | Some(Value::Null) => h::LOAD_GP_CHUNK,
                Some(v) => v
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| *n > 0)
                    .ok_or("chunk must be a positive integer")?,
            };
            h::load_gp(cx, root, shas.iter().map(Option::as_deref), chunk).map(|()| {
                let mut m = Map::new();
                m.insert(
                    "gp".into(),
                    Value::Object(
                        cache
                            .gp_entries_of(root)
                            .into_iter()
                            .map(|(k, v)| (k, pair(v)))
                            .collect(),
                    ),
                );
                m.insert(
                    "blobs".into(),
                    Value::Array(
                        cache
                            .blobs_of(root)
                            .into_keys()
                            .map(Value::String)
                            .collect(),
                    ),
                );
                Value::Object(m)
            })
        }
        "_gp_fields" => {
            let blob = match c.value(Some(1), "blob_sha")? {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                _ => return Err("blob_sha must be a string or null".into()),
            };
            outcome(twice, between, || {
                h::gp_fields(cx, root, blob.as_deref()).map(pair)
            })?
        }
        "_history" => h::history(cx, root, kw("head")).map(|hist| match hist {
            None => Value::Null,
            Some(x) => {
                let mut m = Map::new();
                m.insert("head".into(), Value::String(x.head.clone()));
                m.insert(
                    "commits".into(),
                    Value::Array(x.commits.iter().cloned().map(Value::String).collect()),
                );
                m.insert(
                    "parents".into(),
                    Value::Object(
                        x.parents
                            .iter()
                            .map(|(k, v)| {
                                (
                                    k.clone(),
                                    Value::Array(v.iter().cloned().map(Value::String).collect()),
                                )
                            })
                            .collect(),
                    ),
                );
                m.insert("state_blobs".into(), blob_map(x.state_blobs()));
                m.insert("policy_blobs".into(), blob_map(x.policy_blobs()));
                m.insert(
                    "blobs".into(),
                    Value::Array(
                        cache
                            .blobs_of(root)
                            .into_keys()
                            .map(Value::String)
                            .collect(),
                    ),
                );
                Value::Object(m)
            }
        }),
        "_History" => {
            let call = c.string(Some(1), "call")?.to_owned();
            let empty = Vec::new();
            let args = match c.get(Some(2), "args") {
                None | Some(Value::Null) => &empty,
                Some(Value::Array(a)) => a,
                Some(_) => return Err("args must be a list".into()),
            };
            match h::history(cx, root, kw("head")) {
                Err(e) => Err(e),
                Ok(hist) => {
                    let hist = hist.as_ref();
                    let mut bad = None;
                    let r = outcome(twice, between, || {
                        match history_call(cx, root, hist, &call, args) {
                            Ok(r) => r,
                            Err(b) => {
                                bad = Some(b);
                                Ok(Value::Null)
                            }
                        }
                    })?;
                    if let Some(b) = bad {
                        return Err(b);
                    }
                    r
                }
            }
        }
        "_commit_trailer" => {
            let commit = c.string(Some(1), "commit")?;
            let key = c.string(Some(2), "key")?;
            h::commit_trailer(cx, root, commit, key).map(opt_string)
        }
        "adoption_merge_cause" => outcome(twice, between, || {
            h::adoption_merge_cause(cx, root, kw("head"))
        })?,
        "verify_gate_policy_provenance" => outcome(twice, between, || {
            h::verify_gate_policy_provenance(cx, root, kw("head"))
        })?,
        "assert_gate_policy_fields_unchanged_or_tightened" => {
            let commit = c.value(Some(1), "commit")?;
            outcome(twice, between, || {
                h::assert_gate_policy_fields_unchanged_or_tightened(cx, root, commit)
                    .map(|()| Value::Null)
            })?
        }
        "gate_lowering_event" => outcome(twice, between, || {
            h::gate_lowering_event(cx, root, kw("head"))
        })?,
        "read_policy_file" => h::read_policy_file(root),
        "working_file_differs_from_head" => {
            h::working_file_differs_from_head(cx, root).map(Value::Bool)
        }
        "effective_policy" => {
            let state = kw("state");
            let ignore = c.get(None, "ignore_file").is_some_and(py_truthy);
            outcome(twice, between, || {
                h::effective_policy(cx, root, state, ignore)
            })?
        }
        "record_gate_policy_floor" => {
            let state = c.value(Some(1), "state")?;
            let now = c.value(Some(2), "now")?;
            outcome(twice, between, || {
                h::record_gate_policy_floor(cx, root, state, now).map(|r| {
                    let mut m = Map::new();
                    m.insert("same".into(), Value::Bool(r.is_none()));
                    m.insert("state".into(), r.unwrap_or_else(|| state.clone()));
                    Value::Object(m)
                })
            })?
        }
        "verify_check" => outcome(twice, between, || {
            h::verify_check(cx, root, kw("state"))
                .map(|(s, d)| Value::Array(vec![Value::String(s), Value::String(d)]))
        })?,
        "clear_caches" => (|| {
            let sizes = |cache: &GpCache| {
                let (b, g, x) = cache.sizes();
                Value::Array(vec![b.into(), g.into(), x.into()])
            };
            let first = h::effective_policy(cx, root, &Value::Null, false)?;
            let filled = sizes(&cache);
            cache.clear();
            let cleared = sizes(&cache);
            let second = h::effective_policy(cx, root, &Value::Null, false)?;
            let mut m = Map::new();
            m.insert("filled".into(), filled);
            m.insert("cleared".into(), cleared);
            m.insert("again".into(), sizes(&cache));
            m.insert("same".into(), Value::Bool(first == second));
            Ok(Value::Object(m))
        })(),
        _ => return Ok(None),
    };
    Ok(Some(frame(result)))
}
