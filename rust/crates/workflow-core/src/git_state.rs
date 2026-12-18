//! The functions of `workflow_state.py` whose own code runs git (port step 4b,
//! `state_layers.json` key `direct_git_workflow_state`).
//!
//! Every git call goes through the 4a seam ([`crate::git`]) with the argv,
//! environment and decoding mode of the Python line it replaces. Each function
//! names its Python original and line (Workflow 2.29.17).
//!
//! `repo_root` is a `Path` in the Python; a path that git cannot enter is
//! reported with `PosixPath(...)` by the seam, as for the Python `Path`.
//!
//! Where the Python parses JSON (`json.loads`) the text goes through
//! [`crate::pyjson`], which reproduces `JSONDecodeError` messages and refuses
//! only what the state reader refuses (D-007: floats, lone surrogates,
//! nesting beyond 127, `NaN`).

use std::path::Path;

use serde_json::{Map, Value};

use crate::gate_policy_constants::{GATE_EVIDENCE_KEY, GATE_EVIDENCE_KEYS};
use crate::git::{
    hardened_run, probe, run_bytes, run_text, run_unchecked, subprocess_run, Captured, CwdRepr,
    GitEnv, GitOutput, GitRunner, SubprocessCall,
};
use crate::json::canonical_state_bytes;
use crate::pyfmt::{py_eq, py_eq_opt, py_repr_value, py_split_ws, py_truthy, py_type_name};
use crate::pyfmt::{py_repr_str, py_strip};
use crate::pyjson::{loads, loads_bytes, LoadsBytesError, LoadsError};
use crate::state_reader::load_json;
use crate::trailers::commit_trailers;
use crate::wferr::Error;

/// `DEFAULT_STATE_PATH.as_posix()` (workflow_state.py:211).
pub const DEFAULT_STATE_PATH: &str = "docs/ai-workflow/WORKFLOW_STATE.json";

/// `_FALLBACK_STATE_BLOB_MODE` (workflow_state.py:4262).
pub const FALLBACK_STATE_BLOB_MODE: &str = "100644";

/// `CHECKPOINT_STATUSES` (workflow_state.py:237).
pub const CHECKPOINT_STATUSES: [&str; 3] = ["IN_PROGRESS", "COMPLETE", "NEEDS_REVALIDATION"];

/// `GATE_POLICY_ADOPTION_SCOPE` and `GATE_POLICY_FLOOR_SCOPE` are tuples of top-level keys; a
/// work-item scope is an id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    WorkItem(String),
    TopLevel(Vec<String>),
}

fn text_of(c: Captured) -> String {
    match c {
        Captured::Text(s) => s,
        Captured::Bytes(_) => unreachable!("text mode"),
    }
}

/// `subprocess.run(["git", ...], cwd=repo_root, capture_output=True, text=True)`, no `check`.
fn capture_text(
    git: &dyn GitRunner,
    repo_root: &Path,
    argv: &[&str],
) -> Result<(i32, String), Error> {
    let done = subprocess_run(
        git,
        &SubprocessCall {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            cwd: Some((repo_root.to_path_buf(), CwdRepr::Path)),
            env: GitEnv::Inherit,
            input: None,
            text: true,
            check: false,
            timeout: None,
        },
    )?;
    Ok((done.returncode, text_of(done.stdout)))
}

/// `_git_probe(cwd, args)` (workflow_state.py:7979).
pub fn git_probe(git: &dyn GitRunner, cwd: &Path, args: &[&str]) -> Result<GitOutput, Error> {
    Ok(probe(git, cwd, args)?)
}

/// `_hardened_run(args, cwd)` (workflow_state.py:11649).
pub fn hardened_run_text(git: &dyn GitRunner, args: &[&str], cwd: &Path) -> Result<String, Error> {
    Ok(hardened_run(git, args, cwd)?)
}

/// `_hardened_run_bytes(args, cwd)` (workflow_state.py:11667).
pub fn hardened_run_bytes(
    git: &dyn GitRunner,
    args: &[&str],
    cwd: &Path,
) -> Result<Vec<u8>, Error> {
    Ok(crate::git::hardened_run_bytes(git, args, cwd)?)
}

