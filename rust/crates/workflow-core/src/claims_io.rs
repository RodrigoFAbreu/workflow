//! Claims, observations, the identity document, identity-gap authorizations,
//! the review-feedback writer and the gate-evidence writer (port slice 3d;
//! `workflow_state.py` lines 5459-6252, 7026, 7198, 9854-9914, 12908, 18453,
//! 21576). Behaviour and step order are documented per function against the
//! Python line in `docs/STATE_IO.md`.
//!
//! Helpers classified `pure` in the baseline that these functions call
//! (`_assert_not_symlink`, `observation_id`, `unreadable_observation_id`,
//! `validate_worktree_identity`) are private ports here so the slice stands alone.
//!
//! Not ported here, because their bodies are made of functions of other slices
//! (the gate policy, the forge, `workflow_fingerprint`, the pure transitions) and
//! contain no file IO of their own beyond `state_lock` / `state_transaction`:
//! `ingest_manual_review_verdict`, `_ingest_two_stage_manual_verdict`,
//! `_ingest_feedback_only_verdict`, `record_functional_evidence`, `record_pr_fact`,
//! `query_and_store_pr_fact`, `assert_human_acceptance_pr_approved`,
//! `begin_pr_review`. See `docs/STATE_IO.md`.

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::constants::{ABSENT_OBSERVATION, UNREADABLE_OBSERVATION_DOMAIN};
use crate::errors::WorkflowError;
use crate::pyfmt::dumps::{dumps_compact_sorted, dumps_indent2_sorted};
use crate::pyfmt::os::{
    errno_name, mkdir_parents_exist_ok, oserror, oserror_text, path_text, py_join, py_name,
    py_normalize, py_parent, rmtree_ignore_errors, unlink_missing_ok, ELOOP, EMLINK, O_NOFOLLOW,
};
use crate::pyfmt::{decode_utf8_strict, py_repr_str};
use crate::pyfmt::{py_eq, py_repr_value as py_repr_json, py_type_name};
use crate::state_io::{
    flock_blocking, is_oserror, keep_guard_lock, link, loads_raw, make_temp, open_lock_file,
    replace, sha256_hex, state_transaction, write_flush_fsync, LoadFail, PrimitiveHeld, TxOptions,
};
use crate::temp::TempRoot;

fn ownership_unavailable(msg: String) -> WorkflowError {
    WorkflowError::new("CheckpointOwnershipUnavailableError", msg)
}

const NOT_READABLE_SUFFIX: &str =
    "refusing to resolve checkpoint ownership against a record whose bytes cannot be read";

// ---------------------------------------------------------------------------
// Reading (lines 5959-6073).
// ---------------------------------------------------------------------------

/// `_assert_not_symlink(path, what)` (line 5958): the claims directory and the
/// record must be real objects.
/// Shared with slice 3c; do not port again.
pub fn assert_not_symlink(path: &Path, what: &str) -> Result<(), WorkflowError> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(ownership_unavailable(format!(
            "{what} {} is a symbolic link -- refusing to read or publish checkpoint ownership through a link out of the claims directory",
            path_text(path)
        ))),
        Ok(_) => Ok(()),
        Err(e) if e.raw_os_error() == Some(2) => Ok(()),
        Err(e) => Err(ownership_unavailable(format!(
            "cannot stat {} ({})",
            path_text(path),
            oserror_text(&e, Some(path), None)
        ))),
    }
}

/// `open(path, O_RDONLY | O_NOFOLLOW)`.
fn open_nofollow(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)
}

/// `with os.fdopen(fd, "rb") as handle: handle.read()`: the text of the failure,
/// as `str(exc)`. A directory fails at `fdopen` and names the descriptor number.
fn fdopen_read(mut file: File) -> Result<Vec<u8>, String> {
    if file.metadata().map(|m| m.is_dir()).unwrap_or(false) {
        return Err(format!("[Errno 21] Is a directory: {}", file.as_raw_fd()));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| oserror_text(&e, None, None))?;
    Ok(bytes)
}

/// `_read_claim_bytes(path)` (line 5976): the raw bytes, `None` when absent.
/// Every other failure is `CheckpointOwnershipUnavailableError`.
pub fn read_claim_bytes(path: &Path) -> Result<Option<Vec<u8>>, WorkflowError> {
    let path = py_normalize(path);
    assert_not_symlink(&py_parent(&path), "claims directory")?;
    assert_not_symlink(&path, "claim record")?;
    let file = match open_nofollow(&path) {
        Ok(f) => f,
        Err(e) if e.raw_os_error() == Some(2) => return Ok(None),
        Err(e) => {
            if matches!(e.raw_os_error(), Some(ELOOP) | Some(EMLINK)) {
                return Err(ownership_unavailable(format!(
                    "{} is a symbolic link -- refusing to resolve checkpoint ownership through it",
                    path_text(&path)
                )));
            }
            return Err(ownership_unavailable(format!(
                "cannot read {} ({})",
                path_text(&path),
                oserror_text(&e, Some(&path), None)
            )));
        }
    };
    fdopen_read(file).map(Some).map_err(|exc| {
        ownership_unavailable(format!(
            "cannot read {} ({exc}) -- {NOT_READABLE_SUFFIX}",
            path_text(&path)
        ))
    })
}

