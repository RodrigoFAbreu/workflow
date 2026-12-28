//! The git-reaching helpers and transitions of `workflow_state.py` (port step
//! 5a, 39 of the slice's 40 functions; `_working_tree_diverges_from_commit` is
//! held back, see below).
//!
//! Every git call goes through the 4a seam ([`crate::git`]) with the argv,
//! environment, decoding mode and `cwd` repr of the Python line it replaces;
//! each function names its Python original and line (Workflow 2.29.17). The
//! interpreter the three driver functions start (`_load_and_run_named_test`,
//! `_run_named_test_in_scratch`, `_run_verifier_driver`) goes through the same
//! [`GitRunner`] seam, so tests replace it too; the scratch directories come
//! from the [`TempRoot`] seam.
//!
//! Held back: `_working_tree_diverges_from_commit` (workflow_state.py:13440)
//! calls `workflow_fingerprint._hash_object`, a git-layer fingerprint function
//! that belongs to step 2c and does not exist in Rust yet.
//!
//! Python behaviours reproduced: `str.splitlines()` and `str.split()` (Unicode
//! line and white-space breaks), `os.fsdecode` (a non-UTF-8 path byte is the
//! lone surrogate `U+DC80..U+DCFF`, which sorts and prints as in Python),
//! `os.path.realpath`, `int()` over Unicode digits and its 4300-digit limit,
//! `dict` equality with `True == 1`, and the `AttributeError`/`TypeError`/
//! `KeyError` texts of a malformed committed document. The per-commit state diffs
//! (`_work_item_field_diff`, `_forbidden_state_mutation`, `_commit_top_level_diff`) follow
//! Python's `set()`, `in`, `.get` and `sorted()` on any JSON shape (a list, str, int, bool or
//! null where a dict belongs), including the cases where Python succeeds; the one
//! inexact spot is `sorted()` over a mix of str and int keys, whose `TypeError` names its
//! operands in an order that follows Python's string-hash seed; Rust sorts the keys in document
//! (first-appearance) order and names the first comparison `keys[1] < keys[0]` of that order
//! (`DIV-HASH-SEED-ORDER`).

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::constants::{
    CHECKPOINT_REACHABILITY_MISSING_TESTS_HEADING, LEGACY_RETIREMENT_TRAILER, VERIFIER_SOURCE_ROOT,
};
use crate::git::{
    current_env, hardened_run, hardened_run_bytes, probe, run_bytes, run_text, GitCommand, GitEnv,
    GitError, GitRunner, RunFailure, SystemGit, Timeout,
};
use crate::git_state::{
    attr_get, is_ancestor, read_committed_bytes, read_json_at_commit_or_empty, sha256_hex,
    stage_scoped_state, unpack3, Scope, DEFAULT_STATE_PATH,
};
use crate::programs::HostPrograms;
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_sorted, py_subscript, Hashing};
use crate::pyfmt::os::oserror;
use crate::pyfmt::os::{
    mkdir_parents_exist_ok, py_join, py_name, py_parent, py_realpath, read_bytes,
    rmtree_ignore_errors, unlink_missing_ok,
};
use crate::pyfmt::setorder::{OrderedSet, SetSource};
use crate::pyfmt::{
    decode_text_mode, decode_utf8_strict, int_of_digits, is_decimal, is_digit, py_eq,
    py_repr_code_points, py_repr_list, py_repr_str, py_split_ws, py_str_value, py_strip, py_truthy,
    py_type_name, splitlines,
};
use crate::pyjson::{loads, LoadsError};
use crate::state_reader::py_path_str;
use crate::temp::TempRoot;
use crate::trailers::commit_trailers;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// A Python `str` as code points: a non-UTF-8 path byte is the lone surrogate
/// `U+DC00 + byte` (`os.fsdecode`'s `surrogateescape`), so ordering and `repr`
/// are Python's.
pub type PyStr = Vec<u32>;

/// `os.fsdecode(raw)`.
pub fn fsdecode(bytes: &[u8]) -> PyStr {
    let mut out = Vec::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        out.extend(chunk.valid().chars().map(|c| c as u32));
        out.extend(chunk.invalid().iter().map(|b| 0xdc00 + u32::from(*b)));
    }
    out
}

fn units_of(s: &str) -> PyStr {
    s.chars().map(|c| c as u32).collect()
}