/// `_is_ancestor(repo_root, ancestor, descendant)` (workflow_state.py:2316):
/// `git merge-base --is-ancestor`, status 0 only; any other status, including
/// an unknown revision, is `False`.
pub fn is_ancestor(
    git: &dyn GitRunner,
    repo_root: &Path,
    ancestor: &str,
    descendant: &str,
) -> Result<bool, Error> {
    let out = run_unchecked(
        git,
        &["merge-base", "--is-ancestor", ancestor, descendant],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(out.status == 0)
}

/// `_read_committed_bytes(repo_root, commit, rel_path)` (workflow_state.py:2610): `git show <commit>:<path>`.
pub fn read_committed_bytes(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    rel_path: &str,
) -> Result<Vec<u8>, Error> {
    Ok(run_bytes(
        git,
        &["git", "show", &format!("{commit}:{rel_path}")],
        repo_root,
        GitEnv::Inherit,
        None,
    )?)
}

pub(crate) use crate::pyfmt::digest::sha256_hex;

/// `verify_staged_blob_sha256(repo_root, rel_path, expected_sha256)`
/// (workflow_state.py:2707): reads `:0:<path>` (never `:<path>`), raises
/// `StagedBlobMismatchError` when the sha256 differs.
pub fn verify_staged_blob_sha256(
    git: &dyn GitRunner,
    repo_root: &Path,
    rel_path: &str,
    expected_sha256: &str,
) -> Result<(), Error> {
    verify_staged_blob_sha256_value(
        git,
        repo_root,
        rel_path,
        &serde_json::Value::String(expected_sha256.to_owned()),
    )
}

/// [`verify_staged_blob_sha256`] with the pinned sha256 as decoded (a journal's
/// `fifth_member_sha256`, any JSON value): compared with Python's `!=`, formatted with `str()`.
pub fn verify_staged_blob_sha256_value(
    git: &dyn GitRunner,
    repo_root: &Path,
    rel_path: &str,
    expected_sha256: &serde_json::Value,
) -> Result<(), Error> {
    let content = run_bytes(
        git,
        &["git", "show", &format!(":0:{rel_path}")],
        repo_root,
        GitEnv::Inherit,
        None,
    )?;
    let actual = sha256_hex(&content);
    if !crate::pyfmt::py_eq(&serde_json::Value::String(actual.clone()), expected_sha256) {
        return Err(Error::workflow(
            "StagedBlobMismatchError",
            format!(
                "{rel_path}: staged blob sha256 {actual} does not match the sha256 \
                 {} pinned before staging",
                crate::pyfmt::py_str_value(expected_sha256)
            ),
        ));
    }
    Ok(())
}

/// `_blob_mode_and_sha_at_commit(repo_root, commit, path)` (workflow_state.py:11738).
pub fn blob_mode_and_sha_at_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    path: &str,
) -> Result<Option<(String, String)>, Error> {
    let out = hardened_run(git, &["ls-tree", commit, "--", path], repo_root)?;
    let out = py_strip(&out);
    if out.is_empty() {
        return Ok(None);
    }
    let first = out.split('\n').next().unwrap_or("");
    let meta = first.split('\t').next().unwrap_or("");
    let parts = py_split_ws(meta);
    unpack3(&parts)?;
    Ok(Some((parts[0].to_owned(), parts[2].to_owned())))
}

/// `a, b, c = parts`: the `ValueError` texts CPython 3.14 gives.
pub(crate) fn unpack3(parts: &[&str]) -> Result<(), Error> {
    match parts.len().cmp(&3) {
        std::cmp::Ordering::Less => Err(Error::builtin(
            "ValueError",
            format!(
                "not enough values to unpack (expected 3, got {})",
                parts.len()
            ),
        )),
        std::cmp::Ordering::Greater => Err(Error::builtin(
            "ValueError",
            format!(
                "too many values to unpack (expected 3, got {})",
                parts.len()
            ),
        )),
        std::cmp::Ordering::Equal => Ok(()),
    }
}

