//! The parity shim's ops for step 2c-alpha (`git.<function>`): one op per ported function of
//! [`crate::fingerprint_git`], taking the JSON arguments of the Python wrappers in
//! `rust/parity/adapters/parity_wrappers.py` (`fg_*`) and answering the frame they would print.
//!
//! The wrappers hold the answer shapes that JSON cannot carry: a `frozenset` is answered as a list
//! sorted by the compact JSON text of its members (its order follows the hash seed, so it is
//! never compared as Python iterates it), a mapping as the list of its `[key, value]` pairs in
//! insertion order (a key may be an `int`, `bool` or `null`), a `NamedTuple` as an object.
//!
//! A case builds its repository with the harness's `repo` fixture, which cannot carry a symlink,
//! an executable file or a submodule in a commit tree. The optional `setup` argument lists steps run
//! by the same rules in both wrappers before the call: `tree_commit` adds such entries on top of a
//! revision and points a ref at the new commit, `symlink` puts a link in the worktree (replacing
//! what is there) and `write` writes a file whose text may name `{root}` and `{head}`.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Map, Value};

use crate::errors::WorkflowError;
use crate::fingerprint_git as fg;
use crate::fingerprint_worktree as fw;
use crate::git::SystemGit;
use crate::json::compact_sorted_bytes;
use crate::parity_ops::{bad, frame, null, Args, BadRequest, Frame};
use crate::pyfmt::ops::PyDict;
use crate::pyfmt::setorder::frozenset_of;
use crate::pyfmt::setorder::OrderedSet;
use crate::temp::FixedRootTemp;
use crate::wferr::Error;

const KW: usize = usize::MAX;

fn json(v: Value) -> Frame {
    Frame::Json(v)
}

fn strs(items: impl IntoIterator<Item = String>) -> Value {
    Value::Array(items.into_iter().map(Value::String).collect())
}

/// The members of a `frozenset`, in the order the wrappers answer them.
fn canon_sorted(values: Vec<Value>) -> Value {
    let mut keyed: Vec<(Vec<u8>, Value)> = values
        .into_iter()
        .map(|v| (compact_sorted_bytes(&v).unwrap_or_default(), v))
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    Value::Array(keyed.into_iter().map(|(_, v)| v).collect())
}

/// A mapping as its `[key, value]` pairs in insertion order.
fn pairs(d: &PyDict) -> Value {
    Value::Array(
        d.items()
            .iter()
            .map(|(k, v)| Value::Array(vec![k.clone(), v.clone()]))
            .collect(),
    )
}

fn plan_classification_value(c: &fg::PlanClassification) -> Value {
    let mut m = Map::new();
    m.insert("protected".into(), canon_sorted(c.protected.order()));
    m.insert("excluded_paths".into(), pairs(&c.excluded_paths));
    m.insert("excluded_prefixes".into(), pairs(&c.excluded_prefixes));
    Value::Object(m)
}

fn metadata_value(m: &fg::PlanStageMetadata) -> Value {
    let mut o = Map::new();
    o.insert("work_item_id".into(), m.work_item_id.clone().into());
    o.insert("work_item_type".into(), m.work_item_type.clone().into());
    o.insert("plan_path".into(), m.plan_path.clone().into());
    o.insert("registry_path".into(), m.registry_path.clone().into());
    o.insert("mapping_path".into(), m.mapping_path.clone().into());
    o.insert("base_commit".into(), m.base_commit.clone());
    o.insert("plan_revision".into(), m.plan_revision.clone());
    o.insert(
        "protected_paths".into(),
        canon_sorted(m.protected_paths.order()),
    );
    o.insert("excluded_paths".into(), pairs(&m.excluded_paths));
    o.insert("excluded_prefixes".into(), pairs(&m.excluded_prefixes));
    Value::Object(o)
}