/// `[line for line in text.splitlines() if line]`.
pub(crate) fn nonempty_lines(text: &str) -> Vec<String> {
    splitlines(text, false)
        .into_iter()
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `{p for p in text.split("\x00") if p}`.
pub(crate) fn nul_set(text: &str) -> BTreeSet<String> {
    text.split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `git rev-parse <commit>^` through `_run`, stripped (the parent lookup of the
/// per-commit state diffs).
pub(crate) fn parent_of(git: &dyn GitRunner, repo_root: &Path, commit: &str) -> R<String> {
    let out = run_text(
        git,
        &["git", "rev-parse", &format!("{commit}^")],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(py_strip(&out).to_owned())
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

/// `value.get(key, {})` with the `AttributeError` of a non-dict.
fn get_or_empty(value: &Value, key: &str) -> R<Value> {
    Ok(py_get(value, key)?.cloned().unwrap_or_else(empty_object))
}

// ---------------------------------------------------------------------------
// History and path sets.
// ---------------------------------------------------------------------------

/// `_first_parent_commits_ordered(repo_root, head)` (workflow_state.py:2114):
/// first-parent ancestors of `head`, newest first.
pub fn first_parent_commits_ordered(
    git: &dyn GitRunner,
    repo_root: &Path,
    head: &str,
) -> R<Vec<String>> {
    let out = run_text(
        git,
        &["git", "log", "--first-parent", "--format=%H", head],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(nonempty_lines(&out))
}

/// `_checkpoint_commit_claims_complete(...)` (workflow_state.py:2239): the
/// state committed at `commit` records the checkpoint `COMPLETE`.
pub fn checkpoint_commit_claims_complete(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    checkpoint_id: &str,
    work_item_id: &str,
) -> R<bool> {
    let state = read_json_at_commit_or_empty(git, repo_root, commit, DEFAULT_STATE_PATH)?;
    let items = get_or_empty(&state, "work_items")?;
    let item = get_or_empty(&items, work_item_id)?;
    let checkpoints = get_or_empty(&item, "checkpoints")?;
    let entry = get_or_empty(&checkpoints, checkpoint_id)?;
    Ok(matches!(attr_get(&entry, "status")?, Some(Value::String(s)) if s == "COMPLETE"))
}

/// `_git_path_set(args, repo_root)` (workflow_state.py:2616): the NUL-delimited
/// path list of a `-z` name-listing command, each name `os.fsdecode`d.
pub fn git_path_set(git: &dyn GitRunner, args: &[&str], repo_root: &Path) -> R<BTreeSet<PyStr>> {
    let out = run_bytes(git, args, repo_root, GitEnv::Inherit, None)?;
    Ok(out
        .split(|b| *b == 0)
        .filter(|raw| !raw.is_empty())
        .map(fsdecode)
        .collect())
}

/// `sorted(paths)` as `repr(list[str])`.
pub(crate) fn repr_sorted(paths: &BTreeSet<PyStr>) -> String {
    let items: Vec<String> = paths.iter().map(|p| py_repr_code_points(p)).collect();
    format!("[{}]", items.join(", "))
}

/// `actual - set(expected_paths)` and the elements of `set(expected_paths)` in iteration order,
/// `None` when nothing is unexpected (the callers sort the elements only then, so only then can
/// unorderable members raise their `TypeError`). `expected_paths` is whatever the caller passed: a wrong type raises Python's
/// error from `set(...)`.
fn unexpected_and_expected(
    actual: &BTreeSet<PyStr>,
    expected_paths: &Value,
) -> R<Option<(BTreeSet<PyStr>, Vec<Value>)>> {
    let expected = ordered_set(expected_paths)?.order();
    let known: BTreeSet<PyStr> = expected
        .iter()
        .filter_map(|v| v.as_str().map(units_of))
        .collect();
    let unexpected: BTreeSet<PyStr> = actual.difference(&known).cloned().collect();
    if unexpected.is_empty() {
        return Ok(None);
    }
    Ok(Some((unexpected, expected)))
}

/// `assert_staged_path_set_within(repo_root, expected_paths)`
/// (workflow_state.py:2688): `UnexpectedStagedPathSetError` when the staged diff
/// names a path outside `expected_paths`.
pub fn assert_staged_path_set_within(
    git: &dyn GitRunner,
    repo_root: &Path,
    expected_paths: &Value,
) -> R<()> {
    let actual = git_path_set(
        git,
        &[
            "git",
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            "--cached",
            "HEAD",
        ],
        repo_root,
    )?;
    if let Some((unexpected, expected)) = unexpected_and_expected(&actual, expected_paths)? {
        return Err(Error::workflow(
            "UnexpectedStagedPathSetError",
            format!(
                "staged diff includes unexpected paths {}, outside the resolved \
                 approval-commit member set {}",
                repr_sorted(&unexpected),
                repr_values(&py_sorted(&expected)?)
            ),
        ));
    }
    Ok(())
}

/// `assert_committed_path_set_matches(repo_root, commit, expected_paths)`
/// (workflow_state.py:2747): `CommittedPathSetMismatchError` when the commit's
/// own changed paths include one outside `expected_paths`.
pub fn assert_committed_path_set_matches(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    expected_paths: &Value,
) -> R<()> {
    let actual = git_path_set(
        git,
        &[
            "git",
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-z",
            "-r",
            commit,
        ],
        repo_root,
    )?;
    if let Some((unexpected, expected)) = unexpected_and_expected(&actual, expected_paths)? {
        return Err(Error::workflow(
            "CommittedPathSetMismatchError",
            format!(
                "commit {commit}'s own changed-path set includes unexpected paths {}, outside \
                 the resolved approval-commit member set {}",
                repr_sorted(&unexpected),
                repr_values(&py_sorted(&expected)?)
            ),
        ));
    }
    Ok(())
}

/// `_dirty_paths(repo_root)` (workflow_state.py:10075): staged, unstaged and
/// untracked-but-not-ignored paths.
pub fn dirty_paths(git: &dyn GitRunner, repo_root: &Path) -> R<BTreeSet<String>> {
    let changed = run_text(
        git,
        &["git", "diff", "--name-only", "-z", "HEAD"],
        repo_root,
        GitEnv::Inherit,
    )?;
    let untracked = run_text(
        git,
        &["git", "ls-files", "--others", "--exclude-standard", "-z"],
        repo_root,
        GitEnv::Inherit,
    )?;
    let mut paths = nul_set(&changed);
    paths.extend(nul_set(&untracked));
    Ok(paths)
}

/// `_changed_paths_between(repo_root, base, head)` (workflow_state.py:10113).
pub fn changed_paths_between(
    git: &dyn GitRunner,
    repo_root: &Path,
    base: &str,
    head: &str,
) -> R<BTreeSet<String>> {
    let out = run_text(
        git,
        &["git", "diff", "--name-only", "-z", base, head],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(nul_set(&out))
}

// ---------------------------------------------------------------------------
// Committed blobs and the plan-approval state.
// ---------------------------------------------------------------------------

/// `verify_committed_blob_sha256(repo_root, commit, rel_path, expected_sha256)`
/// (workflow_state.py:2730): `CommittedBlobMismatchError` on a mismatch.
pub fn verify_committed_blob_sha256(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    rel_path: &str,
    expected_sha256: &str,
) -> R<()> {
    verify_committed_blob_sha256_value(
        git,
        repo_root,
        commit,
        rel_path,
        &Value::String(expected_sha256.to_owned()),
    )
}

/// `actual != expected` of a computed sha256 (a `str`) and a pinned one decoded from JSON: only an
/// equal `str` matches, whatever `str()` of another type would print.
pub(crate) fn pinned_sha256_differs(expected: &Value, actual: &str) -> bool {
    expected.as_str() != Some(actual)
}

/// [`verify_committed_blob_sha256`] with the pinned sha256 as a decoded value (a journal's
/// `fifth_member_sha256`): compared with Python's `!=` (only an equal `str` matches) and
/// formatted with `str()`.
pub fn verify_committed_blob_sha256_value(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    rel_path: &str,
    expected_sha256: &Value,
) -> R<()> {
    let actual = sha256_hex(&read_committed_bytes(git, repo_root, commit, rel_path)?);
    if pinned_sha256_differs(expected_sha256, &actual) {
        return Err(Error::workflow(
            "CommittedBlobMismatchError",
            format!(
                "{rel_path} at {commit}: committed blob sha256 {actual} does not \
                 match the sha256 {} pinned before staging",
                py_str_value(expected_sha256)
            ),
        ));
    }
    Ok(())
}

/// `rollback_plan_approval_write(repo_root, state_path, pre_write_bytes,
/// commit_created=...)` (workflow_state.py:3091): `git reset HEAD~1` (or `git
/// reset HEAD`), then the state file's bytes back to `pre_write_bytes`.
pub fn rollback_plan_approval_write(
    git: &dyn GitRunner,
    repo_root: &Path,
    state_path: &str,
    pre_write_bytes: &[u8],
    commit_created: bool,
) -> R<()> {
    let target = if commit_created { "HEAD~1" } else { "HEAD" };
    run_text(git, &["git", "reset", target], repo_root, GitEnv::Inherit)?;
    // `(repo_root / state_path).write_bytes(...)`: `open(path, "wb")`, `write`.
    let full = py_join(repo_root, Path::new(state_path));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&full)
        .map_err(|e| oserror(&e, Some(&full), None))?;
    std::io::Write::write_all(&mut file, pre_write_bytes).map_err(|e| oserror(&e, None, None))?;
    Ok(())
}

/// `verify_committed_plan_approval_state_blob(repo_root, commit, expected_sha256,
/// state_path=...)` (workflow_state.py:4381); `state_path` is `str(state_path)`.
pub fn verify_committed_plan_approval_state_blob(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    expected_sha256: &str,
    state_path: &str,
) -> R<()> {
    verify_committed_plan_approval_state_blob_value(
        git,
        repo_root,
        commit,
        &Value::String(expected_sha256.to_owned()),
        state_path,
    )
}

/// [`verify_committed_plan_approval_state_blob`] with the pinned sha256 as a decoded value (a
/// journal's `expected_post_state_sha256`): compared with Python's `!=`, formatted with `str()`.
pub fn verify_committed_plan_approval_state_blob_value(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    expected_sha256: &Value,
    state_path: &str,
) -> R<()> {
    let actual = sha256_hex(&read_committed_bytes(git, repo_root, commit, state_path)?);
    if pinned_sha256_differs(expected_sha256, &actual) {
        return Err(Error::workflow(
            "CommittedStateBlobMismatchError",
            format!(
                "{state_path} at {commit}: committed blob sha256 {actual} does not match \
                 the sha256 {} pinned in the plan-approval journal",
                py_str_value(expected_sha256)
            ),
        ));
    }
    Ok(())
}

/// `materialize_plan_approval_state(repo_root, commit, expected_sha256,
/// state_path=...)` (workflow_state.py:4397): the committed bytes, verified,
/// published to the working-tree copy through a same-directory temp file, `fsync`
/// and `os.replace`, then read back and verified.
pub fn materialize_plan_approval_state(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    commit: &str,
    expected_sha256: &str,
    state_path: &str,
) -> R<()> {
    let committed = read_committed_bytes(git, repo_root, commit, state_path)?;
    let actual = sha256_hex(&committed);
    if actual != expected_sha256 {
        return Err(Error::workflow(
            "CommittedStateBlobMismatchError",
            format!(
                "{state_path} at {commit}: committed blob sha256 {actual} does not match \
                 the sha256 {expected_sha256} pinned in the plan-approval journal -- \
                 refusing to materialize unverified content"
            ),
        ));
    }
    let full = py_join(repo_root, Path::new(state_path));
    let parent = py_parent(&full);
    let prefix = format!(".{}-", py_name(&full));
    let (tmp, mut file) = crate::state_io::make_temp(temp, &parent, &prefix, ".tmp")?;
    let attempt = (|| -> R<()> {
        crate::state_io::write_flush_fsync(&mut file, &committed)
            .map_err(|e| oserror(&e, None, None))?;
        drop(file);
        crate::state_io::replace(&tmp, &full)?;
        Ok(())
    })();
    if let Err(e) = attempt {
        unlink_missing_ok(&tmp)?;
        return Err(e);
    }
    let on_disk = read_bytes(&full).map_err(|f| f.exception(&full))?;
    let materialized = sha256_hex(&on_disk);
    if materialized != expected_sha256 {
        return Err(Error::workflow(
            "MaterializedStateBlobMismatchError",
            format!(
                "{state_path}: materialized working-tree bytes sha256 {materialized} \
                 do not match the expected sha256 {expected_sha256} immediately after writing"
            ),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Identity, origination and worktrees.
// ---------------------------------------------------------------------------

/// `_git_identity(repo_root)` (workflow_state.py:5427): `(repo_root,
/// git_common_dir, worktree_root)` as `WORKTREE_IDENTITY.json` stores them.
pub fn git_identity(git: &dyn GitRunner, repo_root: &Path) -> R<(String, String, String)> {
    let top = run_text(
        git,
        &["git", "rev-parse", "--show-toplevel"],
        repo_root,
        GitEnv::Inherit,
    )?;
    let top = py_strip(&top).to_owned();
    let raw = run_text(
        git,
        &["git", "rev-parse", "--git-common-dir"],
        repo_root,
        GitEnv::Inherit,
    )?;
    let raw = py_strip(&raw);
    let common = if raw.starts_with('/') {
        raw.to_owned()
    } else {
        let joined = py_join(repo_root, Path::new(raw));
        let resolved = py_realpath(&joined)?;
        // A name that is not UTF-8 shows as its `\udcXX` escapes (DIV-NONUTF8-PATH-STR).
        py_path_str(&resolved)
    };
    Ok((top.clone(), common, top))
}

/// `origination_reference_commits(repo_root, state_rel_path)`
/// (workflow_state.py:5634): every commit reachable from any ref that changed
/// the state document; an unresolvable reference is
/// `CheckpointOriginationUnprovableError`.
pub fn origination_reference_commits(
    git: &dyn GitRunner,
    repo_root: &Path,
    state_rel_path: &str,
) -> R<Vec<String>> {
    let out = match run_text(
        git,
        &[
            "git",
            "rev-list",
            "--all",
            "--full-history",
            "--",
            state_rel_path,
        ],
        repo_root,
        GitEnv::Inherit,
    ) {
        Ok(out) => out,
        Err(GitError::CalledProcess {
            returncode,
            cmd,
            stdout,
            stderr,
            positional_output,
        }) => {
            let exc = GitError::CalledProcess {
                returncode,
                cmd,
                stdout,
                stderr,
                positional_output,
            };
            let mut evidence = Map::new();
            evidence.insert(
                "route".into(),
                Value::String("reference_unresolvable".into()),
            );
            evidence.insert(
                "state_rel_path".into(),
                Value::String(state_rel_path.to_owned()),
            );
            return Err(Error::Workflow(
                crate::errors::WorkflowError::checkpoint_origination_unprovable(
                    format!(
                        "origination reference could not be resolved for {}: {exc}",
                        py_repr_str(state_rel_path)
                    ),
                    Value::Object(evidence),
                ),
            ));
        }
        Err(other) => return Err(other.into()),
    };
    Ok(nonempty_lines(&out))
}

/// `_worktree_git_dir(repo_root)` (workflow_state.py:5879): `git rev-parse
/// --absolute-git-dir`.
pub fn worktree_git_dir(git: &dyn GitRunner, repo_root: &Path) -> R<String> {
    let out = run_text(
        git,
        &["git", "rev-parse", "--absolute-git-dir"],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(py_strip(&out).to_owned())
}

/// `committed_checkpoint_status(repo_root, work_item_id, checkpoint_id,
/// state_rel_path=...)` (workflow_state.py:6737): the checkpoint's status in the
/// state committed at `HEAD`; `None` when it cannot be read.
pub fn committed_checkpoint_status(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    checkpoint_id: &str,
    state_rel_path: Option<&str>,
) -> R<Option<Value>> {
    let rel = match state_rel_path {
        Some(p) if !p.is_empty() => p,
        _ => DEFAULT_STATE_PATH,
    };
    let blob = match run_text(
        git,
        &["git", "show", &format!("HEAD:{rel}")],
        repo_root,
        GitEnv::Inherit,
    ) {
        Ok(b) => b,
        Err(GitError::CalledProcess { .. }) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let state = match loads(&blob) {
        Ok(v) => v,
        Err(LoadsError::Decode(_)) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let items = get_or_empty(&state, "work_items")?;
    let Some(item @ Value::Object(_)) = attr_get(&items, work_item_id)? else {
        return Ok(None);
    };
    let checkpoints = get_or_empty(item, "checkpoints")?;
    let entry = get_or_empty(&checkpoints, checkpoint_id)?;
    Ok(attr_get(&entry, "status")?.cloned())
}

/// `registered_worktrees(repo_root)` (workflow_state.py:7178): `git worktree list
/// --porcelain`, one dict per block.
pub fn registered_worktrees(git: &dyn GitRunner, repo_root: &Path) -> R<Vec<Map<String, Value>>> {
    let out = run_text(
        git,
        &["git", "worktree", "list", "--porcelain"],
        repo_root,
        GitEnv::Inherit,
    )?;
    let mut entries = Vec::new();
    let mut current: Map<String, Value> = Map::new();
    for line in splitlines(&out, false) {
        if py_strip(line).is_empty() {
            if !current.is_empty() {
                entries.push(std::mem::take(&mut current));
            }
            continue;
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        current.insert(key.to_owned(), Value::String(value.to_owned()));
    }
    if !current.is_empty() {
        entries.push(current);
    }
    Ok(entries)
}

/// `workflow_release_version_key(version)` (workflow_state.py:7954): the integer
/// parts of a dot, dash or underscore separated version; `None` for anything not
/// made of `isdigit()` parts. A part `int()` refuses (`'\u{b2}'`, more than 4300
/// digits) is a `ValueError`.
pub fn workflow_release_version_key(version: &Value) -> R<Option<Vec<Value>>> {
    let Value::String(text) = version else {
        return Ok(None);
    };
    if text.is_empty() {
        return Ok(None);
    }
    let parts: Vec<&str> = text.split(['.', '-', '_']).collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || !p.chars().all(is_digit))
    {
        return Ok(None);
    }
    let mut key = Vec::with_capacity(parts.len());
    for part in parts {
        let digits = int_of_digits(part).map_err(|m| Error::builtin("ValueError", m))?;
        let number: Value = serde_json::from_str(&digits)
            .map_err(|e| Error::builtin("ValueError", e.to_string()))?;
        key.push(number);
    }
    Ok(Some(key))
}

// ---------------------------------------------------------------------------
// The `_git_probe` readers.
// ---------------------------------------------------------------------------

fn commit_probe(git: &dyn GitRunner, cwd: &Path, rev: &str) -> R<crate::git::GitOutput> {
    Ok(probe(
        git,
        cwd,
        &["rev-parse", "--verify", "-q", &format!("{rev}^{{commit}}")],
    )?)
}

/// `_committed_blob(cwd, rev, rel_path)` (workflow_state.py:7983): the blob's
/// bytes, `None` when `rev` or the path does not resolve, and
/// `LifecycleStateUnreadableError` when git cannot show a blob it listed.
pub fn committed_blob(
    git: &dyn GitRunner,
    cwd: &Path,
    rev: &str,
    rel_path: &str,
) -> R<Option<Vec<u8>>> {
    if commit_probe(git, cwd, rev)?.status != 0 {
        return Ok(None);
    }
    let exists = probe(git, cwd, &["cat-file", "-e", &format!("{rev}:{rel_path}")])?;
    if exists.status != 0 {
        return Ok(None);
    }
    let shown = probe(
        git,
        cwd,
        &["cat-file", "blob", &format!("{rev}:{rel_path}")],
    )?;
    if shown.status != 0 {
        let stderr = String::from_utf8_lossy(&shown.stderr);
        return Err(Error::workflow(
            "LifecycleStateUnreadableError",
            format!(
                "cannot read {rev}:{rel_path} in {} ({})",
                py_path_str(cwd),
                py_strip(&stderr)
            ),
        ));
    }
    Ok(Some(shown.stdout))
}

/// `_rev_sha(cwd, rev)` (workflow_state.py:7998): the commit `rev` names, or `None`.
pub fn rev_sha(git: &dyn GitRunner, cwd: &Path, rev: &str) -> R<Option<String>> {
    let out = commit_probe(git, cwd, rev)?;
    if out.status != 0 {
        return Ok(None);
    }
    let text = decode_utf8_strict(&out.stdout)?;
    Ok(Some(py_strip(&text).to_owned()))
}

/// `_symbolic_head_branch(cwd)` (workflow_state.py:8003): the branch `HEAD` is a
/// symbolic ref to, `None` when detached.
pub fn symbolic_head_branch(git: &dyn GitRunner, cwd: &Path) -> R<Option<String>> {
    let out = probe(git, cwd, &["symbolic-ref", "-q", "HEAD"])?;
    let reference = if out.status == 0 {
        py_strip(&decode_utf8_strict(&out.stdout)?).to_owned()
    } else {
        String::new()
    };
    Ok(reference.strip_prefix("refs/heads/").map(str::to_owned))
}

/// `os.path.realpath(value)`: a str resolves, anything else is the `TypeError` of `os.fspath`.
fn realpath_of(value: &Value) -> R<PathBuf> {
    match value {
        Value::String(s) => Ok(py_realpath(Path::new(s))?),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "expected str, bytes or os.PathLike object, not {}",
                py_type_name(other)
            ),
        )),
    }
}

/// `_find_probed_worktree(probe, root, git_dir)` (workflow_state.py:8144): the
/// registered worktree whose real path, or else whose admin directory, matches a
/// recorded identity. `root` and `git_dir` are the recorded values as decoded (a hand-edited
/// one of another type raises Python's error).
pub fn find_probed_worktree(
    git: &dyn GitRunner,
    probe_doc: &Value,
    root: &Value,
    git_dir: &Value,
) -> R<Option<Value>> {
    let real_root = if py_truthy(root) {
        Some(realpath_of(root)?)
    } else {
        None
    };
    let worktrees = py_iter(py_subscript(probe_doc, "worktrees")?)?;
    if let Some(real_root) = &real_root {
        for worktree in &worktrees {
            let real = py_subscript(worktree, "realpath")?;
            if matches!(real, Value::String(s) if s.as_bytes() == real_root.as_os_str().as_bytes())
            {
                return Ok(Some(worktree.clone()));
            }
        }
    }
    if py_truthy(git_dir) {
        for worktree in py_iter(py_subscript(probe_doc, "worktrees")?)? {
            let path = py_str_value(py_subscript(&worktree, "path")?);
            let out = probe(git, Path::new(&path), &["rev-parse", "--absolute-git-dir"])?;
            if out.status == 0 {
                let text = decode_utf8_strict(&out.stdout)?;
                let probed = realpath_of(&Value::String(py_strip(&text).to_owned()))?;
                if probed.as_os_str() == realpath_of(git_dir)?.as_os_str() {
                    return Ok(Some(worktree));
                }
            }
        }
    }
    Ok(None)
}

/// `_activation_event_description(repo_root, event)` (workflow_state.py:10205):
/// `(activated, description)` of a `find_latest_activation_event` result.
pub fn activation_event_description(
    git: &dyn GitRunner,
    repo_root: &Path,
    kind: &str,
    destination_version: Option<&str>,
    commit: &str,
) -> R<(bool, String)> {
    let shown = |raw: Option<&str>| raw.map_or("None".to_owned(), py_repr_str);
    if kind == "activation" {
        if let Some(v) = destination_version.filter(|v| !v.is_empty()) {
            return Ok((true, format!("Workflow {v}")));
        }
        let trailers = commit_trailers(git, repo_root, commit)?;
        return Ok((
            true,
            format!(
                "an unresolvable Workflow-Activation trailer value {}",
                shown(trailers.get("Workflow-Activation"))
            ),
        ));
    }
    if let Some(v) = destination_version.filter(|v| !v.is_empty()) {
        return Ok((v != "1", format!("Workflow {v}")));
    }
    let trailers = commit_trailers(git, repo_root, commit)?;
    Ok((
        true,
        format!(
            "an unresolvable Workflow-Rollback trailer value {}",
            shown(trailers.get("Workflow-Rollback"))
        ),
    ))
}

// ---------------------------------------------------------------------------
// Hardened object readers.
// ---------------------------------------------------------------------------

/// One blob of `_ls_tree_at_commit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeBlob {
    pub path: String,
    pub mode: String,
    pub blob: String,
}

/// `_ls_tree_at_commit(repo_root, commit, prefix)` (workflow_state.py:11719):
/// every tracked blob under `prefix` at `commit`.
pub fn ls_tree_at_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    prefix: &str,
) -> R<Vec<TreeBlob>> {
    let out = hardened_run(
        git,
        &["ls-tree", "-r", "-z", commit, "--", prefix],
        repo_root,
    )?;
    let mut entries = Vec::new();
    for line in out.split('\0') {
        if line.is_empty() {
            continue;
        }
        let (meta, path) = line.split_once('\t').unwrap_or((line, ""));
        let parts = py_split_ws(meta);
        if parts.len() != 3 {
            continue;
        }
        if parts[1] != "blob" {
            continue;
        }
        entries.push(TreeBlob {
            path: path.to_owned(),
            mode: parts[0].to_owned(),
            blob: parts[2].to_owned(),
        });
    }
    Ok(entries)
}

/// `_highest_missing_test_item(repo_root, commit, plan_path=...)`
/// (workflow_state.py:12312): the highest top-level number under the plan's
/// `## Missing tests` heading at `commit`, as canonical decimal text.
pub fn highest_missing_test_item(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    plan_path: &str,
) -> R<String> {
    let text = hardened_run(git, &["show", &format!("{commit}:{plan_path}")], repo_root)?;
    let lines = splitlines(&text, false);
    let heading = CHECKPOINT_REACHABILITY_MISSING_TESTS_HEADING;
    let Some(start) = lines.iter().position(|l| l.starts_with(heading)) else {
        return Err(Error::workflow(
            "ReconciliationTableParseError",
            format!("no {} heading found in {plan_path}", py_repr_str(heading)),
        ));
    };
    let end = (start + 1..lines.len())
        .find(|i| lines[*i].starts_with("## "))
        .unwrap_or(lines.len());
    let mut best: Option<String> = None;
    for line in &lines[start..end] {
        // `re.match(r"^(\d+)\. ", line)`: a run of Nd digits, then a full stop and a space.
        let digits: String = line.chars().take_while(|c| is_decimal(*c)).collect();
        if digits.is_empty() || !line[digits.len()..].starts_with(". ") {
            continue;
        }
        let value = int_of_digits(&digits).map_err(|m| Error::builtin("ValueError", m))?;
        let bigger = best
            .as_ref()
            .is_none_or(|b| value.len() > b.len() || (value.len() == b.len() && value > *b));
        if bigger {
            best = Some(value);
        }
    }
    best.ok_or_else(|| {
        Error::workflow(
            "ReconciliationTableParseError",
            format!(
                "{} section parsed to zero numbered items",
                py_repr_str(heading)
            ),
        )
    })
}

/// `_git_show_json_at_commit(repo_root, commit, rel_path)`
/// (workflow_state.py:12590): the JSON file at a pinned commit, `None` when git
/// cannot show it, a `JSONDecodeError` when it is malformed.
pub fn git_show_json_at_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    rel_path: &str,
) -> R<Option<Value>> {
    let text = match hardened_run(git, &["show", &format!("{commit}:{rel_path}")], repo_root) {
        Ok(t) => t,
        Err(GitError::CalledProcess { .. }) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    Ok(Some(loads(&text)?))
}

/// `_git_ls_tree_blobs(scratch_dir, commit)` (workflow_state.py:12658): every
/// blob `commit` provides, by path, as `(mode, blob)`.
pub fn git_ls_tree_blobs(
    git: &dyn GitRunner,
    scratch_dir: &Path,
    commit: &str,
) -> R<BTreeMap<String, (String, String)>> {
    let hooks_dir = py_join(scratch_dir, Path::new(".git/hooks"));
    let hooks = format!("core.hooksPath={}", py_path_str(&hooks_dir));
    let output = hardened_run(
        git,
        &["-c", &hooks, "ls-tree", "-r", "-z", "--full-tree", commit],
        scratch_dir,
    )?;
    let mut entries = BTreeMap::new();
    for record in output.split('\0') {
        if record.is_empty() {
            continue;
        }
        let (meta, path) = record.split_once('\t').unwrap_or((record, ""));
        let parts: Vec<&str> = meta.split(' ').collect();
        unpack3(&parts)?;
        entries.insert(path.to_owned(), (parts[0].to_owned(), parts[2].to_owned()));
    }
    Ok(entries)
}

/// `_materialize_census(scratch_dir, repo_root, census)` (workflow_state.py:13264):
/// every `{path, blob}` entry's bytes written under `scratch_dir`, the
/// `scripts/` prefix dropped.
pub fn materialize_census(
    git: &dyn GitRunner,
    scratch_dir: &Path,
    repo_root: &Path,
    census: &[Value],
) -> R<()> {
    let prefix = format!("{}/", VERIFIER_SOURCE_ROOT.trim_end_matches('/'));
    for entry in census {
        let rel = py_subscript(entry, "path")?;
        let Value::String(rel) = rel else {
            return Err(Error::builtin(
                "AttributeError",
                format!(
                    "'{}' object has no attribute 'startswith'",
                    py_type_name(rel)
                ),
            ));
        };
        let rel = rel.strip_prefix(prefix.as_str()).unwrap_or(rel);
        let dest = py_join(scratch_dir, Path::new(rel));
        mkdir_parents_exist_ok(&py_parent(&dest))?;
        let blob = py_subscript(entry, "blob")?;
        let Value::String(blob) = blob else {
            return Err(Error::builtin(
                "TypeError",
                format!(
                    "expected str, bytes or os.PathLike object, not {}",
                    py_type_name(blob)
                ),
            ));
        };
        let bytes = hardened_run_bytes(git, &["cat-file", "blob", blob], repo_root)?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&dest)
            .map_err(|e| oserror(&e, Some(&dest), None))?;
        std::io::Write::write_all(&mut file, &bytes).map_err(|e| oserror(&e, None, None))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The interpreter drivers.
// ---------------------------------------------------------------------------

/// Seconds `subprocess.run(..., timeout=120)` waits for a driver.
pub const DRIVER_TIMEOUT_SECS: u64 = 120;

/// The finished driver process: `(returncode, stdout, stderr)`, text mode.
struct DriverRun {
    returncode: i32,
    stdout: String,
    stderr: String,
}

/// `tempfile.mkdtemp(prefix=...)` through the seam; the error names the directory
/// CPython tried (random, so only the shape is reproduced).
pub(crate) fn make_driver_dir(temp: &dyn TempRoot, prefix: &str) -> R<PathBuf> {
    temp.make_dir(prefix).map_err(|e| {
        let root = temp.root().unwrap_or_else(|_| PathBuf::from("."));
        let tried = root.join(format!("{prefix}XXXXXXXX"));
        oserror(&e, Some(&tried), None).into()
    })
}

/// Writes `source` to `<dir>/<name>` (`Path.write_text`), then runs
/// `[sys.executable, "-I", "-B", "-S", driver]` with `env={"PATH": ...} + extra`,
/// text mode, `timeout=120`; the directory is removed on every exit
/// (`shutil.rmtree(ignore_errors=True)`).
fn run_driver(
    python: &dyn GitRunner,
    temp: &dyn TempRoot,
    dir_prefix: &str,
    file_name: &str,
    source: &str,
    cwd: Option<&Path>,
    extra_env: &[(String, String)],
) -> R<DriverRun> {
    let dir = make_driver_dir(temp, dir_prefix)?;
    let attempt = (|| -> R<DriverRun> {
        let driver = py_join(&dir, Path::new(file_name));
        std::fs::write(&driver, source).map_err(|e| oserror(&e, Some(&driver), None))?;
        let mut env_set = vec![("PATH".to_owned(), std::env::var("PATH").unwrap_or_default())];
        for (k, v) in extra_env {
            match env_set.iter_mut().find(|(name, _)| name == k) {
                Some(slot) => slot.1 = v.clone(),
                None => env_set.push((k.clone(), v.clone())),
            }
        }
        let cmd = GitCommand {
            args: vec!["-I".into(), "-B".into(), "-S".into(), py_path_str(&driver)],
            cwd: cwd.map(Path::to_path_buf),
            cwd_repr: crate::git::CwdRepr::Str,
            env_remove: current_env()
                .keys()
                .map(|k| k.to_string_lossy().into_owned())
                .collect(),
            env_set,
            stdin: None,
            timeout: Some(Timeout::Int(DRIVER_TIMEOUT_SECS)),
        };
        let out = match python.run(&cmd) {
            Ok(o) => o,
            Err(RunFailure::Spawn(e)) => return Err(GitError::Spawn(e).into()),
            Err(RunFailure::Value(text)) => return Err(GitError::Value(text).into()),
            Err(RunFailure::TimedOut) => {
                let mut argv = vec!["python3".to_owned()];
                argv.extend(cmd.args.iter().cloned());
                return Err(GitError::Timeout {
                    cmd: argv,
                    timeout: Timeout::Int(DRIVER_TIMEOUT_SECS),
                }
                .into());
            }
        };
        let stdout = decode_text_mode(&out.stdout)?;
        let stderr = decode_text_mode(&out.stderr)?;
        Ok(DriverRun {
            returncode: out.status,
            stdout,
            stderr,
        })
    })();
    rmtree_ignore_errors(&dir);
    attempt
}

/// The driver source of the two named-test runners (they differ only in the
/// `sys.path` entry).
fn evidence_driver(scripts_dir: &Path, test_id: &str) -> String {
    format!(
        "import json, sys, unittest\n\
         sys.path.insert(0, {})\n\
         try:\n    _suite = unittest.TestLoader().loadTestsFromName({})\n\
         except Exception as _exc:\n    print(json.dumps({{'ok': False, 'detail': 'unresolvable: ' + repr(_exc)}}))\n    sys.exit(0)\n\
         if _suite.countTestCases() == 0:\n    print(json.dumps({{'ok': False, 'detail': 'resolved to zero test cases'}}))\n    sys.exit(0)\n\
         _result = unittest.TestResult()\n\
         _suite.run(_result)\n\
         _ok = _result.wasSuccessful()\n\
         _detail = '' if _ok else str(_result.failures + _result.errors)\n\
         print(json.dumps({{'ok': _ok, 'detail': _detail}}))\n",
        crate::state_reader::py_repr_path(scripts_dir),
        py_repr_str(test_id)
    )
}

/// The shared tail of the two named-test runners: `(passed, detail)` from the
/// driver's last output line.
fn evidence_verdict(run: DriverRun) -> R<(bool, Value)> {
    let stdout = py_strip(&run.stdout);
    if stdout.is_empty() {
        return Ok((
            false,
            Value::String(format!(
                "isolated evidence process produced no output: rc={} stderr={}",
                run.returncode,
                py_repr_str(&run.stderr)
            )),
        ));
    }
    let last = splitlines(stdout, false).pop().unwrap_or("");
    let payload = match loads(last) {
        Ok(p) => p,
        Err(LoadsError::Decode(_)) => {
            return Ok((
                false,
                Value::String(format!(
                    "isolated evidence process produced non-JSON output: {}",
                    py_repr_str(stdout)
                )),
            ))
        }
        Err(e) => return Err(e.into()),
    };
    let ok = attr_get(&payload, "ok")?.is_some_and(py_truthy);
    let detail = attr_get(&payload, "detail")?
        .cloned()
        .unwrap_or_else(|| Value::String(String::new()));
    Ok((ok, detail))
}

/// `_load_and_run_named_test(repo_root, test_id)` (workflow_state.py:12214):
/// resolves and runs one dotted unittest id against the live `scripts/` in a
/// fresh `-I -B -S` interpreter; any failure is `(false, reason)`.
pub fn load_and_run_named_test(
    python: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    test_id: &str,
) -> R<(bool, Value)> {
    let scripts_dir = py_join(repo_root, Path::new("scripts"));
    let source = evidence_driver(&scripts_dir, test_id);
    let run = run_driver(
        python,
        temp,
        "wfr69-evidence-driver-",
        "run_evidence.py",
        &source,
        Some(&scripts_dir),
        &[],
    )?;
    evidence_verdict(run)
}

/// `_run_named_test_in_scratch(scratch_dir, test_id)` (workflow_state.py:12920):
/// as [`load_and_run_named_test`] against a materialised pinned worktree, with
/// `cwd` the worktree root.
pub fn run_named_test_in_scratch(
    python: &dyn GitRunner,
    temp: &dyn TempRoot,
    scratch_dir: &Path,
    test_id: &str,
) -> R<(bool, Value)> {
    let scripts_dir = py_join(scratch_dir, Path::new("scripts"));
    let source = evidence_driver(&scripts_dir, test_id);
    let run = run_driver(
        python,
        temp,
        "wfo-ledger-evidence-driver-",
        "run_evidence.py",
        &source,
        Some(scratch_dir),
        &[],
    )?;
    evidence_verdict(run)
}

/// `_run_verifier_driver(scratch_dir, driver_src, extra_env=...)`
/// (workflow_state.py:13313): `driver_src` in a fresh isolated interpreter;
/// `VerifierExecutionError` when it prints nothing, a non-JSON last line, or a
/// payload whose `status` is `ERROR`. `scratch_dir` is unused, as in Python.
pub fn run_verifier_driver(
    python: &dyn GitRunner,
    temp: &dyn TempRoot,
    _scratch_dir: &Path,
    driver_src: &str,
    extra_env: &[(String, String)],
) -> R<Value> {
    let run = run_driver(
        python,
        temp,
        "wfo-verifier-driver-",
        "run_verifier.py",
        driver_src,
        None,
        extra_env,
    )?;
    let refuse = |m: String| Error::workflow("VerifierExecutionError", m);
    let stdout = py_strip(&run.stdout);
    if stdout.is_empty() {
        return Err(refuse(format!(
            "isolated verifier process produced no output: rc={} stderr={}",
            run.returncode,
            py_repr_str(&run.stderr)
        )));
    }
    let last = splitlines(stdout, false).pop().unwrap_or("");
    let payload = match loads(last) {
        Ok(p) => p,
        Err(LoadsError::Decode(_)) => {
            return Err(refuse(format!(
                "isolated verifier process produced non-JSON output: {}",
                py_repr_str(stdout)
            )))
        }
        Err(e) => return Err(e.into()),
    };
    if matches!(attr_get(&payload, "status")?, Some(Value::String(s)) if s == "ERROR") {
        let detail = match attr_get(&payload, "detail")? {
            Some(d) => py_str_value(d),
            None => "unknown isolated-verifier error".to_owned(),
        };
        return Err(refuse(detail));
    }
    Ok(payload)
}

// ---------------------------------------------------------------------------
// Per-commit state diffs and trailer predicates.
// ---------------------------------------------------------------------------

/// `_bundle_generation_record_chain_tip(repo_root, commit, value, candidates)`
/// (workflow_state.py:15445): no other candidate carries `Workflow-Supersedes:
/// <commit>`. `value` is unused, as in Python.
pub fn bundle_generation_record_chain_tip(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    _value: &str,
    candidates: &[String],
) -> R<bool> {
    for other in candidates {
        if other == commit {
            continue;
        }
        let trailers = commit_trailers(git, repo_root, other)?;
        if trailers.get("Workflow-Supersedes") == Some(commit) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The two committed states of a commit and its first parent
/// (`_read_json_at_commit_or_empty` on each, parent first).
fn parent_and_commit_states(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
) -> R<(Value, Value)> {
    let parent = parent_of(git, repo_root, commit)?;
    let before = read_json_at_commit_or_empty(git, repo_root, &parent, DEFAULT_STATE_PATH)?;
    let after = read_json_at_commit_or_empty(git, repo_root, commit, DEFAULT_STATE_PATH)?;
    Ok((before, after))
}

/// `set(value)`: a list's hashable elements, a dict's keys, a str's characters, in the table
/// order of CPython 3.14 (`pyfmt::setorder`).
fn ordered_set(value: &Value) -> R<OrderedSet> {
    let items = py_iter(value)?;
    for item in &items {
        py_key(item, Hashing::SetElement)?;
    }
    Ok(OrderedSet::new(if matches!(value, Value::Object(_)) {
        SetSource::DictKeys(&items)
    } else {
        SetSource::Iterable(&items)
    }))
}

/// `key in container` for a container that Python treats as a dict (a list or str
/// container is what a hand-edited state can hold).
fn py_contains(container: &Value, key: &Value) -> R<bool> {
    match container {
        Value::Object(m) => Ok(matches!(key, Value::String(k) if m.contains_key(k))),
        Value::Array(items) => Ok(items.iter().any(|e| py_eq(key, e))),
        Value::String(text) => match key {
            Value::String(k) => Ok(text.contains(k.as_str())),
            other => Err(Error::builtin(
                "TypeError",
                format!(
                    "'in <string>' requires string as left operand, not {}",
                    py_type_name(other)
                ),
            )),
        },
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "argument of type '{}' is not a container or iterable",
                py_type_name(other)
            ),
        )),
    }
}

/// `container.get(key)`: `None` for a missing key, `AttributeError` for a non-dict. A
/// non-str key is never in a decoded JSON dict.
fn get_by_value(container: &Value, key: &Value) -> R<Value> {
    let name = match key {
        Value::String(k) => k.as_str(),
        _ => "",
    };
    let found = py_get(container, name)?.cloned().unwrap_or(Value::Null);
    Ok(if matches!(key, Value::String(_)) {
        found
    } else {
        Value::Null
    })
}

/// `{k for k in set(a) | set(b) - {exclude} if <differs>}` in the set-iteration order of
/// CPython. `membership` adds the `(k in a) != (k in b)` test of the field and top-level
/// diffs; without it a missing key reads as `None`.
fn differing_keys(a: &Value, b: &Value, membership: bool, exclude: Option<&str>) -> R<Vec<Value>> {
    let union = ordered_set(a)?.union(&ordered_set(b)?);
    let keys = match exclude {
        Some(e) => union.difference_single(&Value::String(e.to_owned())),
        None => union.order(),
    };
    let mut out = Vec::new();
    for k in keys {
        let differs = if membership && py_contains(a, &k)? != py_contains(b, &k)? {
            true
        } else {
            !py_eq(&get_by_value(a, &k)?, &get_by_value(b, &k)?)
        };
        if differs {
            out.push(k);
        }
    }
    Ok(out)
}

/// `repr(list)` of already-sorted keys.
pub(crate) fn repr_values(keys: &[Value]) -> String {
    format!(
        "[{}]",
        keys.iter()
            .map(crate::pyfmt::py_repr_value)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Keys ordered for a stable frame (`sorted(keys, key=repr)`): the parity wrapper's order for
/// results that Python returns as a `set`.
fn sorted_for_frame(mut keys: Vec<Value>) -> Vec<Value> {
    keys.sort_by_key(crate::pyfmt::py_repr_value);
    keys
}

/// `_work_item_field_diff(repo_root, commit, work_item_id)`
/// (workflow_state.py:15524): the fields of `work_items[work_item_id]` that differ
/// between a commit's parent and the commit.
pub fn work_item_field_diff(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    work_item_id: &str,
) -> R<Vec<Value>> {
    Ok(sorted_for_frame(work_item_field_diff_set(
        git,
        repo_root,
        commit,
        work_item_id,
    )?))
}

/// The set `_work_item_field_diff` returns, in its iteration order (the callers sort it or
/// test membership; step 5b's `validate_technical_approval_commit`).
pub(crate) fn work_item_field_diff_set(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    work_item_id: &str,
) -> R<Vec<Value>> {
    let (before, after) = parent_and_commit_states(git, repo_root, commit)?;
    let before_items = get_or_empty(&before, "work_items")?;
    let after_items = get_or_empty(&after, "work_items")?;
    let before_item = get_or_empty(&before_items, work_item_id)?;
    let after_item = get_or_empty(&after_items, work_item_id)?;
    let out = differing_keys(&before_item, &after_item, true, None)?;
    Ok(reinsert_filtered(out))
}

/// Python filters into a NEW set (`{k for k in keys if ...}`); its slot order, not the
/// union's, is what `sorted(...)` walks when the keys hold no str (a str keeps document
/// order, DIV-HASH-SEED-ORDER).
fn reinsert_filtered(out: Vec<Value>) -> Vec<Value> {
    if out.iter().any(|k| matches!(k, Value::String(_))) {
        return out;
    }
    OrderedSet::new(SetSource::Iterable(&out)).order()
}

/// `.items()` of a state that must be a dict, minus `work_items`.
fn top_level_without_items(state: &Value) -> R<Value> {
    match state {
        Value::Object(m) => Ok(Value::Object(
            m.iter()
                .filter(|(k, _)| k.as_str() != "work_items")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        )),
        other => Err(Error::builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'items'", py_type_name(other)),
        )),
    }
}

/// `_forbidden_state_mutation(repo_root, commit, work_item_id)`
/// (workflow_state.py:15542): a description of the first change outside
/// `work_items[work_item_id]`, or `None`.
pub fn forbidden_state_mutation(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    work_item_id: &str,
) -> R<Option<String>> {
    let (before, after) = parent_and_commit_states(git, repo_root, commit)?;
    let before_top = top_level_without_items(&before)?;
    let after_top = top_level_without_items(&after)?;
    let changed_top = py_sorted(&differing_keys(&before_top, &after_top, true, None)?)?;
    if !changed_top.is_empty() {
        return Ok(Some(format!(
            "top-level field(s) {}",
            repr_values(&changed_top)
        )));
    }
    let before_items = get_or_empty(&before, "work_items")?;
    let after_items = get_or_empty(&after, "work_items")?;
    let changed_others = py_sorted(&differing_keys(
        &before_items,
        &after_items,
        true,
        Some(work_item_id),
    )?)?;
    if !changed_others.is_empty() {
        return Ok(Some(format!(
            "other work item(s) {}",
            repr_values(&changed_others)
        )));
    }
    Ok(None)
}

/// `_commit_top_level_diff(repo_root, commit)` (workflow_state.py:20892): the
/// top-level keys whose value differs between the first parent and the commit,
/// with both committed states.
pub fn commit_top_level_diff(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
) -> R<(Vec<Value>, Value, Value)> {
    let (before, after) = parent_and_commit_states(git, repo_root, commit)?;
    let changed = sorted_for_frame(differing_keys(&before, &after, false, None)?);
    Ok((changed, before, after))
}

/// `verify_legacy_branch_reconciliation(repo_root, *, reviewed_content_commit,
/// required_active_milestone_substring, head=..., active_milestone_path=...)`
/// (workflow_state.py:18747): `LegacyReconciliationError` unless the reviewed
/// commit is an ancestor of `head` and the milestone narrative at `head` holds the
/// substring.
pub fn verify_legacy_branch_reconciliation(
    git: &dyn GitRunner,
    repo_root: &Path,
    reviewed_content_commit: &str,
    required_active_milestone_substring: &str,
    head: &str,
    active_milestone_path: &str,
) -> R<()> {
    let refuse = |m: String| Error::workflow("LegacyReconciliationError", m);
    if !is_ancestor(git, repo_root, reviewed_content_commit, head)? {
        return Err(refuse(format!(
            "reviewed_content_commit {} is not a reachable ancestor of {} -- integrate the \
             branch into main before importing/adopting this legacy work item",
            py_repr_str(reviewed_content_commit),
            py_repr_str(head)
        )));
    }
    let actual = match run_text(
        git,
        &["git", "show", &format!("{head}:{active_milestone_path}")],
        repo_root,
        GitEnv::Inherit,
    ) {
        Ok(a) => a,
        Err(exc @ GitError::CalledProcess { .. }) => {
            return Err(refuse(format!(
                "{} is not readable at {}: {exc}",
                py_repr_str(active_milestone_path),
                py_repr_str(head)
            )))
        }
        Err(other) => return Err(other.into()),
    };
    if !actual.contains(required_active_milestone_substring) {
        return Err(refuse(format!(
            "{} at {} does not contain the expected substring {}",
            py_repr_str(active_milestone_path),
            py_repr_str(head),
            py_repr_str(required_active_milestone_substring)
        )));
    }
    Ok(())
}

/// `discover_legacy_retirement_commit(repo_root, work_item_id, head=...)`
/// (workflow_state.py:19014): the commit carrying both the retirement and the
/// work-item trailer, `None`, or `AmbiguousLegacyRetirementCommitError`.
pub fn discover_legacy_retirement_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    head: &str,
) -> R<Option<String>> {
    let out = run_text(
        git,
        &["git", "log", "--format=%H", head],
        repo_root,
        GitEnv::Inherit,
    )?;
    let mut matches = Vec::new();
    for commit in nonempty_lines(&out) {
        let trailers = commit_trailers(git, repo_root, &commit)?;
        if trailers.get("Workflow-Work-Item") == Some(work_item_id)
            && trailers.get(LEGACY_RETIREMENT_TRAILER) == Some(work_item_id)
        {
            matches.push(commit);
        }
    }
    if matches.len() > 1 {
        return Err(Error::workflow(
            "AmbiguousLegacyRetirementCommitError",
            format!(
                "{} commits carry {LEGACY_RETIREMENT_TRAILER}: {work_item_id} ({})",
                matches.len(),
                py_repr_list(&matches)
            ),
        ));
    }
    Ok(matches.into_iter().next())
}

// ---------------------------------------------------------------------------
// Index and HEAD.
// ---------------------------------------------------------------------------

/// `_assert_index_clean_apart_from_state(repo_root)` (workflow_state.py:21049):
/// `DirtyIndexBeforeStagingError` when anything but the state file is staged.
pub fn assert_index_clean_apart_from_state(git: &dyn GitRunner, repo_root: &Path) -> R<()> {
    let out = run_text(
        git,
        &["git", "diff", "--name-only", "--cached"],
        repo_root,
        GitEnv::Inherit,
    )?;
    let mut staged: Vec<String> = nonempty_lines(&out)
        .into_iter()
        .filter(|l| l != DEFAULT_STATE_PATH)
        .collect();
    if !staged.is_empty() {
        staged.sort();
        return Err(Error::workflow(
            "DirtyIndexBeforeStagingError",
            format!(
                "the index holds staged paths other than {DEFAULT_STATE_PATH}: {} -- unstage \
                 them before this commit",
                py_repr_list(&staged)
            ),
        ));
    }
    Ok(())
}

/// `_stage_state_for_commit(repo_root, scope)` (workflow_state.py:21061): the
/// scoped staging, else a plain `git add -- <state>`.
pub fn stage_state_for_commit(git: &dyn GitRunner, repo_root: &Path, scope: &Scope) -> R<()> {
    if !stage_scoped_state(git, repo_root, scope)? {
        run_text(
            git,
            &["git", "add", "--", DEFAULT_STATE_PATH],
            repo_root,
            GitEnv::Inherit,
        )?;
    }
    Ok(())
}

/// `_head_sha(repo_root)` (workflow_state.py:21066).
pub fn head_sha(git: &dyn GitRunner, repo_root: &Path) -> R<String> {
    let out = run_text(
        git,
        &["git", "rev-parse", "HEAD"],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(py_strip(&out).to_owned())
}

/// The first `python3` of the inherited `PATH` outside the repository that holds `place`, as an
/// absolute path, or the bare name when none is found.
pub fn system_python(place: &Path) -> SystemGit {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = HostPrograms::of_shell(place).path_for("python3".as_ref(), Some(&path));
    let found = std::env::split_paths(&path.unwrap_or_default())
        .map(|dir| dir.join("python3"))
        .find(|candidate| candidate.is_file());
    SystemGit::host_program(found.unwrap_or_else(|| "python3".into()), place)
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_pinned_sha256_matches_only_an_equal_str() {
        let ones = "1".repeat(64);
        let as_int: Value = serde_json::from_str(&ones).unwrap();
        assert!(super::pinned_sha256_differs(&as_int, &ones));
        assert!(!super::pinned_sha256_differs(
            &Value::String(ones.clone()),
            &ones
        ));
        assert!(super::pinned_sha256_differs(&Value::Null, "None"));
    }
    use super::*;
    use serde_json::json;

    #[test]
    fn filtered_keys_take_the_new_sets_slot_order() {
        // 2**70 collides with None, False, True in the union's slots; the comprehension's
        // fresh set reorders them (workflow_state.py:15536).
        let big: Value = serde_json::from_str("1180591620717411303424").unwrap();
        let out = vec![
            big.clone(),
            json!(null),
            json!(false),
            json!(true),
            json!(5),
            json!(-1),
        ];
        let got = reinsert_filtered(out);
        assert_eq!(
            got,
            vec![
                big,
                json!(false),
                json!(null),
                json!(true),
                json!(5),
                json!(-1)
            ]
        );
    }

    #[test]
    fn a_str_key_keeps_document_order() {
        let out = vec![json!("b"), json!(null), json!(false)];
        assert_eq!(reinsert_filtered(out.clone()), out);
    }
}