/// `pin_plan_approval_state_blob(repo_root, expected_state_bytes, state_path=...)`
/// (workflow_state.py:4305). `state_path` is `str(state_path)`. Stages the
/// bytes at that path in the index (`git update-index --add --cacheinfo`)
/// without touching the worktree, and returns the blob's object id.
pub fn pin_plan_approval_state_blob(
    git: &dyn GitRunner,
    repo_root: &Path,
    expected_state_bytes: &[u8],
    state_path: &str,
) -> Result<String, Error> {
    let already = run_text(
        git,
        &[
            "git",
            "diff",
            "--name-only",
            "--cached",
            "HEAD",
            "--",
            state_path,
        ],
        repo_root,
        GitEnv::Inherit,
    )?;
    if !py_strip(&already).is_empty() {
        return Err(Error::workflow(
            "DirtyIndexBeforeStagingError",
            format!(
                "{state_path} is already staged and differs from HEAD before \
                 step-6.1b-state-pin ran -- resolve or unstage it first"
            ),
        ));
    }
    let mode_and_sha = blob_mode_and_sha_at_commit(git, repo_root, "HEAD", state_path)?;
    let mode = mode_and_sha
        .map(|(m, _)| m)
        .unwrap_or_else(|| FALLBACK_STATE_BLOB_MODE.to_owned());
    let blob_sha = hash_object_stdin(
        git,
        repo_root,
        &["git", "hash-object", "-w", "--stdin"],
        expected_state_bytes,
    )?;
    run_text(
        git,
        &[
            "git",
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("{mode},{blob_sha},{state_path}"),
        ],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(blob_sha)
}

/// `subprocess.run([...hash-object...], input=data, capture_output=True, check=True).stdout.decode("ascii").strip()`.
fn hash_object_stdin(
    git: &dyn GitRunner,
    repo_root: &Path,
    argv: &[&str],
    data: &[u8],
) -> Result<String, Error> {
    let out = run_bytes(git, argv, repo_root, GitEnv::Inherit, Some(data))?;
    if let Some(pos) = out.iter().position(|b| !b.is_ascii()) {
        return Err(Error::builtin("UnicodeDecodeError",
            format!(
                "'ascii' codec can't decode byte 0x{:02x} in position {pos}: ordinal not in range(128)",
                out[pos]
            ),
        ));
    }
    Ok(py_strip(&String::from_utf8_lossy(&out)).to_owned())
}

/// `verify_staged_plan_approval_state_blob(repo_root, expected_sha256, state_path=...)`
/// (workflow_state.py:4362): `git show :<state_path>`, `StagedStateBlobMismatchError`.
pub fn verify_staged_plan_approval_state_blob(
    git: &dyn GitRunner,
    repo_root: &Path,
    expected_sha256: &str,
    state_path: &str,
) -> Result<(), Error> {
    let content = run_bytes(
        git,
        &["git", "show", &format!(":{state_path}")],
        repo_root,
        GitEnv::Inherit,
        None,
    )?;
    let actual = sha256_hex(&content);
    if actual != expected_sha256 {
        return Err(Error::workflow(
            "StagedStateBlobMismatchError",
            format!(
                "{state_path}: staged blob sha256 {actual} does not match the sha256 \
                 {expected_sha256} pinned in the plan-approval journal"
            ),
        ));
    }
    Ok(())
}

/// The shared head of the two per-commit state readers (`_checkpoint_status_at_commit`,
/// `_identity_query_at_commit`): list the state path at the commit, read the blob, parse it.
enum StateDoc {
    /// The outcome is already decided; `reason_key` names the detail field.
    Done(&'static str, Map<String, Value>),
    Doc(Map<String, Value>),
}

fn detail(commit: &str, key: &str, reason: String) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("commit".into(), Value::String(commit.to_owned()));
    m.insert(key.into(), Value::String(reason));
    m
}

fn read_state_doc(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    state_rel_path: &str,
    reason_key: &'static str,
    unlistable: &str,
) -> Result<StateDoc, Error> {
    let (rc, stdout) = capture_text(
        git,
        repo_root,
        &["git", "ls-tree", commit, "--", state_rel_path],
    )?;
    if rc != 0 {
        return Ok(StateDoc::Done(
            "undecidable",
            detail(commit, reason_key, unlistable.to_owned()),
        ));
    }
    let line = py_strip(&stdout);
    if line.is_empty() {
        return Ok(StateDoc::Done(
            "decidable",
            detail(commit, "reason", "state path absent from tree".into()),
        ));
    }
    let meta = line.split('\t').next().unwrap_or("");
    let parts = py_split_ws(meta);
    let index_error = || Error::builtin("IndexError", "list index out of range");
    let mode = parts.first().ok_or_else(index_error)?;
    let blob_sha = parts.get(2).ok_or_else(index_error)?;
    if *mode != "100644" && *mode != "100755" {
        return Ok(StateDoc::Done(
            "undecidable",
            detail(
                commit,
                reason_key,
                format!("state path is not a regular-file blob (mode {mode})"),
            ),
        ));
    }
    let (rc, blob) = capture_text(git, repo_root, &["git", "cat-file", "-p", blob_sha])?;
    if rc != 0 {
        return Ok(StateDoc::Done(
            "undecidable",
            detail(commit, reason_key, "blob could not be read".into()),
        ));
    }
    let doc = match loads(&blob) {
        Ok(d) => d,
        Err(LoadsError::Decode(_)) => {
            return Ok(StateDoc::Done(
                "undecidable",
                detail(commit, reason_key, "state document unparseable".into()),
            ))
        }
        Err(e) => return Err(e.into()),
    };
    match doc {
        Value::Object(m) => Ok(StateDoc::Doc(m)),
        _ => Ok(StateDoc::Done(
            "undecidable",
            detail(commit, reason_key, "state document is not an object".into()),
        )),
    }
}

fn outcome(kind: &str, detail: Map<String, Value>) -> (String, Value) {
    (kind.to_owned(), Value::Object(detail))
}

/// `_checkpoint_status_at_commit(...)` (workflow_state.py:5658): one commit's
/// contribution to the origination read. Returns `(outcome, detail)`.
pub fn checkpoint_status_at_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    work_item_id: &str,
    checkpoint_id: &str,
    state_rel_path: &str,
) -> Result<(String, Value), Error> {
    let doc = match read_state_doc(
        git,
        repo_root,
        commit,
        state_rel_path,
        "reason",
        "tree unlistable or commit unresolvable",
    )? {
        StateDoc::Done(kind, d) => return Ok(outcome(kind, d)),
        StateDoc::Doc(d) => d,
    };
    let und = |reason: String| Ok(outcome("undecidable", detail(commit, "reason", reason)));
    let dec = |reason: String| Ok(outcome("decidable", detail(commit, "reason", reason)));
    let wid = py_repr_str(work_item_id);
    let cid = py_repr_str(checkpoint_id);

    let Some(work_items) = doc.get("work_items") else {
        return dec("no work_items key".into());
    };
    let Value::Object(work_items) = work_items else {
        return und("work_items is not an object".into());
    };
    let Some(work_item) = work_items.get(work_item_id) else {
        return dec(format!("no {wid} entry"));
    };
    let Value::Object(work_item) = work_item else {
        return und(format!("{wid} entry is not an object"));
    };
    let Some(checkpoints) = work_item.get("checkpoints") else {
        return dec("no checkpoints key".into());
    };
    let Value::Object(checkpoints) = checkpoints else {
        return und("checkpoints is not an object".into());
    };
    let Some(entry) = checkpoints.get(checkpoint_id) else {
        return dec(format!("no {cid} entry"));
    };
    let Value::Object(entry) = entry else {
        return und(format!("{cid} entry is not an object"));
    };
    let status = entry.get("status");
    let known = match status {
        Some(Value::String(s)) if CHECKPOINT_STATUSES.contains(&s.as_str()) => Some(s.clone()),
        _ => None,
    };
    let Some(status) = known else {
        let shown = status.map_or("None".to_owned(), py_repr_value);
        return und(format!(
            "status is not a readable checkpoint status ({shown})"
        ));
    };
    let mut d = Map::new();
    d.insert("commit".into(), Value::String(commit.to_owned()));
    d.insert("status".into(), Value::String(status.clone()));
    let kind = if status == "IN_PROGRESS" {
        "in_progress"
    } else {
        "decidable"
    };
    Ok(outcome(kind, d))
}