fn commit_plan_value(p: &fg::PlanApprovalCommitPlan) -> Value {
    let mut o = Map::new();
    o.insert("paths".into(), Value::Array(p.paths.clone()));
    o.insert(
        "artifacts_declaration_path".into(),
        p.artifacts_declaration_path
            .clone()
            .map_or(Value::Null, Value::String),
    );
    o.insert(
        "artifacts_declaration_sha256".into(),
        p.artifacts_declaration_sha256
            .clone()
            .map_or(Value::Null, Value::String),
    );
    o.insert(
        "protected_paths".into(),
        Value::Array(p.protected_paths.clone()),
    );
    o.insert("removal_paths".into(), strs(p.removal_paths.clone()));
    Value::Object(o)
}

fn exception(e: impl Into<Error>) -> Frame {
    frame::<()>(Err(e.into()), null)
}

/// `frozenset(x)` of an op argument: the `TypeError` Python's own `frozenset` raises is the answer.
pub(crate) fn set_arg(
    a: &Args<'_>,
    i: usize,
    name: &str,
) -> Result<Result<OrderedSet, WorkflowError>, BadRequest> {
    Ok(frozenset_of(a.raw(i, name)?))
}

/// `dict(x)` of an op argument.
pub(crate) fn dict_arg(
    a: &Args<'_>,
    i: usize,
    name: &str,
) -> Result<Result<PyDict, WorkflowError>, BadRequest> {
    Ok(PyDict::of(a.raw(i, name)?))
}

/// A mapping argument of the direct classifier ops whose keys the Python never validates: the
/// prefix keys must be strings (a non-string prefix is a `TypeError` of `startswith` there, which
/// no loader can produce).
pub(crate) fn prefix_arg(
    a: &Args<'_>,
    i: usize,
    name: &str,
) -> Result<Result<PyDict, WorkflowError>, BadRequest> {
    let d = dict_arg(a, i, name)?;
    if let Ok(d) = &d {
        if d.items().iter().any(|(k, _)| !k.is_string()) {
            return bad(format!("{}: {name} keys must be strings", a.op));
        }
    }
    Ok(d)
}

/// The four mappings of an implementation-stage call starting at argument `first`
/// (`protected_paths`, `protected_prefixes`, `excluded_paths`, `excluded_prefixes`), each built by
/// `dict(x)` in that order; the prefix keys must be strings (see [`prefix_arg`]).
pub(crate) fn impl_class_arg(
    a: &Args<'_>,
    first: usize,
) -> Result<Result<fg::ImplementationClassification, WorkflowError>, BadRequest> {
    let protected_paths = dict_arg(a, first, "protected_paths")?;
    let protected_prefixes = prefix_arg(a, first + 1, "protected_prefixes")?;
    let excluded_paths = dict_arg(a, first + 2, "excluded_paths")?;
    let excluded_prefixes = prefix_arg(a, first + 3, "excluded_prefixes")?;
    Ok((|| {
        Ok(fg::ImplementationClassification {
            protected_paths: protected_paths?,
            protected_prefixes: protected_prefixes?,
            excluded_paths: excluded_paths?,
            excluded_prefixes: excluded_prefixes?,
        })
    })())
}

macro_rules! tri {
    ($r:expr) => {
        match $r {
            Ok(v) => v,
            Err(e) => return Ok(Some(exception(e))),
        }
    };
}

// ---------------------------------------------------------------------------------------------
// The `setup` steps
// ---------------------------------------------------------------------------------------------