/// `describe_unreadable_record(path)` (line 6042): what `lstat` alone can say about
/// a record whose bytes cannot be read; `None` when it is absent or readable.
pub fn describe_unreadable_record(path: &Path) -> Option<Value> {
    let path = py_normalize(path);
    let obj = |pairs: Vec<(&str, Value)>| {
        let mut m = Map::new();
        for (k, v) in pairs {
            m.insert(k.to_owned(), v);
        }
        Some(Value::Object(m))
    };
    let st = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.raw_os_error() == Some(2) => return None,
        Err(e) => {
            return obj(vec![
                ("kind", "unstattable".into()),
                ("errno", errno_name(e.raw_os_error().unwrap_or(0)).into()),
            ])
        }
    };
    let ft = st.file_type();
    if ft.is_symlink() {
        // The target is read from the link itself; it is never opened.
        let target = std::fs::read_link(&path)
            .ok()
            .map(|t| Value::String(t.to_string_lossy().into_owned()))
            .unwrap_or(Value::Null);
        return obj(vec![("kind", "symlink".into()), ("link_target", target)]);
    }
    if ft.is_dir() {
        return obj(vec![("kind", "directory".into())]);
    }
    if !ft.is_file() {
        return obj(vec![
            ("kind", "not-a-regular-file".into()),
            ("st_mode", Value::from(st.mode() & 0o170000)),
        ]);
    }
    match open_nofollow(&path) {
        Ok(_) => None,
        Err(e) => obj(vec![
            ("kind", "unreadable-file".into()),
            ("errno", errno_name(e.raw_os_error().unwrap_or(0)).into()),
            ("st_mode", Value::from(st.mode() & 0o7777)),
        ]),
    }
}

/// `observation_id(raw)` (line 6081): the sha256 of the exact bytes, or `"absent"`.
/// Shared with slice 3c; do not port again.
pub fn observation_id(raw: Option<&[u8]>) -> String {
    match raw {
        None => ABSENT_OBSERVATION.to_owned(),
        Some(b) => sha256_hex(b),
    }
}

/// `unreadable_observation_id(descriptor)` (line 6076): sha256 of the domain tag plus
/// the compact, sorted JSON of the descriptor.
/// Shared with slice 3c; do not port again.
pub fn unreadable_observation_id(descriptor: &Value) -> Result<String, WorkflowError> {
    let mut payload = UNREADABLE_OBSERVATION_DOMAIN.to_vec();
    payload.extend_from_slice(dumps_compact_sorted(descriptor)?.as_bytes());
    Ok(sha256_hex(&payload))
}