/// `_identity_query_at_commit(...)` (workflow_state.py:9626): has the work
/// item (`checkpoint_id` `None`) or the pair ever been observed at this commit?
pub fn identity_query_at_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    state_rel_path: &str,
    work_item_id: &str,
    checkpoint_id: Option<&str>,
) -> Result<(String, Value), Error> {
    let doc = match read_state_doc(
        git,
        repo_root,
        commit,
        state_rel_path,
        "failure_class",
        "tree unlistable or commit unresolvable",
    )? {
        StateDoc::Done(kind, d) => return Ok(outcome(kind, d)),
        StateDoc::Doc(d) => d,
    };
    let und = |reason: String| {
        Ok(outcome(
            "undecidable",
            detail(commit, "failure_class", reason),
        ))
    };
    let dec = |reason: String| Ok(outcome("decidable", detail(commit, "reason", reason)));
    let obs = |reason: String| Ok(outcome("observed", detail(commit, "reason", reason)));
    let wid = py_repr_str(work_item_id);

    let Some(work_items) = doc.get("work_items") else {
        return dec("no work_items key".into());
    };
    let Value::Object(work_items) = work_items else {
        return und("work_items is not an object".into());
    };
    let Some(checkpoint_id) = checkpoint_id else {
        return if work_items.contains_key(work_item_id) {
            obs(format!("{wid} key present in work_items"))
        } else {
            dec(format!("no {wid} entry"))
        };
    };
    let cid = py_repr_str(checkpoint_id);
    let Some(work_item) = work_items.get(work_item_id) else {
        return dec(format!("no {wid} entry"));
    };
    let Value::Object(work_item) = work_item else {
        return und(format!("{wid} entry is not an object"));
    };
    let Some(checkpoints) = work_item.get("checkpoints") else {
        return dec("no checkpoints key".into());
    };
    let Value::Object(checkpoints) = checkpoints else {
        return und("checkpoints is not an object".into());
    };
    if checkpoints.contains_key(checkpoint_id) {
        obs(format!("{cid} key present in checkpoints"))
    } else {
        dec(format!("no {cid} entry"))
    }
}

/// `.get(key)` on a value that Python treats as a dict, with the
/// `AttributeError` a non-dict raises.
pub(crate) fn attr_get<'a>(v: &'a Value, key: &str) -> Result<Option<&'a Value>, Error> {
    match v {
        Value::Object(m) => Ok(m.get(key)),
        other => Err(Error::builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'get'", py_type_name(other)),
        )),
    }
}