fn git_out(
    repo_root: &Path,
    envs: &[(&str, String)],
    args: &[&str],
    stdin: Option<&[u8]>,
) -> Result<String, BadRequest> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(repo_root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| BadRequest(format!("setup: git {args:?}: {e}")))?;
    if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
        use std::io::Write;
        pipe.write_all(data)
            .map_err(|e| BadRequest(format!("setup: git {args:?}: {e}")))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| BadRequest(format!("setup: git {args:?}: {e}")))?;
    if !out.status.success() {
        return bad(format!(
            "setup: git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// One `tree_commit` step: `from`'s tree plus the entries (`{path, mode, text}` or
/// `{path, mode, sha}`, or `{path, remove: true}`), committed on top of `from` and pointed at by
/// `ref`. Plumbing only, with a private index, fixed dates and no hooks.
fn tree_commit(repo_root: &Path, step: &Map<String, Value>) -> Result<(), BadRequest> {
    let text = |k: &str| {
        step.get(k)
            .and_then(Value::as_str)
            .ok_or_else(|| BadRequest(format!("setup: tree_commit needs {k}")))
    };
    let (ref_name, from) = (text("ref")?, text("from")?);
    let entries = step
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| BadRequest("setup: tree_commit needs entries".into()))?;
    let index = repo_root.join(".git").join("parity-setup-index");
    let index_env = ("GIT_INDEX_FILE", index.to_string_lossy().into_owned());
    let envs = [index_env.clone()];
    git_out(repo_root, &envs, &["read-tree", from], None)?;
    for entry in entries {
        let e = entry
            .as_object()
            .ok_or_else(|| BadRequest("setup: an entry must be an object".into()))?;
        let path = e
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| BadRequest("setup: an entry needs a path".into()))?;
        if e.get("remove") == Some(&Value::Bool(true)) {
            git_out(
                repo_root,
                &envs,
                &["update-index", "--force-remove", "--", path],
                None,
            )?;
            continue;
        }
        let mode = e
            .get("mode")
            .and_then(Value::as_str)
            .ok_or_else(|| BadRequest("setup: an entry needs a mode".into()))?;
        let sha = match (
            e.get("sha").and_then(Value::as_str),
            e.get("text").and_then(Value::as_str),
        ) {
            (Some(sha), _) => sha.to_owned(),
            (None, Some(t)) => git_out(
                repo_root,
                &[],
                &["hash-object", "-w", "--stdin"],
                Some(t.as_bytes()),
            )?,
            _ => return bad("setup: an entry needs sha or text"),
        };
        git_out(
            repo_root,
            &envs,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("{mode},{sha},{path}"),
            ],
            None,
        )?;
    }
    let tree = git_out(repo_root, &envs, &["write-tree"], None)?;
    let stamp = "@946684800 +0000".to_owned();
    let cenv = [
        ("GIT_AUTHOR_DATE", stamp.clone()),
        ("GIT_COMMITTER_DATE", stamp),
    ];
    let parent = git_out(repo_root, &[], &["rev-parse", from], None)?;
    let commit = git_out(
        repo_root,
        &cenv,
        &["commit-tree", &tree, "-p", &parent, "-m", "tree commit"],
        None,
    )?;
    git_out(repo_root, &[], &["update-ref", ref_name, &commit], None)?;
    let _ = std::fs::remove_file(&index);
    Ok(())
}

fn run_setup(a: &Args<'_>, repo_root: &Path) -> Result<(), BadRequest> {
    let steps = match a.opt(KW, "setup") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Array(steps)) => steps,
        Some(_) => return bad(format!("{}: setup must be a list", a.op)),
    };
    run_steps(a.op, steps, repo_root)
}

/// The `setup` steps of `op` (see [`run_setup`]), run in `repo_root`'s working directory.
pub(crate) fn run_steps(op: &str, steps: &[Value], repo_root: &Path) -> Result<(), BadRequest> {
    for step in steps {
        if let Some(spec) = step.get("tree_commit").and_then(Value::as_object) {
            tree_commit(repo_root, spec)?;
        } else if let Some(spec) = step.get("symlink").and_then(Value::as_object) {
            symlink_step(spec)?;
        } else if let Some(spec) = step.get("write").and_then(Value::as_object) {
            write_step(repo_root, spec)?;
        } else if let Some(args) = step.get("git").and_then(Value::as_array) {
            let Some(args) = args
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<&str>>>()
            else {
                return bad(format!("{}: setup git arguments must be strings", op));
            };
            git_out(repo_root, &[], &args, None)?;
        } else if let Some(spec) = step.get("chmod").and_then(Value::as_object) {
            chmod_step(spec)?;
        } else if let Some(spec) = step.get("rm").and_then(Value::as_object) {
            let path = Path::new(step_text(spec, "path")?);
            match std::fs::symlink_metadata(path) {
                Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
                Ok(_) => std::fs::remove_file(path),
                Err(_) => Ok(()),
            }
            .map_err(|e| BadRequest(format!("setup: {e}")))?;
        } else if let Some(spec) = step.get("mkdir").and_then(Value::as_object) {
            std::fs::create_dir_all(step_text(spec, "path")?)
                .map_err(|e| BadRequest(format!("setup: {e}")))?;
        } else if let Some(spec) = step.get("mkfifo").and_then(Value::as_object) {
            mkfifo_step(spec)?;
        } else {
            return bad(format!("{}: unknown setup step", op));
        }
    }
    Ok(())
}