/// `_guard_observation_id(path)` (line 7026): `observation_id` over a guard file's
/// bytes, extended to the unreadable case.
pub fn guard_observation_id(path: &Path) -> Result<String, WorkflowError> {
    match read_claim_bytes(path) {
        Ok(raw) => Ok(observation_id(raw.as_deref())),
        Err(e) if e.class() == "CheckpointOwnershipUnavailableError" => {
            match describe_unreadable_record(path) {
                None => Err(e),
                Some(d) => unreadable_observation_id(&d),
            }
        }
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// Claim publication (lines 6160, 6199, 6216).
// ---------------------------------------------------------------------------

/// `_stage_claim_payload(path, record, allow_unreadable_target=..., keep_open=...)`
/// (line 6160): the payload is staged at a fresh temp name in the claims directory.
///
/// 1. serialise (sorted, indent 2, newline), then refuse a symlinked claims
///    directory and (unless `allow_unreadable_target`) a symlinked target
/// 2. `parent.mkdir(parents=True, exist_ok=True)`, `mkstemp(prefix=".claim-", suffix=".tmp")`
/// 3. write, flush, `fsync`; a failure here closes the descriptor and leaves the
///    temp file behind (as the Python does)
/// 4. any `OSError` of steps 2-3 becomes `CheckpointOwnershipUnavailableError`
///
/// Returns the temp path, and the open file when `keep_open` (the guard's publisher locks it).
pub fn stage_claim_payload(
    path: &Path,
    record: &Value,
    allow_unreadable_target: bool,
    keep_open: bool,
    temp: &dyn TempRoot,
) -> Result<(PathBuf, Option<File>), WorkflowError> {
    let path = py_normalize(path);
    let payload = format!("{}\n", dumps_indent2_sorted(record)?);
    let parent = py_parent(&path);
    assert_not_symlink(&parent, "claims directory")?;
    if !allow_unreadable_target {
        assert_not_symlink(&path, "claim record")?;
    }
    let staged = (|| -> Result<(PathBuf, File), WorkflowError> {
        mkdir_parents_exist_ok(&parent)?;
        let (tmp, mut file) = make_temp(temp, &parent, ".claim-", ".tmp")?;
        write_flush_fsync(&mut file, payload.as_bytes()).map_err(|e| oserror(&e, None, None))?;
        Ok((tmp, file))
    })();
    match staged {
        Ok((tmp, file)) => Ok((tmp, keep_open.then_some(file))),
        Err(e) if is_oserror(&e) => Err(ownership_unavailable(format!(
            "cannot stage a claim next to {} ({}) -- refusing to start a checkpoint whose claim cannot be made discoverable to this repository's other worktrees",
            path_text(&path),
            e.message()
        ))),
        Err(e) => Err(e),
    }
}

/// `_publish_claim_replacing(path, record, allow_unreadable_target=...)` (line 6199):
/// `os.rename` over the existing name never leaves the path absent, so a failure
/// leaves the previous claim in force.
pub fn publish_claim_replacing(
    path: &Path,
    record: &Value,
    allow_unreadable_target: bool,
    temp: &dyn TempRoot,
) -> Result<(), WorkflowError> {
    let (tmp, _) = stage_claim_payload(path, record, allow_unreadable_target, false, temp)?;
    let path = py_normalize(path);
    if let Err(e) = replace(&tmp, &path) {
        unlink_missing_ok(&tmp)?;
        return Err(ownership_unavailable(format!(
            "cannot publish the replacement claim at {} ({}) -- the previous claim is left in force; nothing was released",
            path_text(&path),
            e.message()
        )));
    }
    Ok(())
}

/// `_publish_claim_exclusive(path, record, lock_lease_id=...)` (line 6216): complete
/// content and create-if-absent in one step.
///
/// 1. stage the payload (keeping the descriptor open when `lock_lease_id` is given)
/// 2. with a lease: `flock(LOCK_EX | LOCK_NB)` on the staged inode
/// 3. `os.link(tmp, path)`: `FileExistsError` when somebody else won, re-raised as is;
///    another `OSError` becomes `CheckpointOwnershipUnavailableError`
/// 4. a published lease keeps the descriptor as its holder lock, otherwise it is
///    closed; the temp name is always unlinked
pub fn publish_claim_exclusive(
    path: &Path,
    record: &Value,
    lock_lease_id: Option<&str>,
    temp: &dyn TempRoot,
) -> Result<(), WorkflowError> {
    let (tmp, file) = stage_claim_payload(path, record, false, lock_lease_id.is_some(), temp)?;
    let path = py_normalize(path);
    let outcome = (|| -> Result<(), WorkflowError> {
        if let Some(f) = &file {
            crate::plan_guard::lock_guard_inode(f, "CheckpointOwnershipUnavailableError", &path)?;
        }
        link(&tmp, &path)
    })();
    let outcome = match outcome {
        Err(e) if e.class() == "FileExistsError" => Err(e),
        Err(e) if is_oserror(&e) => Err(ownership_unavailable(format!(
            "cannot publish {} ({}) -- refusing to start a checkpoint whose claim cannot be made discoverable to this repository's other worktrees",
            path_text(&path),
            e.message()
        ))),
        other => other,
    };
    if let (Some(f), Some(lease)) = (file, lock_lease_id) {
        if outcome.is_ok() {
            keep_guard_lock(lease, f);
        }
    }
    unlink_missing_ok(&tmp)?;
    outcome
}

// ---------------------------------------------------------------------------
// The worktree identity document (lines 5459, 5498, 7198).
// ---------------------------------------------------------------------------

/// `with identity_document_lock(repo_root, lock_path=...): body()` (line 5459):
/// a stable, never-unlinked leaf lock beside the identity document.
///
/// 1. `parent.mkdir(parents=True, exist_ok=True)`
/// 2. `os.open(path, O_RDWR | O_CREAT | O_NOFOLLOW, 0o600)`
/// 3. `flock(LOCK_EX)` (blocking), record primitive `"3"`, run the body
/// 4. forget the primitive, close the descriptor (which releases the lock)
pub fn identity_document_lock<T>(
    repo_root: &Path,
    lock_path: &Path,
    body: impl FnOnce() -> Result<T, WorkflowError>,
) -> Result<T, WorkflowError> {
    let full = py_join(repo_root, lock_path);
    mkdir_parents_exist_ok(&py_parent(&full))?;
    let file = open_lock_file(&full, true)?;
    flock_blocking(&file, false).map_err(|e| oserror(&e, None, None))?;
    let primitive = PrimitiveHeld::new("3", &path_text(&full));
    let result = body();
    drop(primitive);
    drop(file);
    result
}

/// `_publish_worktree_identity(full_path, document)` (line 5498): the single
/// `os.replace` publication. Same shape as the state file's: temp file in the
/// same directory (`.<name>-XXXXXXXX.tmp`), written whole and `fsync`ed, then
/// renamed; any failure unlinks the temp file. The text is sorted, indent 2, ASCII.
pub fn publish_worktree_identity(
    full_path: &Path,
    document: &Value,
    temp: &dyn TempRoot,
) -> Result<(), WorkflowError> {
    let full_path = py_normalize(full_path);
    let parent = py_parent(&full_path);
    mkdir_parents_exist_ok(&parent)?;
    let prefix = format!(".{}-", py_name(&full_path));
    let (tmp, mut file) = make_temp(temp, &parent, &prefix, ".tmp")?;
    let attempt = (|| -> Result<(), WorkflowError> {
        let payload = format!("{}\n", dumps_indent2_sorted(document)?);
        write_flush_fsync(&mut file, payload.as_bytes()).map_err(|e| oserror(&e, None, None))?;
        drop(file);
        replace(&tmp, &full_path)
    })();
    if let Err(e) = attempt {
        unlink_missing_ok(&tmp)?;
        return Err(e);
    }
    Ok(())
}

fn corrupt(msg: String) -> WorkflowError {
    WorkflowError::new("CorruptJsonError", msg)
}

fn get_attr(data: &Value, key: &str) -> Result<Option<Value>, WorkflowError> {
    match data {
        Value::Object(o) => Ok(o.get(key).cloned()),
        other => Err(WorkflowError::builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'get'", py_type_name(other)),
        )),
    }
}

/// `set(entry) != {"path", "sha256"}` for a decoded JSON value.
fn entry_keys_differ(entry: &Value) -> Result<bool, WorkflowError> {
    let want = ["path", "sha256"];
    let strings: Vec<String> = match entry {
        Value::Object(o) => o.keys().cloned().collect(),
        Value::String(_) => return Ok(true), // a set of characters is never {"path", "sha256"}
        Value::Array(a) => {
            for v in a {
                match v {
                    Value::Array(_) => {
                        return Err(WorkflowError::builtin(
                            "TypeError",
                            "cannot use 'list' as a set element (unhashable type: 'list')",
                        ))
                    }
                    Value::Object(_) => {
                        return Err(WorkflowError::builtin(
                            "TypeError",
                            "cannot use 'dict' as a set element (unhashable type: 'dict')",
                        ))
                    }
                    _ => {}
                }
            }
            if a.iter().any(|v| !v.is_string()) {
                return Ok(true);
            }
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        }
        other => {
            return Err(WorkflowError::builtin(
                "TypeError",
                format!("'{}' object is not iterable", py_type_name(other)),
            ))
        }
    };
    let mut distinct = strings;
    distinct.sort();
    distinct.dedup();
    Ok(distinct != want)
}

/// `validate_worktree_identity(data)` (line 19672).
/// Shared with slice 3c; do not port again.
pub fn validate_worktree_identity(data: &Value) -> Result<(), WorkflowError> {
    for key in [
        "repo_root",
        "git_common_dir",
        "worktree_root",
        "generated_at",
    ] {
        let ok = matches!(get_attr(data, key)?, Some(Value::String(s)) if !s.is_empty());
        if !ok {
            return Err(corrupt(format!(
                "WORKTREE_IDENTITY.json missing/invalid {}",
                py_repr_str(key)
            )));
        }
    }
    let expected = get_attr(data, "expected_dirty_paths_by_work_item")?;
    let Some(Value::Object(expected)) = expected else {
        return Err(corrupt(
            "WORKTREE_IDENTITY.json.expected_dirty_paths_by_work_item must be a dict".into(),
        ));
    };
    for (work_item_id, entries) in &expected {
        let Value::Array(entries) = entries else {
            return Err(corrupt(format!(
                "expected_dirty_paths_by_work_item[{}] must be a list",
                py_repr_str(work_item_id)
            )));
        };
        for entry in entries {
            if entry_keys_differ(entry)? {
                return Err(corrupt(format!(
                    "expected_dirty_paths_by_work_item[{}] entry has unexpected keys: {}",
                    py_repr_str(work_item_id),
                    py_repr_json(entry)
                )));
            }
        }
    }
    Ok(())
}

impl LoadFail {
    /// `type(exc).__name__` and `str(exc)` of the failure.
    pub(crate) fn describe(self) -> (String, String) {
        match self {
            LoadFail::Decode(t) => ("JSONDecodeError".into(), t),
            LoadFail::Unicode(t) => ("UnicodeDecodeError".into(), t),
            LoadFail::Other(e) => (e.class().to_owned(), e.message().to_owned()),
        }
    }
}

/// `local_identity_observation(repo_root, path=WORKTREE_IDENTITY_PATH)` (line 7198):
/// what the taking worktree's own identity document is, as a durable observation.
/// `state` is `valid`, `absent` or `undecidable`; the id is the sha256 of the exact bytes.
pub fn local_identity_observation(repo_root: &Path, path: &Path) -> Result<Value, WorkflowError> {
    let full = py_join(repo_root, path);
    let shown = path_text(&full);
    let mut out = Map::new();
    let raw = match read_claim_bytes(&full) {
        Ok(r) => r,
        Err(e) if e.class() == "CheckpointOwnershipUnavailableError" => {
            let descriptor = describe_unreadable_record(&full);
            out.insert("state".into(), "undecidable".into());
            out.insert("path".into(), shown.into());
            let id = match &descriptor {
                Some(d) => unreadable_observation_id(d)?,
                None => ABSENT_OBSERVATION.to_owned(),
            };
            out.insert("identity_observation_id".into(), id.into());
            out.insert("unreadable".into(), descriptor.unwrap_or(Value::Null));
            out.insert(
                "error".into(),
                "the document is not a readable regular file".into(),
            );
            return Ok(Value::Object(out));
        }
        Err(e) => return Err(e),
    };
    let Some(raw) = raw else {
        out.insert("state".into(), "absent".into());
        out.insert("path".into(), shown.into());
        out.insert("identity_observation_id".into(), ABSENT_OBSERVATION.into());
        return Ok(Value::Object(out));
    };
    let oid = observation_id(Some(&raw));
    let checked = match loads_raw(&raw) {
        Ok(data) => validate_worktree_identity(&data)
            .map_err(|e| (e.class().to_owned(), e.message().to_owned())),
        Err(fail) => Err(fail.describe()),
    };
    out.insert("path".into(), shown.into());
    out.insert("identity_observation_id".into(), oid.into());
    match checked {
        Ok(()) => {
            let mut v = Map::new();
            v.insert("state".into(), "valid".into());
            v.extend(out);
            Ok(Value::Object(v))
        }
        Err((class, text)) => {
            let mut v = Map::new();
            v.insert("state".into(), "undecidable".into());
            v.extend(out);
            v.insert("error".into(), format!("{class}: {text}").into());
            Ok(Value::Object(v))
        }
    }
}

// ---------------------------------------------------------------------------
// Identity-gap authorizations (lines 9854, 9872, 9889).
// ---------------------------------------------------------------------------

fn gap_unavailable(msg: String) -> WorkflowError {
    WorkflowError::new("IdentityGapAuthorizationUnavailableError", msg)
}

/// `_stage_identity_gap_authorization_payload(path, record)` (line 9854): stages the
/// record at `.gap-XXXXXXXX.tmp` next to `path`; an `OSError` while staging is
/// `IdentityGapAuthorizationUnavailableError` (the temp file of a failed write stays).
pub fn stage_identity_gap_authorization_payload(
    path: &Path,
    record: &Value,
    temp: &dyn TempRoot,
) -> Result<PathBuf, WorkflowError> {
    let path = py_normalize(path);
    let payload = format!("{}\n", dumps_indent2_sorted(record)?);
    let parent = py_parent(&path);
    assert_not_symlink(&parent, "identity-gap-authorizations directory")?;
    assert_not_symlink(&path, "identity-gap-authorization record")?;
    let staged = (|| -> Result<PathBuf, WorkflowError> {
        mkdir_parents_exist_ok(&parent)?;
        let (tmp, mut file) = make_temp(temp, &parent, ".gap-", ".tmp")?;
        write_flush_fsync(&mut file, payload.as_bytes()).map_err(|e| oserror(&e, None, None))?;
        Ok(tmp)
    })();
    staged.map_err(|e| {
        if is_oserror(&e) {
            gap_unavailable(format!(
                "cannot stage an identity-reference-gap authorization next to {} ({})",
                path_text(&path),
                e.message()
            ))
        } else {
            e
        }
    })
}

/// `_publish_identity_gap_authorization_exclusive(path, record)` (line 9872): stage,
/// then `os.link` into place; the link's `EEXIST` is the non-replayability check
/// (`FileExistsError`, re-raised as is). The temp name is always unlinked.
pub fn publish_identity_gap_authorization_exclusive(
    path: &Path,
    record: &Value,
    temp: &dyn TempRoot,
) -> Result<(), WorkflowError> {
    let tmp = stage_identity_gap_authorization_payload(path, record, temp)?;
    let path = py_normalize(path);
    let outcome = link(&tmp, &path).map_err(|e| {
        if e.class() == "FileExistsError" {
            e
        } else if is_oserror(&e) {
            gap_unavailable(format!(
                "cannot publish {} ({})",
                path_text(&path),
                e.message()
            ))
        } else {
            e
        }
    });
    unlink_missing_ok(&tmp)?;
    outcome
}

/// `_read_identity_gap_authorization(path)` (line 9889): the record, `None` when absent.
pub fn read_identity_gap_authorization(path: &Path) -> Result<Option<Value>, WorkflowError> {
    let path = py_normalize(path);
    assert_not_symlink(&py_parent(&path), "identity-gap-authorizations directory")?;
    assert_not_symlink(&path, "identity-gap-authorization record")?;
    let file = match open_nofollow(&path) {
        Ok(f) => f,
        Err(e) if e.raw_os_error() == Some(2) => return Ok(None),
        Err(e) => {
            return Err(gap_unavailable(format!(
                "cannot read {} ({})",
                path_text(&path),
                oserror_text(&e, Some(&path), None)
            )))
        }
    };
    let raw = fdopen_read(file)
        .map_err(|exc| gap_unavailable(format!("cannot read {} ({exc})", path_text(&path))))?;
    let data = match loads_raw(&raw) {
        Ok(d) => d,
        Err(LoadFail::Decode(exc)) => {
            return Err(gap_unavailable(format!(
                "{} is not valid JSON ({exc})",
                path_text(&path)
            )))
        }
        Err(LoadFail::Unicode(exc)) => {
            return Err(WorkflowError::builtin("UnicodeDecodeError", exc))
        }
        Err(LoadFail::Other(e)) => return Err(e),
    };
    let ok = data.is_object()
        && data
            .get("schema_version")
            .is_some_and(|v| py_eq(v, &Value::from(1)));
    if !ok {
        return Err(gap_unavailable(format!(
            "{} has an unsupported shape/schema_version (expected 1)",
            path_text(&path)
        )));
    }
    Ok(Some(data))
}

// ---------------------------------------------------------------------------
// Scratch worktree, review feedback, gate evidence (lines 12908, 18453, 18470, 21576).
// ---------------------------------------------------------------------------

/// `_remove_pinned_worktree(repo_root, scratch_dir)` (line 12908): a plain
/// `shutil.rmtree(scratch_dir, ignore_errors=True)`; `repo_root` is unused, as in Python.
pub fn remove_pinned_worktree(_repo_root: &Path, scratch_dir: &Path) {
    rmtree_ignore_errors(scratch_dir);
}

/// `_write_review_feedback_atomically(path, text)` (line 18453): `text` to `path`
/// through a same-directory temp file and `os.replace`.
///
/// 1. `path.parent.mkdir(parents=True, exist_ok=True)`
/// 2. `mkstemp(prefix=".<name>-", suffix=".tmp")`
/// 3. write the text (UTF-8), flush, `fsync`, close
/// 4. `os.replace(tmp, path)`; any failure unlinks the temp file
pub fn write_review_feedback_atomically(
    path: &Path,
    text: &str,
    temp: &dyn TempRoot,
) -> Result<(), WorkflowError> {
    let path = py_normalize(path);
    let parent = py_parent(&path);
    mkdir_parents_exist_ok(&parent)?;
    let prefix = format!(".{}-", py_name(&path));
    let (tmp, mut file) = make_temp(temp, &parent, &prefix, ".tmp")?;
    let attempt = (|| -> Result<(), WorkflowError> {
        write_flush_fsync(&mut file, text.as_bytes()).map_err(|e| oserror(&e, None, None))?;
        drop(file);
        replace(&tmp, &path)
    })();
    if let Err(e) = attempt {
        unlink_missing_ok(&tmp)?;
        return Err(e);
    }
    Ok(())
}

/// `_store_manual_verdict(repo_root, work_item_id, verdict_text, state=state)`
/// (line 18470). The two calls into `workflow_fingerprint` (the feedback directory
/// and the ownership assertion) enter as parameters: `feedback_dir` is
/// `fingerprint.resolve_feedback_dir(repo_root, work_item_id)`, and `assert_not_owned`
/// is `fingerprint.assert_feedback_not_owned_by_other_work_item(existing, ...)`.
///
/// Reads `<feedback_dir>/REVIEW_FEEDBACK.md` (`read_text`: universal newlines, strict
/// UTF-8); identical text is the no-op (`false`); otherwise the assertion runs and
/// the file is written atomically (`true`).
pub fn store_manual_verdict(
    repo_root: &Path,
    feedback_dir: &Path,
    verdict_text: &str,
    assert_not_owned: impl FnOnce(Option<&str>) -> Result<(), WorkflowError>,
    temp: &dyn TempRoot,
) -> Result<bool, WorkflowError> {
    let path = py_join(
        &py_join(repo_root, feedback_dir),
        Path::new("REVIEW_FEEDBACK.md"),
    );
    let existing = existing_feedback(crate::pyfmt::os::read_bytes(&path), &path)?;
    if existing.as_deref() == Some(verdict_text) {
        return Ok(false);
    }
    assert_not_owned(existing.as_deref())?;
    write_review_feedback_atomically(&path, verdict_text, temp)?;
    Ok(true)
}

/// `read_review_feedback`'s `path.read_text()` under `except FileNotFoundError: return None`:
/// strict UTF-8 and universal newlines; any `FileNotFoundError` (`ENOENT`, from `open()` or from
/// `read()`) is `None`; every other `OSError` and the `UnicodeDecodeError` are raised.
fn existing_feedback(
    read: Result<Vec<u8>, crate::pyfmt::os::ReadFail>,
    path: &Path,
) -> Result<Option<String>, WorkflowError> {
    match read {
        Ok(bytes) => {
            let text = decode_utf8_strict(&bytes)
                .map_err(|e| WorkflowError::builtin("UnicodeDecodeError", e.to_string()))?;
            Ok(Some(text.replace("\r\n", "\n").replace('\r', "\n")))
        }
        Err(f) if f.err.raw_os_error() == Some(2) => Ok(None),
        Err(f) => Err(f.exception(path)),
    }
}

/// `_record_gate_evidence(repo_root, writer)` (line 21746): runs the pure gate-policy
/// `writer(state) -> (new_state, result)` inside `state_transaction`, so the re-read,
/// the apply and the publish happen under one lock, and returns `result`.
pub fn record_gate_evidence(
    repo_root: &Path,
    writer: impl FnOnce(&mut Value) -> Result<(Value, Map<String, Value>), WorkflowError>,
    temp: &dyn TempRoot,
) -> Result<Map<String, Value>, WorkflowError> {
    let mut captured = Map::new();
    state_transaction(
        repo_root,
        |state| {
            let (new_state, result) = writer(state)?;
            captured.extend(result);
            Ok(new_state)
        },
        TxOptions::default(),
        temp,
    )?;
    Ok(captured)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::{FixedRootTemp, SystemTempRoot};
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(tag: &str) -> PathBuf {
        SystemTempRoot
            .make_dir(&format!("wc-claims-{tag}-"))
            .unwrap()
    }

    #[test]
    fn observation_ids_are_domain_separated() {
        assert_eq!(observation_id(None), "absent");
        assert_eq!(
            observation_id(Some(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let d = json!({"kind": "directory"});
        assert_ne!(
            unreadable_observation_id(&d).unwrap(),
            observation_id(Some(br#"{"kind":"directory"}"#))
        );
    }

    #[test]
    fn read_claim_bytes_outcomes() {
        let root = scratch("read");
        let dir = root.join("claims");
        std::fs::create_dir(&dir).unwrap();
        let f = dir.join("x.json");
        assert_eq!(read_claim_bytes(&f).unwrap(), None);
        std::fs::write(&f, b"hello").unwrap();
        assert_eq!(read_claim_bytes(&f).unwrap().unwrap(), b"hello");
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let e = read_claim_bytes(&sub).unwrap_err();
        assert_eq!(e.class(), "CheckpointOwnershipUnavailableError");
        assert!(
            e.message().contains("[Errno 21] Is a directory: "),
            "{}",
            e.message()
        );
        assert!(e.message().ends_with(
            "refusing to resolve checkpoint ownership against a record whose bytes cannot be read"
        ));
        std::os::unix::fs::symlink(&f, dir.join("link")).unwrap();
        let e = read_claim_bytes(&dir.join("link")).unwrap_err();
        assert!(e.message().contains("claim record") && e.message().contains("is a symbolic link"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn describe_unreadable_kinds() {
        let root = scratch("describe");
        let f = root.join("f");
        assert_eq!(describe_unreadable_record(&f), None);
        std::fs::write(&f, "x").unwrap();
        assert_eq!(describe_unreadable_record(&f), None);
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(
            describe_unreadable_record(&f),
            Some(json!({"kind": "unreadable-file", "errno": "EACCES", "st_mode": 0}))
        );
        std::os::unix::fs::symlink("elsewhere", root.join("l")).unwrap();
        assert_eq!(
            describe_unreadable_record(&root.join("l")),
            Some(json!({"kind": "symlink", "link_target": "elsewhere"}))
        );
        assert_eq!(
            describe_unreadable_record(&root),
            Some(json!({"kind": "directory"}))
        );
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn exclusive_publication_refuses_a_second_writer_and_cleans_up() {
        let root = scratch("excl");
        let temp = FixedRootTemp::new(&root);
        let path = root.join("claims/c.json");
        publish_claim_exclusive(&path, &json!({"b": 1, "a": "é"}), None, &temp).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"a\": \"\\u00e9\",\n  \"b\": 1\n}\n"
        );
        let e = publish_claim_exclusive(&path, &json!({}), None, &temp).unwrap_err();
        assert_eq!(e.class(), "FileExistsError");
        let names: Vec<_> = std::fs::read_dir(root.join("claims"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["c.json".to_string()], "no temp file remains");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn replacing_publication_swaps_atomically() {
        let root = scratch("repl");
        let temp = FixedRootTemp::new(&root);
        let path = root.join("claims/c.json");
        publish_claim_exclusive(&path, &json!({"v": 1}), None, &temp).unwrap();
        publish_claim_replacing(&path, &json!({"v": 2}), false, &temp).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"v\": 2\n}\n"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn identity_observation_states() {
        let root = scratch("ident");
        let p = Path::new(".ai-review/runtime/WORKTREE_IDENTITY.json");
        let v = local_identity_observation(&root, p).unwrap();
        assert_eq!(v["state"], "absent");
        std::fs::create_dir_all(root.join(".ai-review/runtime")).unwrap();
        std::fs::write(root.join(p), "[]").unwrap();
        let v = local_identity_observation(&root, p).unwrap();
        assert_eq!(v["state"], "undecidable");
        assert_eq!(
            v["error"],
            "AttributeError: 'list' object has no attribute 'get'"
        );
        let doc = json!({"repo_root": "r", "git_common_dir": "g", "worktree_root": "w", "generated_at": "t", "expected_dirty_paths_by_work_item": {}});
        std::fs::write(root.join(p), serde_json::to_string(&doc).unwrap()).unwrap();
        let v = local_identity_observation(&root, p).unwrap();
        assert_eq!(v["state"], "valid");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn gap_authorization_roundtrip() {
        let root = scratch("gap");
        let temp = FixedRootTemp::new(&root);
        let path = root.join("gaps/g.json");
        assert_eq!(read_identity_gap_authorization(&path).unwrap(), None);
        publish_identity_gap_authorization_exclusive(&path, &json!({"schema_version": 1}), &temp)
            .unwrap();
        assert_eq!(
            read_identity_gap_authorization(&path).unwrap().unwrap()["schema_version"],
            1
        );
        let e = publish_identity_gap_authorization_exclusive(
            &path,
            &json!({"schema_version": 1}),
            &temp,
        )
        .unwrap_err();
        assert_eq!(e.class(), "FileExistsError");
        std::fs::write(&path, "{").unwrap();
        let e = read_identity_gap_authorization(&path).unwrap_err();
        assert_eq!(e.class(), "IdentityGapAuthorizationUnavailableError");
        assert!(e.message().contains("is not valid JSON (Expecting property name enclosed in double quotes: line 1 column 2 (char 1))"), "{}", e.message());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn feedback_writer_and_store() {
        let root = scratch("fb");
        let temp = FixedRootTemp::new(&root);
        let dir = Path::new("docs/fb");
        let wrote = store_manual_verdict(
            &root,
            dir,
            "v1\r\n",
            |e| {
                assert_eq!(e, None);
                Ok(())
            },
            &temp,
        )
        .unwrap();
        assert!(wrote);
        // The file holds "v1\r\n" exactly; reading it back translates to "v1\n", so "v1\n" is the no-op text.
        assert_eq!(
            std::fs::read(root.join("docs/fb/REVIEW_FEEDBACK.md")).unwrap(),
            b"v1\r\n"
        );
        assert!(!store_manual_verdict(&root, dir, "v1\n", |_| panic!("not asked"), &temp).unwrap());
        let e = store_manual_verdict(
            &root,
            dir,
            "v2",
            |_| Err(WorkflowError::new("CorruptJsonError", "owned")),
            &temp,
        )
        .unwrap_err();
        assert_eq!(e.class(), "CorruptJsonError");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn existing_feedback_is_none_for_a_file_not_found_at_open_or_at_read() {
        use crate::pyfmt::os::ReadFail;
        let path = Path::new("fb/REVIEW_FEEDBACK.md");
        let fail = |errno: i32, at_open: bool| -> Result<Vec<u8>, ReadFail> {
            Err(ReadFail {
                err: std::io::Error::from_raw_os_error(errno),
                at_open,
            })
        };
        // `open()` and `read()` both raise `FileNotFoundError` for `ENOENT`
        assert_eq!(existing_feedback(fail(2, true), path).unwrap(), None);
        assert_eq!(existing_feedback(fail(2, false), path).unwrap(), None);
        // any other `OSError` is raised, named by the path only when `open()` failed
        let e = existing_feedback(fail(5, false), path).unwrap_err();
        assert_eq!(e.class(), "OSError");
        assert_eq!(e.message(), "[Errno 5] Input/output error");
        let e = existing_feedback(fail(13, true), path).unwrap_err();
        assert_eq!(e.class(), "PermissionError");
        assert!(
            e.message().contains("REVIEW_FEEDBACK.md"),
            "{}",
            e.message()
        );
        let e = existing_feedback(fail(21, true), path).unwrap_err();
        assert_eq!(e.class(), "IsADirectoryError");
        // `open()`'s ENOTDIR, ENAMETOOLONG and ELOOP, and EISDIR from `read()`, are raised
        for (errno, at_open, class) in [
            (20, true, "NotADirectoryError"),
            (36, true, "OSError"),
            (40, true, "OSError"),
            (21, false, "IsADirectoryError"),
        ] {
            let e = existing_feedback(fail(errno, at_open), path).unwrap_err();
            assert_eq!(e.class(), class, "errno {errno}");
            assert!(
                e.message().starts_with(&format!("[Errno {errno}] ")),
                "{}",
                e.message()
            );
        }
        // the text: strict UTF-8, universal newlines
        assert_eq!(
            existing_feedback(Ok(b"a\r\nb\rc\n".to_vec()), path).unwrap(),
            Some("a\nb\nc\n".to_owned())
        );
        let e = existing_feedback(Ok(b"\xff".to_vec()), path).unwrap_err();
        assert_eq!(e.class(), "UnicodeDecodeError");
    }

    #[test]
    fn remove_pinned_worktree_never_raises() {
        let root = scratch("rm");
        std::fs::create_dir_all(root.join("s/a")).unwrap();
        std::fs::write(root.join("s/a/f"), "x").unwrap();
        remove_pinned_worktree(&root, &root.join("s"));
        assert!(!root.join("s").exists());
        remove_pinned_worktree(&root, &root.join("s"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn gate_evidence_writer_returns_the_captured_result() {
        let root = scratch("gate");
        let temp = FixedRootTemp::new(&root);
        let r = record_gate_evidence(
            &root,
            |s| {
                let mut res = Map::new();
                res.insert("stored".into(), json!(true));
                s["seen"] = json!(1);
                Ok((json!({"x": 1}), res))
            },
            &temp,
        )
        .unwrap();
        assert_eq!(r["stored"], true);
        assert_eq!(
            std::fs::read_to_string(root.join("docs/ai-workflow/WORKFLOW_STATE.json")).unwrap(),
            "{\n  \"x\": 1\n}\n"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