/// `_checkpoint_entry_at(repo_root, commit, work_item_id, checkpoint_id, required=...)`
/// (workflow_state.py:6376): `checkpoints[checkpoint_id]` of the state
/// committed at `commit`, or `None`.
pub fn checkpoint_entry_at(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    work_item_id: &str,
    checkpoint_id: &str,
    required: bool,
) -> Result<Option<Value>, Error> {
    let shown = run_unchecked(
        git,
        &["show", &format!("{commit}:{DEFAULT_STATE_PATH}")],
        repo_root,
        GitEnv::Inherit,
    )?;
    let mismatch = |m: String| Error::workflow("CheckpointOwnershipStateMismatchError", m);
    if shown.status != 0 {
        if required {
            return Err(mismatch(format!(
                "the {DEFAULT_STATE_PATH} committed at {commit} cannot be read -- refusing to \
                 decide what {}'s start would be restored to",
                py_repr_str(checkpoint_id)
            )));
        }
        return Ok(None);
    }
    let state = match loads_bytes(&shown.stdout) {
        Ok(s) => s,
        Err(LoadsBytesError::Unicode(e)) => {
            return Err(torn(commit, checkpoint_id, &e.to_string()))
        }
        Err(LoadsBytesError::Codec(e)) => return Err(torn(commit, checkpoint_id, &e.to_string())),
        Err(LoadsBytesError::Loads(LoadsError::Decode(m))) => {
            return Err(torn(commit, checkpoint_id, &m))
        }
        Err(LoadsBytesError::Loads(e)) => return Err(e.into()),
    };
    let Value::Object(state) = &state else {
        return Ok(None);
    };
    // `(state.get("work_items") or {}).get(work_item_id)`
    let item = match state.get("work_items") {
        Some(w) if py_truthy(w) => attr_get(w, work_item_id)?.cloned(),
        _ => None,
    };
    let entries = match &item {
        Some(Value::Object(m)) => m.get("checkpoints"),
        _ => None,
    };
    let entry = match entries {
        Some(Value::Object(m)) => m.get(checkpoint_id),
        _ => None,
    };
    Ok(match entry {
        Some(e @ Value::Object(_)) => Some(e.clone()),
        _ => None,
    })
}

fn torn(commit: &str, checkpoint_id: &str, exc: &str) -> Error {
    Error::workflow(
        "CheckpointOwnershipStateMismatchError",
        format!(
            "the {DEFAULT_STATE_PATH} committed at {commit} is not valid JSON ({exc}) -- \
             refusing to decide what {}'s start would be restored to",
            py_repr_str(checkpoint_id)
        ),
    )
}

/// `_assert_no_commit_past_start(...)` (workflow_state.py:6462). `start_commit`
/// is the stored value (`object`); `baseline` is `dict | None`.
pub fn assert_no_commit_past_start(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    checkpoint_id: &str,
    start_commit: &Value,
    baseline: Option<&Value>,
) -> Result<(), Error> {
    let mismatch = |m: String| Error::workflow("CheckpointOwnershipStateMismatchError", m);
    let cid = py_repr_str(checkpoint_id);
    let mut resolved: Option<String> = None;
    if let Value::String(s) = start_commit {
        if !s.is_empty() {
            let (rc, out) = capture_text(
                git,
                repo_root,
                &[
                    "git",
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{s}^{{commit}}"),
                ],
            )?;
            resolved = if rc == 0 {
                Some(py_strip(&out).to_owned())
            } else {
                None
            };
        }
    }
    let resolved = match resolved {
        Some(r) if !r.is_empty() && is_ancestor(git, repo_root, &r, "HEAD")? => r,
        _ => {
            return Err(mismatch(format!(
                "{} checkpoint {cid}'s start_commit {} does not resolve to an ancestor of HEAD -- \
                 refusing to decide whether a commit followed the start",
                py_repr_str(work_item_id),
                py_repr_value(start_commit)
            )))
        }
    };
    let listed = run_text(
        git,
        &["git", "rev-list", &format!("{resolved}..HEAD")],
        repo_root,
        GitEnv::Inherit,
    )?;
    for commit in py_split_ws(&listed) {
        let trailers = commit_trailers(git, repo_root, commit)?;
        if trailers.get("Workflow-Work-Item") == Some(work_item_id)
            && trailers.get("Workflow-Checkpoint") == Some(checkpoint_id)
        {
            return Err(mismatch(format!(
                "commit {commit} carries the Workflow-Checkpoint: {checkpoint_id} trailer since \
                 {cid}'s start -- the checkpoint was completed, so its start is not uncommitted"
            )));
        }
        let entry =
            checkpoint_entry_at(git, repo_root, commit, work_item_id, checkpoint_id, false)?;
        if !py_eq_opt(entry.as_ref(), baseline) {
            return Err(mismatch(format!(
                "commit {commit} records {cid} other than as HEAD's baseline does -- the start is \
                 committed, so it is not an uncommitted start to release"
            )));
        }
    }
    Ok(())
}