fn step_text<'a>(spec: &'a Map<String, Value>, key: &str) -> Result<&'a str, BadRequest> {
    spec.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| BadRequest(format!("setup: a step needs {key}")))
}

/// `symlink`: a link at `path` replacing whatever is there.
fn symlink_step(spec: &Map<String, Value>) -> Result<(), BadRequest> {
    let path = Path::new(step_text(spec, "path")?);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| BadRequest(format!("setup: {e}")))?;
    }
    if std::fs::symlink_metadata(path).is_ok() {
        std::fs::remove_file(path).map_err(|e| BadRequest(format!("setup: {e}")))?;
    }
    std::os::unix::fs::symlink(OsStr::from_bytes(&step_bytes(spec, "target")?), path)
        .map_err(|e| BadRequest(format!("setup: {e}")))
}

/// A step's text as bytes: `<key>_latin1` (every character one byte, for what UTF-8 cannot carry)
/// or `<key>` (UTF-8).
fn step_bytes(spec: &Map<String, Value>, key: &str) -> Result<Vec<u8>, BadRequest> {
    match spec.get(&format!("{key}_latin1")).and_then(Value::as_str) {
        Some(text) => latin1_bytes(text, &format!("setup: {key}_latin1")),
        None => Ok(step_text(spec, key)?.as_bytes().to_vec()),
    }
}

/// `mkfifo`: `os.mkfifo(path)` (the parent directories are made).
fn mkfifo_step(spec: &Map<String, Value>) -> Result<(), BadRequest> {
    let path = Path::new(step_text(spec, "path")?);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| BadRequest(format!("setup: {e}")))?;
    }
    let status = Command::new("mkfifo")
        .arg(path)
        .status()
        .map_err(|e| BadRequest(format!("setup: mkfifo: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        bad("setup: mkfifo failed")
    }
}

/// `chmod`: `os.chmod(path, mode)` (an octal text).
fn chmod_step(spec: &Map<String, Value>) -> Result<(), BadRequest> {
    use std::os::unix::fs::PermissionsExt;
    let text = step_text(spec, "mode")?;
    let mode = u32::from_str_radix(text.strip_prefix("0o").unwrap_or(text), 8)
        .map_err(|e| BadRequest(format!("setup: {e}")))?;
    std::fs::set_permissions(
        step_text(spec, "path")?,
        std::fs::Permissions::from_mode(mode),
    )
    .map_err(|e| BadRequest(format!("setup: {e}")))
}

/// `write`: a file at `path` whose text may name `{root}` and `{head}`.
fn write_step(repo_root: &Path, spec: &Map<String, Value>) -> Result<(), BadRequest> {
    let path = Path::new(step_text(spec, "path")?);
    let mut text = step_bytes(spec, "text")?;
    let replace = |text: Vec<u8>, key: &[u8], value: &str| -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < text.len() {
            if text[i..].starts_with(key) {
                out.extend_from_slice(value.as_bytes());
                i += key.len();
            } else {
                out.push(text[i]);
                i += 1;
            }
        }
        out
    };
    if text.windows(6).any(|w| w == b"{root}") {
        let root = git_out(repo_root, &[], &["rev-parse", "--show-toplevel"], None)?;
        text = replace(text, b"{root}", &root);
    }
    if text.windows(6).any(|w| w == b"{head}") {
        let head = git_out(repo_root, &[], &["rev-parse", "HEAD"], None)?;
        text = replace(text, b"{head}", &head);
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| BadRequest(format!("setup: {e}")))?;
    }
    std::fs::write(path, text).map_err(|e| BadRequest(format!("setup: {e}")))
}