/// `_blob_exists_at_commit(repo_root, commit, path)` (workflow_state.py:13149).
pub fn blob_exists_at_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    path: &str,
) -> Result<bool, Error> {
    let out = run_unchecked(
        git,
        &[
            "--no-replace-objects",
            "cat-file",
            "-e",
            &format!("{commit}:{path}"),
        ],
        repo_root,
        GitEnv::NoReplaceObjects,
    )?;
    Ok(out.status == 0)
}

/// `_read_json_at_commit_or_empty(repo_root, commit, rel_path)` (workflow_state.py:15511):
/// `{}` when the path is absent at the commit, else the parsed document
/// (whatever JSON type it is).
pub fn read_json_at_commit_or_empty(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    rel_path: &str,
) -> Result<Value, Error> {
    let (rc, stdout) = capture_text(
        git,
        repo_root,
        &["git", "show", &format!("{commit}:{rel_path}")],
    )?;
    if rc != 0 {
        return Ok(Value::Object(Map::new()));
    }
    Ok(loads(&stdout)?)
}

/// `_absent_stored_pr_head(repo_root, work_item)` (workflow_state.py:20348): the
/// stored pull-request fact's head when the repository lacks that commit.
pub fn absent_stored_pr_head(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
) -> Result<Option<String>, Error> {
    let fact = gate_evidence_pr(work_item)?;
    let head = match &fact {
        Some(Value::Object(m)) => m.get("head"),
        _ => None,
    };
    let Some(Value::String(head)) = head else {
        return Ok(None);
    };
    if head.is_empty() {
        return Ok(None);
    }
    let (rc, _) = capture_text(
        git,
        repo_root,
        &["git", "cat-file", "-e", &format!("{head}^{{commit}}")],
    )?;
    Ok(if rc != 0 { Some(head.clone()) } else { None })
}

/// `gate_evidence_of(work_item).get("pr")` (workflow_gate_policy.py:1399):
/// `None` unless the stored `gate_evidence` has a `pr` key. The Python builds
/// `GATE_EVIDENCE_KEYS & set(stored)`, so a stored value that is not a dict
/// is iterated as a set of its elements.
fn gate_evidence_pr(work_item: &Value) -> Result<Option<Value>, Error> {
    let stored = attr_get(work_item, GATE_EVIDENCE_KEY)?;
    let Some(stored) = stored.filter(|s| py_truthy(s)) else {
        return Ok(None);
    };
    match stored {
        Value::Object(m) => Ok(m.get("pr").cloned()),
        // `set("...")` is the set of its characters; none equals a key name.
        Value::String(_) => Ok(None),
        Value::Array(items) => {
            for item in items {
                if matches!(item, Value::Array(_) | Value::Object(_)) {
                    return Err(Error::builtin(
                        "TypeError",
                        format!(
                            "cannot use '{0}' as a set element (unhashable type: '{0}')",
                            py_type_name(item)
                        ),
                    ));
                }
            }
            // `stored[key]` on a list with a str key.
            if items
                .iter()
                .any(|i| i.as_str().is_some_and(|k| GATE_EVIDENCE_KEYS.contains(&k)))
            {
                return Err(Error::builtin(
                    "TypeError",
                    "list indices must be integers or slices, not str",
                ));
            }
            Ok(None)
        }
        other => Err(Error::builtin(
            "TypeError",
            format!("'{}' object is not iterable", py_type_name(other)),
        )),
    }
}

/// `_hash_object(repo_root, data)` (workflow_state.py:21157): `git hash-object --stdin`.
pub fn hash_object(git: &dyn GitRunner, repo_root: &Path, data: &[u8]) -> Result<String, Error> {
    hash_object_stdin(git, repo_root, &["git", "hash-object", "--stdin"], data)
}

/// `set(value)` of a decoded JSON value, as comparable keys: a dict's keys, a
/// list's hashable elements (`True` is `1`), a str's characters; anything else raises.
pub(crate) fn py_set_keys(v: &Value) -> Result<Vec<String>, Error> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |k: String| {
        if !out.contains(&k) {
            out.push(k);
        }
    };
    match v {
        Value::Object(m) => m.keys().for_each(|k| add(format!("s:{k}"))),
        Value::String(s) => s.chars().for_each(|c| add(format!("s:{c}"))),
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::Array(_) | Value::Object(_) => {
                        return Err(Error::builtin(
                            "TypeError",
                            format!(
                                "cannot use '{0}' as a set element (unhashable type: '{0}')",
                                py_type_name(item)
                            ),
                        ))
                    }
                    Value::Null => add("n".into()),
                    Value::String(s) => add(format!("s:{s}")),
                    Value::Bool(b) => add(format!("i:{}", u8::from(*b))),
                    Value::Number(n) => {
                        let t = n.to_string();
                        add(format!("i:{}", if t == "-0" { "0" } else { &t }))
                    }
                }
            }
        }
        other => {
            return Err(Error::builtin(
                "TypeError",
                format!("'{}' object is not iterable", py_type_name(other)),
            ))
        }
    }
    Ok(out)
}

/// `a.get(k) == b.get(k)`: a missing key reads as `None`.
fn get_eq(a: Option<&Value>, b: Option<&Value>) -> bool {
    py_eq(a.unwrap_or(&Value::Null), b.unwrap_or(&Value::Null))
}

fn scope_outside_equal(head: &Value, working: &Value, scope: &Scope) -> Result<bool, Error> {
    let attr = |v: &Value, name: &str| {
        Error::builtin(
            "AttributeError",
            format!("'{}' object has no attribute '{name}'", py_type_name(v)),
        )
    };
    match scope {
        Scope::WorkItem(id) => {
            let (Value::Object(h), Value::Object(w)) = (head, working) else {
                return Err(attr(head, "items"));
            };
            let top = |m: &Map<String, Value>| {
                m.iter()
                    .filter(|(k, _)| *k != "work_items")
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect::<Map<String, Value>>()
            };
            if !py_eq(&Value::Object(top(h)), &Value::Object(top(w))) {
                return Ok(false);
            }
            let empty = Value::Object(Map::new());
            let items_head = h.get("work_items").unwrap_or(&empty);
            let items_work = w.get("work_items").unwrap_or(&empty);
            // `set(items_head) | set(items_work)`, minus `{scope}`: a work_items that is
            // not a dict still iterates (a list, a str) or raises (a number, null, bool).
            let mut keys = py_set_keys(items_head)?;
            for k in py_set_keys(items_work)? {
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
            keys.retain(|k| *k != format!("s:{id}"));
            if keys.is_empty() {
                // `all(...)` over nothing.
                return Ok(true);
            }
            // The first `.get(k)` on a non-dict raises, whichever key comes first.
            for v in [items_head, items_work] {
                if !matches!(v, Value::Object(_)) {
                    return Err(attr(v, "get"));
                }
            }
            let (Value::Object(ih), Value::Object(iw)) = (items_head, items_work) else {
                unreachable!("both are objects here")
            };
            let mut keys: Vec<&String> = ih.keys().chain(iw.keys()).collect();
            keys.sort();
            keys.dedup();
            Ok(keys
                .into_iter()
                .filter(|k| *k != id)
                .all(|k| get_eq(ih.get(k), iw.get(k))))
        }
        Scope::TopLevel(keys) => {
            let (Value::Object(h), Value::Object(w)) = (head, working) else {
                return Err(attr(head, "get"));
            };
            let mut all: Vec<&String> = h.keys().chain(w.keys()).collect();
            all.sort();
            all.dedup();
            Ok(all
                .into_iter()
                .filter(|k| !keys.contains(k))
                .all(|k| get_eq(h.get(k), w.get(k))))
        }
    }
}

/// `_scoped_state_from(head, working, scope)` (workflow_state.py:20969).
pub(crate) fn scoped_state_from(
    head: &Value,
    working: &Value,
    scope: &Scope,
) -> Result<Value, Error> {
    let (Value::Object(h), Value::Object(w)) = (head, working) else {
        unreachable!("checked by scope_outside_equal")
    };
    let mut scoped = h.clone();
    match scope {
        Scope::WorkItem(id) => {
            // `items = scoped.setdefault("work_items", {})`: whatever is there stays.
            let slot = scoped
                .entry("work_items")
                .or_insert_with(|| Value::Object(Map::new()));
            let ty = |v: &Value| py_type_name(v);
            let nobj = |v: &Value, what: &str| {
                Error::builtin(
                    "TypeError",
                    format!("'{}' object does not support {what}", ty(v)),
                )
            };
            // `if scope in working.get("work_items", {})`
            let empty = Value::Object(Map::new());
            let wi = w.get("work_items").unwrap_or(&empty);
            let present = match wi {
                Value::Object(m) => m.contains_key(id),
                Value::Array(a) => a.iter().any(|e| e.as_str() == Some(id)),
                Value::String(t) => t.contains(id.as_str()),
                other => {
                    return Err(Error::builtin(
                        "TypeError",
                        format!(
                            "argument of type '{}' is not a container or iterable",
                            ty(other)
                        ),
                    ))
                }
            };
            if present {
                // `items[scope] = deepcopy(working["work_items"][scope])`: right side first.
                let value = match wi {
                    Value::Object(m) => m[id.as_str()].clone(),
                    Value::Array(_) => {
                        return Err(Error::builtin(
                            "TypeError",
                            "list indices must be integers or slices, not str",
                        ))
                    }
                    _ => {
                        return Err(Error::builtin(
                            "TypeError",
                            "string indices must be integers, not 'str'",
                        ))
                    }
                };
                match slot {
                    Value::Object(items) => {
                        items.insert(id.clone(), value);
                    }
                    Value::Array(_) => {
                        return Err(Error::builtin(
                            "TypeError",
                            "list indices must be integers or slices, not str",
                        ))
                    }
                    other => return Err(nobj(other, "item assignment")),
                }
            } else {
                // `items.pop(scope, None)`
                match slot {
                    Value::Object(items) => {
                        items.shift_remove(id);
                    }
                    Value::Array(_) => {
                        return Err(Error::builtin(
                            "TypeError",
                            "pop expected at most 1 argument, got 2",
                        ))
                    }
                    other => {
                        return Err(Error::builtin(
                            "AttributeError",
                            format!("'{}' object has no attribute 'pop'", ty(other)),
                        ))
                    }
                }
            }
        }
        Scope::TopLevel(keys) => {
            for key in keys {
                match w.get(key) {
                    Some(v) => {
                        scoped.insert(key.clone(), v.clone());
                    }
                    None => {
                        scoped.shift_remove(key);
                    }
                }
            }
        }
    }
    Ok(Value::Object(scoped))
}

/// The blob `stage_scoped_state` would stage for `working` over `head` (OQ2: what a recovered
/// write's commit is checked against): git's hash of the scoped state's canonical bytes, `None`
/// when scoped staging would not stage (no `HEAD` state, a non-object, or nothing outside the scope
/// differs).
pub(crate) fn scoped_stage_blob(
    git: &dyn GitRunner,
    repo_root: &Path,
    head: &Value,
    working: &Value,
    scope: &Scope,
) -> Result<Option<String>, Error> {
    if !py_truthy(head) || !matches!(working, Value::Object(_)) {
        return Ok(None);
    }
    if scope_outside_equal(head, working, scope)? {
        return Ok(None);
    }
    let scoped = scoped_state_from(head, working, scope)?;
    let bytes = canonical_state_bytes(&scoped).map_err(|e| {
        crate::wferr::Error::Workflow(crate::errors::WorkflowError::from_json_error(&e))
    })?;
    Ok(Some(hash_object_stdin(
        git,
        repo_root,
        &["git", "hash-object", "--stdin"],
        &bytes,
    )?))
}

/// `stage_scoped_state(repo_root, scope)` (workflow_state.py:20988): item- or
/// top-level-scoped staging of `WORKFLOW_STATE.json`. Returns whether it staged.
pub fn stage_scoped_state(
    git: &dyn GitRunner,
    repo_root: &Path,
    scope: &Scope,
) -> Result<bool, Error> {
    let head = read_json_at_commit_or_empty(git, repo_root, "HEAD", DEFAULT_STATE_PATH)?;
    if !py_truthy(&head) {
        return Ok(false);
    }
    // `_load_json(repo_root / DEFAULT_STATE_PATH)` (workflow_state.py:1716), slice 3a's reader.
    let Some(working) = load_json(&repo_root.join(DEFAULT_STATE_PATH))? else {
        return Ok(false);
    };
    if !matches!(working, Value::Object(_)) {
        return Ok(false);
    }
    if scope_outside_equal(&head, &working, scope)? {
        return Ok(false);
    }
    let already = run_text(
        git,
        &[
            "git",
            "diff",
            "--name-only",
            "--cached",
            "HEAD",
            "--",
            DEFAULT_STATE_PATH,
        ],
        repo_root,
        GitEnv::Inherit,
    )?;
    if !py_strip(&already).is_empty() {
        return Err(Error::workflow(
            "DirtyIndexBeforeStagingError",
            format!(
                "{DEFAULT_STATE_PATH} is already staged and differs from HEAD before scoped \
                 staging ran -- resolve or unstage it first"
            ),
        ));
    }
    let scoped = scoped_state_from(&head, &working, scope)?;
    let mode = blob_mode_and_sha_at_commit(git, repo_root, "HEAD", DEFAULT_STATE_PATH)?
        .map(|(m, _)| m)
        .unwrap_or_else(|| FALLBACK_STATE_BLOB_MODE.to_owned());
    let bytes = canonical_state_bytes(&scoped).map_err(|e| {
        crate::wferr::Error::Workflow(crate::errors::WorkflowError::from_json_error(&e))
    })?;
    let blob_sha = hash_object_stdin(
        git,
        repo_root,
        &["git", "hash-object", "-w", "--stdin"],
        &bytes,
    )?;
    run_text(
        git,
        &[
            "git",
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("{mode},{blob_sha},{DEFAULT_STATE_PATH}"),
        ],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(true)
}