// ---------------------------------------------------------------------------------------------
// The ops
// ---------------------------------------------------------------------------------------------

/// Runs one op of step 2c-alpha. `Ok(None)` is not one of its ops.
pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let a = Args { op, args, kwargs };
    let Some(name) = op.strip_prefix("git.") else {
        return Ok(None);
    };
    let git = SystemGit::default();
    let f = match name {
        "load_workflow_state_work_items" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            frame(
                fg::load_workflow_state_work_items(&git, root, a.optional_string(1, "at_commit")?),
                |(wi, active)| json(Value::Array(vec![wi, active])),
            )
        }
        "load_plan_revision" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            frame(
                fg::load_plan_revision(
                    &git,
                    root,
                    a.string(1, "registry_path")?,
                    a.string(2, "plan_path")?,
                    a.optional_string(3, "at_commit")?,
                ),
                json,
            )
        }
        "load_plan_stage_classification" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            frame(
                fg::load_plan_stage_classification(
                    &git,
                    root,
                    a.string(1, "artifacts_path")?,
                    a.optional_string(2, "at_commit")?,
                ),
                |c| json(plan_classification_value(&c)),
            )
        }
        "load_implementation_stage_classification" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            frame(
                fg::load_implementation_stage_classification(
                    &git,
                    root,
                    a.string(1, "artifacts_path")?,
                    a.optional_string(2, "at_commit")?,
                ),
                |c| {
                    let mut o = Map::new();
                    o.insert("protected_paths".into(), pairs(&c.protected_paths));
                    o.insert("protected_prefixes".into(), pairs(&c.protected_prefixes));
                    o.insert("excluded_paths".into(), pairs(&c.excluded_paths));
                    o.insert("excluded_prefixes".into(), pairs(&c.excluded_prefixes));
                    json(Value::Object(o))
                },
            )
        }
        "resolve_plan_stage_metadata" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let id = tri!(id_arg(&a, 1)?);
            frame(
                fg::resolve_plan_stage_metadata(
                    &git,
                    root,
                    &id,
                    a.optional_string(2, "at_commit")?,
                ),
                |m| json(metadata_value(&m)),
            )
        }
        "resolve_plan_stage_approval_commit_paths" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let id = tri!(id_arg(&a, 1)?);
            frame(
                fg::resolve_plan_stage_approval_commit_paths(
                    &git,
                    root,
                    &id,
                    a.string(2, "state_path")?,
                ),
                |p| json(commit_plan_value(&p)),
            )
        }
        "plan_approval_removal_paths" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let current = tri!(set_arg(&a, 2, "current_protected")?);
            frame(
                fg::plan_approval_removal_paths(
                    &git,
                    root,
                    a.string(1, "artifacts_rel")?,
                    &current,
                ),
                |p| json(strs(p)),
            )
        }
        "changed_tracked_paths_between" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            frame(
                fg::changed_tracked_paths_between(
                    &git,
                    root,
                    a.string(1, "base_full")?,
                    a.string(2, "target")?,
                ),
                |p| json(strs(p)),
            )
        }
        "assert_all_changed_paths_classified_commit" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let class = fg::PlanClassification {
                protected: tri!(set_arg(&a, 3, "protected")?),
                excluded_paths: tri!(dict_arg(&a, 4, "excluded_paths")?),
                excluded_prefixes: tri!(prefix_arg(&a, 5, "excluded_prefixes")?),
            };
            frame(
                fg::assert_all_changed_paths_classified_commit(
                    &git,
                    root,
                    a.string(1, "base_full")?,
                    a.string(2, "commit")?,
                    &class,
                ),
                null,
            )
        }
        "compute_review_content_manifest_plan_stage_commit" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let protected = tri!(set_arg(&a, 2, "protected")?);
            frame(
                fg::compute_review_content_manifest_plan_stage_commit(
                    &git,
                    root,
                    a.string(1, "commit")?,
                    &protected,
                ),
                |m| json(Value::Array(m)),
            )
        }
        "compute_review_content_id_plan_stage_at_commit" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            // a Python caller builds the three sets before the call, so their errors come first;
            // then `validate_work_item_id` and `validate_work_item_type`, the function's own first calls
            let class = fg::PlanClassification {
                protected: tri!(set_arg(&a, 6, "protected")?),
                excluded_paths: tri!(dict_arg(&a, 7, "excluded_paths")?),
                excluded_prefixes: tri!(prefix_arg(&a, 8, "excluded_prefixes")?),
            };
            tri!(crate::fingerprint::validate_work_item_id(
                a.raw(4, "work_item_id")?
            ));
            tri!(crate::fingerprint::validate_work_item_type(
                a.raw(3, "work_item_type")?
            ));
            frame(
                fg::compute_review_content_id_plan_stage_at_commit(
                    &git,
                    root,
                    a.raw(1, "base")?,
                    a.string(2, "commit")?,
                    a.string(3, "work_item_type")?,
                    a.string(4, "work_item_id")?,
                    a.raw(5, "plan_revision")?,
                    &class,
                ),
                |(digest, projection)| json(Value::Array(vec![digest.into(), projection])),
            )
        }
        "compute_review_content_id_plan_stage_at_commit_for_work_item" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let id = tri!(id_arg(&a, 1)?);
            frame(
                fg::compute_review_content_id_plan_stage_at_commit_for_work_item(
                    &git,
                    root,
                    &id,
                    a.string(2, "commit")?,
                    a.optional_string(3, "base")?,
                ),
                |(digest, projection)| json(Value::Array(vec![digest.into(), projection])),
            )
        }
        "changed_tracked_paths" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            frame(
                fg::changed_tracked_paths(&git, root, a.string(1, "base_full")?),
                |p| json(strs(p)),
            )
        }
        "untracked_paths" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            frame(fg::untracked_paths(&git, root), |p| json(strs(p)))
        }
        "implementation_stage_protected_changed_paths" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let class = tri!(impl_class_arg(&a, 2)?);
            frame(
                fg::implementation_stage_protected_changed_paths(
                    &git,
                    root,
                    a.string(1, "base_full")?,
                    &class,
                ),
                |p| json(strs(p)),
            )
        }
        "compute_review_content_manifest_implementation_stage_commit" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let class = tri!(impl_class_arg(&a, 3)?);
            frame(
                fg::compute_review_content_manifest_implementation_stage_commit(
                    &git,
                    root,
                    a.string(1, "base_full")?,
                    a.string(2, "commit")?,
                    &class,
                ),
                |m| json(Value::Array(m)),
            )
        }
        "compute_review_content_id_implementation_stage_at_commit" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            // a Python caller builds the four mappings before the call, so their errors come first;
            // then `validate_work_item_id` and `validate_work_item_type`, the function's own first calls
            let class = tri!(impl_class_arg(&a, 5)?);
            tri!(crate::fingerprint::validate_work_item_id(
                a.raw(4, "work_item_id")?
            ));
            tri!(crate::fingerprint::validate_work_item_type(
                a.raw(3, "work_item_type")?
            ));
            frame(
                fg::compute_review_content_id_implementation_stage_at_commit(
                    &git,
                    root,
                    a.raw(1, "base")?,
                    a.raw(2, "commit")?,
                    a.string(3, "work_item_type")?,
                    a.string(4, "work_item_id")?,
                    &class,
                ),
                |(digest, projection)| json(Value::Array(vec![digest.into(), projection])),
            )
        }
        // what `workflow_state.approval_review_content_id(stage="implementation")` runs: the worktree's
        // declaration is loaded, then the commit-source id is computed over what it returned
        "compute_review_content_id_implementation_stage_at_commit_for_declaration" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let class = tri!(fg::load_implementation_stage_classification(
                &git,
                root,
                a.string(1, "artifacts_path")?,
                None,
            ));
            frame(
                fg::compute_review_content_id_implementation_stage_at_commit(
                    &git,
                    root,
                    a.raw(2, "base")?,
                    a.raw(3, "commit")?,
                    a.string(4, "work_item_type")?,
                    a.string(5, "work_item_id")?,
                    &class,
                ),
                |(digest, projection)| json(Value::Array(vec![digest.into(), projection])),
            )
        }
        // the manifest text from the four mappings of a declaration (`dict(x)` of each argument)
        "render_manifest_md_implementation_stage" => {
            let fields = |name: &str| -> Result<Option<String>, BadRequest> {
                Ok(a.opt(KW, name)
                    .filter(|v| !v.is_null())
                    .map(crate::pyfmt::py_str_value))
            };
            let f = crate::fingerprint::ManifestFields {
                bundle_id: fields("bundle_id")?,
                work_item_id: fields("work_item_id")?,
                work_item_type: fields("work_item_type")?,
                plan_revision: None,
                base_commit: fields("base_commit")?,
                reviewed_implementation_head: fields("reviewed_implementation_head")?,
                implementation_revision: fields("implementation_revision")?,
                worktree_root: fields("worktree_root")?,
                generation_head: fields("generation_head")?,
            };
            let paths = tri!(dict_arg(&a, 1, "protected_paths")?);
            let prefixes = tri!(dict_arg(&a, 2, "protected_prefixes")?);
            let excluded = tri!(dict_arg(&a, 3, "excluded_paths")?);
            let excluded_prefixes = tri!(dict_arg(&a, 4, "excluded_prefixes")?);
            frame::<String>(
                crate::fingerprint::render_manifest_md_implementation_stage(
                    a.string(0, "review_content_id")?,
                    &paths,
                    &prefixes,
                    &excluded,
                    &excluded_prefixes,
                    &f,
                )
                .map_err(Error::from),
                Frame::Str,
            )
        }
        // `list(frozenset(src) - frozenset(excluded))`: the order CPython 3.14 iterates a set difference
        "set_difference" => {
            let src = tri!(set_arg(&a, 0, "src")?);
            let excluded = tri!(set_arg(&a, 1, "excluded")?);
            json(Value::Array(src.difference(&excluded)))
        }
        "current_worktree_root_and_head" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            frame(fg::current_worktree_root_and_head(&git, root), |(r, h)| {
                json(Value::Array(vec![r.into(), h.into()]))
            })
        }
        "assert_local_generation_matches" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let require = match a.opt(2, "require_metadata") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return bad(
                        "git.assert_local_generation_matches: require_metadata must be a bool",
                    )
                }
            };
            frame(
                fg::assert_local_generation_matches(
                    &git,
                    root,
                    a.string(1, "manifest_path")?,
                    require,
                ),
                null,
            )
        }
        "assert_functional_review_not_already_consumed" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let id = tri!(id_arg(&a, 1)?);
            frame(
                fg::assert_functional_review_not_already_consumed(&git, root, &id),
                null,
            )
        }
        "mark_functional_review_consumed" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let id = tri!(id_arg(&a, 1)?);
            // the temp file is named by the counter 00000001, ... (D-005); the wrapper patches the same
            let fixed = FixedRootTemp::new(".");
            frame(
                fg::mark_functional_review_consumed(&git, &fixed, root, &id),
                null,
            )
        }
        // ---- step 2c-gamma: the worktree-source functions
        "snapshot_worktree" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            frame(
                fw::snapshot_worktree(&git, root, a.raw(1, "rel_path")?),
                json,
            )
        }
        "hash_blob_bytes" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let data = latin1_arg(a.string(1, "data_latin1")?)?;
            frame(
                crate::git_fingerprint::hash_blob_bytes(&git, root, &data),
                Frame::Str,
            )
        }
        "assert_all_changed_paths_classified_worktree" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let class = fg::PlanClassification {
                protected: tri!(set_arg(&a, 2, "protected")?),
                excluded_paths: tri!(dict_arg(&a, 3, "excluded_paths")?),
                excluded_prefixes: tri!(prefix_arg(&a, 4, "excluded_prefixes")?),
            };
            frame(
                fw::assert_all_changed_paths_classified_worktree(
                    &git,
                    root,
                    a.string(1, "base_full")?,
                    &class,
                ),
                null,
            )
        }
        "compute_review_content_manifest_plan_stage_worktree" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let protected = tri!(set_arg(&a, 1, "protected")?);
            frame(
                fw::compute_review_content_manifest_plan_stage_worktree(&git, root, &protected),
                |m| json(Value::Array(m)),
            )
        }
        "compute_review_content_id_plan_stage" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            // a Python caller builds the three sets before the call, so their errors come first;
            // then `validate_work_item_id` and `validate_work_item_type`, the function's own first calls
            let class = fg::PlanClassification {
                protected: tri!(set_arg(&a, 5, "protected")?),
                excluded_paths: tri!(dict_arg(&a, 6, "excluded_paths")?),
                excluded_prefixes: tri!(prefix_arg(&a, 7, "excluded_prefixes")?),
            };
            tri!(crate::fingerprint::validate_work_item_id(
                a.raw(3, "work_item_id")?
            ));
            tri!(crate::fingerprint::validate_work_item_type(
                a.raw(2, "work_item_type")?
            ));
            frame(
                fw::compute_review_content_id_plan_stage(
                    &git,
                    root,
                    a.raw(1, "base")?,
                    a.string(2, "work_item_type")?,
                    a.string(3, "work_item_id")?,
                    a.raw(4, "plan_revision")?,
                    &class,
                ),
                |(digest, projection)| json(Value::Array(vec![digest.into(), projection])),
            )
        }
        "compute_review_content_id_plan_stage_for_work_item" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let id = tri!(id_arg(&a, 1)?);
            frame(
                fw::compute_review_content_id_plan_stage_for_work_item(
                    &git,
                    root,
                    &id,
                    a.optional_string(2, "base")?,
                ),
                |(digest, projection)| json(Value::Array(vec![digest.into(), projection])),
            )
        }
        "compute_review_content_manifest_implementation_stage_worktree" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            let class = tri!(impl_class_arg(&a, 2)?);
            frame(
                fw::compute_review_content_manifest_implementation_stage_worktree(
                    &git,
                    root,
                    a.string(1, "base_full")?,
                    &class,
                ),
                |m| json(Value::Array(m)),
            )
        }
        "compute_review_content_id_implementation_stage" => {
            let root = Path::new(a.string(0, "repo_root")?);
            run_setup(&a, root)?;
            // a Python caller builds the four mappings before the call, so their errors come first;
            // then `validate_work_item_id` and `validate_work_item_type`, the function's own first calls
            let class = tri!(impl_class_arg(&a, 4)?);
            tri!(crate::fingerprint::validate_work_item_id(
                a.raw(3, "work_item_id")?
            ));
            tri!(crate::fingerprint::validate_work_item_type(
                a.raw(2, "work_item_type")?
            ));
            frame(
                fw::compute_review_content_id_implementation_stage(
                    &git,
                    root,
                    a.raw(1, "base")?,
                    a.string(2, "work_item_type")?,
                    a.string(3, "work_item_id")?,
                    &class,
                ),
                |(digest, projection)| json(Value::Array(vec![digest.into(), projection])),
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(f))
}

/// A byte string carried as text whose every character is one byte (`str.encode("latin-1")`).
fn latin1_arg(text: &str) -> Result<Vec<u8>, BadRequest> {
    latin1_bytes(text, "data_latin1")
}

/// One byte per character (U+0000..=U+00FF); `what` names the field in the refusal.
fn latin1_bytes(text: &str, what: &str) -> Result<Vec<u8>, BadRequest> {
    text.chars()
        .map(|c| {
            u8::try_from(u32::from(c))
                .map_err(|_| BadRequest(format!("{what} holds {c:?}, not a byte")))
        })
        .collect()
}

/// The work item id argument: any other type than a string is what `validate_work_item_id`
/// (the first call of every function that takes one) answers.
fn id_arg(a: &Args<'_>, i: usize) -> Result<Result<String, WorkflowError>, BadRequest> {
    let v = a.raw(i, "work_item_id")?;
    match v {
        Value::String(s) => Ok(Ok(s.clone())),
        other => match crate::fingerprint::validate_work_item_id(other) {
            Err(e) => Ok(Err(e)),
            Ok(()) => bad(format!("{}: work_item_id must be a string", a.op)),
        },
    }
}
