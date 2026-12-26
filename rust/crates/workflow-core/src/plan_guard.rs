//! The plan-approval mutation guard, its serialisation lock, the owner-progress
//! record and the journal replacement (port slice 3d; `workflow_state.py`
//! lines 3592-4385). Behaviour and step order are documented per function
//! against the Python line in `docs/STATE_IO.md`.
//!
//! The readers the guard needs (`read_plan_approval_guard`,
//! `read_plan_approval_journal`, `read_plan_approval_owner_progress`,
//! `assert_plan_approval_journal_owner`, `plan_approval_step_class`) are
//! classified `pure` in the baseline and belong to slice 3c; they are private
//! ports here, with the Python text, so this slice stands alone.

use std::fs::File;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::constants::{
    _PLAN_APPROVAL_JOURNAL_REQUIRED_STR_FIELDS, DESTRUCTIVE, ORDINARY,
    PLAN_APPROVAL_DESTRUCTIVE_STEPS, PLAN_APPROVAL_GUARD_LOCK_PATH, PLAN_APPROVAL_GUARD_PATH,
    PLAN_APPROVAL_JOURNAL_PATH, PLAN_APPROVAL_JOURNAL_SCHEMA_VERSION, PLAN_APPROVAL_ORDINARY_STEPS,
};
use crate::errors::WorkflowError;
use crate::ids::IdSource;
use crate::pyfmt::dumps::dumps_indent2_sorted;
use crate::pyfmt::os::{
    mkdir_parents_exist_ok, oserror, oserror_text, path_text, py_join, py_normalize, py_parent,
    read_bytes, unlink_missing_ok, O_NOFOLLOW,
};
use crate::pyfmt::py_repr_list;
use crate::pyfmt::{py_eq, py_repr_value as py_repr_json};
use crate::state_io::{
    drop_guard_lock, flock_blocking, flock_nonblocking, fsync_dir, get, get_is, guard_lock_is_ours,
    is_py_int, keep_guard_lock, link, loads_raw, make_temp, note_primitive_acquired,
    note_primitive_released, open_lock_file, replace, repr_get, write_flush_fsync, PrimitiveHeld,
};
use crate::temp::TempRoot;

fn unavailable(msg: String) -> WorkflowError {
    WorkflowError::new("PlanApprovalGuardUnavailableError", msg)
}

fn lit(v: &str) -> Value {
    Value::String(v.to_owned())
}

/// `PLAN_APPROVAL_OWNER_TOKEN_BYTES` (Workflow 2.29.20): the bytes of randomness in a
/// plan-approval `owner_token`, minted as `secrets.token_hex` of this many bytes, so a token is
/// exactly twice as many lowercase hexadecimal characters (the generated
/// [`crate::constants::PLAN_APPROVAL_OWNER_TOKEN_BYTES`]).
pub const PLAN_APPROVAL_OWNER_TOKEN_BYTES: usize =
    crate::constants::PLAN_APPROVAL_OWNER_TOKEN_BYTES as usize;

/// `plan_approval_owner_token_ok(token)` (Workflow 2.29.20): a `str` of exactly 32 lowercase
/// hexadecimal characters (`re.fullmatch(r"[0-9a-f]{32}", token)`), nothing else.
pub fn plan_approval_owner_token_ok(token: &Value) -> bool {
    matches!(token, Value::String(t)
        if t.len() == 2 * PLAN_APPROVAL_OWNER_TOKEN_BYTES
            && t.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// `_require_plan_approval_owner_token(token, source)` (Workflow 2.29.20): refuses a token without
/// the minted shape with `PlanApprovalJournalUnavailableError` naming `source`, before the token
/// is used in any file name.
pub fn require_plan_approval_owner_token(token: &Value, source: &str) -> Result<(), WorkflowError> {
    if plan_approval_owner_token_ok(token) {
        return Ok(());
    }
    Err(WorkflowError::new(
        "PlanApprovalJournalUnavailableError",
        format!(
            "{source} carries an owner_token {} that is not {} lowercase hexadecimal characters, \
             the only shape the Workflow mints -- refusing to use it",
            py_repr_json(token),
            2 * PLAN_APPROVAL_OWNER_TOKEN_BYTES
        ),
    ))
}

// ---------------------------------------------------------------------------
// The readers (slice 3c, private here).
// ---------------------------------------------------------------------------

/// `plan_approval_step_class(step)` (line 3657).
/// Shared with slice 3c; do not port again.
pub fn plan_approval_step_class(step: &str) -> Result<&'static str, WorkflowError> {
    if PLAN_APPROVAL_DESTRUCTIVE_STEPS.contains(&step) {
        return Ok(DESTRUCTIVE);
    }
    if PLAN_APPROVAL_ORDINARY_STEPS.contains(&step) {
        return Ok(ORDINARY);
    }
    Err(unavailable(format!(
        "unclassified plan-approval mutation step {}",
        crate::pyfmt::py_repr_str(step)
    )))
}

fn read_file_json(
    full: &Path,
    read_msg: impl Fn(&str) -> String,
    parse_msg: impl Fn(&str) -> String,
    err_class: &str,
) -> Result<Option<Value>, WorkflowError> {
    let raw = match read_bytes(full) {
        Ok(r) => r,
        Err(f) if f.at_open && f.err.raw_os_error() == Some(2) => return Ok(None),
        Err(f) => {
            // `read_bytes()` refuses a NUL with `ValueError` before any system call, so
            // the reader's `except OSError` never wraps it (CPython 3.14).
            crate::pyfmt::conv::refuse_nul_path(full, None)?;
            return Err(WorkflowError::new(err_class, read_msg(&f.text(full))));
        }
    };
    match loads_raw(&raw) {
        Ok(v) => Ok(Some(v)),
        Err(fail) => {
            let text = fail.caught_text()?;
            Err(WorkflowError::new(err_class, parse_msg(&text)))
        }
    }
}

/// `plan_approval_guard_path(repo_root, path)` (line 3665): `repo_root / path`.
pub fn plan_approval_guard_path(repo_root: &Path, path: &Path) -> PathBuf {
    py_join(repo_root, path)
}

/// `read_plan_approval_guard(repo_root, path)` (line 3669): the guard body, `None`
/// when not held; an undecidable guard fails closed.
/// Shared with slice 3c; do not port again.
pub fn read_plan_approval_guard(
    repo_root: &Path,
    path: &Path,
) -> Result<Option<Value>, WorkflowError> {
    let full = plan_approval_guard_path(repo_root, path);
    let shown = path_text(&full);
    let data = read_file_json(
        &full,
        |exc| format!("cannot read {shown} ({exc})"),
        |exc| {
            format!(
                "{shown} exists but could not be read as JSON ({exc}) -- refusing to mutate behind an undecidable mutation guard"
            )
        },
        "PlanApprovalGuardUnavailableError",
    )?;
    let Some(data) = data else { return Ok(None) };
    if !data.is_object() || !matches!(get(&data, "lease_id"), Some(Value::String(_))) {
        return Err(unavailable(format!(
            "{shown} is not a well-formed mutation guard"
        )));
    }
    Ok(Some(data))
}

/// `read_plan_approval_journal(repo_root, path)` (line 3380).
/// Shared with slice 3c; do not port again.
pub fn read_plan_approval_journal(
    repo_root: &Path,
    path: &Path,
) -> Result<Option<Value>, WorkflowError> {
    let full = py_join(repo_root, path);
    let shown = path_text(&full);
    let class = "PlanApprovalJournalUnavailableError";
    let journal = read_file_json(
        &full,
        |exc| format!("cannot read {shown} ({exc})"),
        |exc| format!("{shown} could not be parsed as JSON ({exc})"),
        class,
    )?;
    let Some(journal) = journal else {
        return Ok(None);
    };
    let schema_ok = journal.is_object()
        && get(&journal, "schema_version")
            .is_some_and(|v| py_eq(v, &Value::from(PLAN_APPROVAL_JOURNAL_SCHEMA_VERSION)));
    if !schema_ok {
        return Err(WorkflowError::new(
            class,
            format!(
                "{shown} has an unsupported shape/schema_version (expected {PLAN_APPROVAL_JOURNAL_SCHEMA_VERSION})"
            ),
        ));
    }
    let mut missing: Vec<String> = _PLAN_APPROVAL_JOURNAL_REQUIRED_STR_FIELDS
        .iter()
        .filter(|f| !matches!(get(&journal, f), Some(Value::String(_))))
        .map(|f| (*f).to_owned())
        .collect();
    if !matches!(get(&journal, "applicable_paths"), Some(Value::Array(_))) {
        missing.push("applicable_paths".into());
    }
    let removal_ok = match get(&journal, "removal_paths") {
        None => true,
        Some(Value::Array(a)) => a.iter().all(Value::is_string),
        Some(_) => false,
    };
    if !removal_ok {
        missing.push("removal_paths".into());
    }
    if !matches!(get(&journal, "fifth_member_applies"), Some(Value::Bool(_))) {
        missing.push("fifth_member_applies".into());
    }
    if !is_py_int(get(&journal, "takeover_count")) {
        missing.push("takeover_count".into());
    }
    let tokens_ok = matches!(get(&journal, "previous_owner_tokens"),
        Some(Value::Array(a)) if a.iter().all(Value::is_string));
    if !tokens_ok {
        missing.push("previous_owner_tokens".into());
    }
    if !missing.is_empty() {
        return Err(WorkflowError::new(
            class,
            format!(
                "{shown} is missing/malformed fields {}",
                py_repr_list(&missing)
            ),
        ));
    }
    // Workflow 2.29.20: the token names files, so only the minted shape is accepted.
    require_plan_approval_owner_token(
        get(&journal, "owner_token").unwrap_or(&Value::Null),
        &shown,
    )?;
    Ok(Some(journal))
}

/// `assert_plan_approval_journal_owner(repo_root, owner_token, path)` (line 3439).
/// Shared with slice 3c; do not port again.
pub fn assert_plan_approval_journal_owner(
    repo_root: &Path,
    owner_token: &str,
    path: &Path,
) -> Result<Value, WorkflowError> {
    let Some(journal) = read_plan_approval_journal(repo_root, path)? else {
        return Err(WorkflowError::new(
            "NoPlanApprovalTransactionError",
            "no plan-approval transaction is open -- nothing to assert ownership of",
        ));
    };
    if !get_is(&journal, "owner_token", owner_token) {
        return Err(WorkflowError::new(
            "PlanApprovalOwnershipError",
            format!(
                "this session's owner_token {} does not match the journal's current owner_token {}",
                crate::pyfmt::py_repr_str(owner_token),
                repr_get(&journal, "owner_token")
            ),
        ));
    }
    Ok(journal)
}

/// The `source` the owner progress record's token check names.
const PROGRESS_TOKEN_SOURCE: &str = "the owner progress record's caller";

/// `plan_approval_owner_progress_path(repo_root, owner_token)` (line 3947): a token without the
/// minted shape is refused (`PlanApprovalJournalUnavailableError`, Workflow 2.29.20) before any
/// path is built from it.
pub fn plan_approval_owner_progress_path(
    repo_root: &Path,
    owner_token: &str,
) -> Result<PathBuf, WorkflowError> {
    require_plan_approval_owner_token(&lit(owner_token), PROGRESS_TOKEN_SOURCE)?;
    Ok(py_join(
        repo_root,
        Path::new(&format!(
            ".ai-review/runtime/PLAN_APPROVAL_OWNER.{owner_token}.json"
        )),
    ))
}

/// `read_plan_approval_owner_progress(repo_root, owner_token)` (line 3955).
/// Shared with slice 3c; do not port again.
pub fn read_plan_approval_owner_progress(
    repo_root: &Path,
    owner_token: &str,
) -> Result<Option<Value>, WorkflowError> {
    read_plan_approval_owner_progress_value(repo_root, &lit(owner_token))
}

/// [`read_plan_approval_owner_progress`] for an `owner_token` that is a decoded value (a
/// takeover's observed token, read from the evidence): the path embeds `str(owner_token)` and the
/// record's own token is compared with Python's `!=`.
pub fn read_plan_approval_owner_progress_value(
    repo_root: &Path,
    owner_token: &Value,
) -> Result<Option<Value>, WorkflowError> {
    // The path function checks the token itself: a non-`str` value is refused with its own repr.
    require_plan_approval_owner_token(owner_token, PROGRESS_TOKEN_SOURCE)?;
    let full =
        plan_approval_owner_progress_path(repo_root, &crate::pyfmt::py_str_value(owner_token))?;
    let shown = path_text(&full);
    let data = read_file_json(
        &full,
        |exc| format!("cannot read {shown} ({exc})"),
        |exc| format!("{shown} could not be parsed as JSON ({exc})"),
        "PlanApprovalGuardUnavailableError",
    )?;
    let Some(data) = data else { return Ok(None) };
    let ok = data.is_object()
        && py_eq(
            get(&data, "owner_token").unwrap_or(&Value::Null),
            owner_token,
        )
        && matches!(get(&data, "step"), Some(Value::String(_)))
        && is_py_int(get(&data, "step_seq"))
        && matches!(get(&data, "updated_at"), Some(Value::String(_)));
    if !ok {
        return Err(unavailable(format!(
            "{shown} is not a well-formed owner progress record"
        )));
    }
    Ok(Some(data))
}

/// `plan_approval_guard_release_authorization_literal(guard)` (line 4088): `guard.get(...)` of
/// each field, formatted with `str()`; a `guard` that is not a dict is the `AttributeError` of
/// the first `.get`.
/// Shared with slices 3c and 5h; do not port again.
pub fn plan_approval_guard_release_authorization_literal(
    guard: &Value,
) -> Result<String, WorkflowError> {
    crate::pyfmt::ops::py_get(guard, "lease_id")?;
    Ok(format!(
        "release plan-approval guard {} step {} class {}",
        str_of(guard, "lease_id"),
        str_of(guard, "step"),
        str_of(guard, "step_class")
    ))
}

/// `f"{value}"` of `guard.get(key)`: `None` for a missing key, the string itself for a string.
fn str_of(v: &Value, key: &str) -> String {
    match get(v, key) {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => py_repr_json(other),
    }
}

/// `_live_holder_message(subject, held, guard_file)` (line 1890).
/// Shared with slice 3c; do not port again.
pub fn live_holder_message(subject: &str, held: &Value, guard_file: &Path) -> String {
    format!(
        "{subject} (lease {}, step {}, class {}) belongs to this session's own owner token, and the process holding the guard's lock is still running -- a second window of the same owner must not open beside it. Wait for that window to finish and retry; if it is certain that process is not doing this work, find it with `fuser {}` and stop it. A crashed holder holds nothing: its leftover guard is reclaimed by the next entry, with no further step",
        repr_get(held, "lease_id"),
        repr_get(held, "step"),
        repr_get(held, "step_class"),
        path_text(guard_file)
    )
}

// ---------------------------------------------------------------------------
// The holder lock (lines 1851, 1861).
// ---------------------------------------------------------------------------

/// `_lock_guard_inode(fd, unavailable, guard)` (line 1851): takes `flock(LOCK_EX |
/// LOCK_NB)` on a freshly staged, still private inode; refuses with the named
/// class (`unavailable`) when it cannot.
pub fn lock_guard_inode(
    file: &File,
    unavailable_class: &str,
    guard: &Path,
) -> Result<(), WorkflowError> {
    flock_nonblocking(file, false).map_err(|e| {
        WorkflowError::new(
            unavailable_class,
            format!(
                "cannot take the holder lock on the staged guard for {} ({}) -- publishing nothing",
                path_text(guard),
                oserror_text(&e, None, None)
            ),
        )
    })
}

/// `_guard_held_by_another_process(guard_file, lease_id, unavailable)` (line 1861):
/// does another process hold the lock of the guard published at `guard_file`? A
/// lease this process holds is its own (`False`); an absent guard is `False`;
/// every other error raises `unavailable` (default
/// `CheckpointOwnershipUnavailableError`).
///
/// 1. `lease_id` in this process's holder locks: `False`
/// 2. `os.open(guard_file, O_RDONLY | O_NOFOLLOW | O_CLOEXEC)`
/// 3. `flock(LOCK_SH | LOCK_NB)`: contention is `True`
/// 4. close the descriptor (which drops the shared lock)
pub fn guard_held_by_another_process(
    guard_file: &Path,
    lease_id: &str,
    unavailable_class: Option<&str>,
) -> Result<bool, WorkflowError> {
    use std::os::unix::fs::OpenOptionsExt;
    let class = unavailable_class.unwrap_or("CheckpointOwnershipUnavailableError");
    if guard_lock_is_ours(lease_id) {
        return Ok(false);
    }
    let guard_file = py_normalize(guard_file);
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(&guard_file)
    {
        Ok(f) => f,
        Err(e) if e.raw_os_error() == Some(2) => return Ok(false),
        Err(e) => {
            return Err(WorkflowError::new(
                class,
                format!(
                    "cannot probe the holder lock of {} ({})",
                    path_text(&guard_file),
                    oserror_text(&e, Some(&guard_file), None)
                ),
            ))
        }
    };
    match flock_nonblocking(&file, true) {
        Ok(()) => Ok(false),
        Err(e) if e.raw_os_error() == Some(crate::pyfmt::os::EAGAIN) => Ok(true),
        Err(e) => Err(WorkflowError::new(
            class,
            format!(
                "cannot probe the holder lock of {} ({})",
                path_text(&guard_file),
                oserror_text(&e, None, None)
            ),
        )),
    }
}

// ---------------------------------------------------------------------------
// Publication (line 3692).
// ---------------------------------------------------------------------------

/// `_publish_plan_approval_guard(repo_root, body, path)` (line 3692). Publishes the
/// guard body by `os.link` of a fully written, already locked inode, so the guard
/// either exists complete and held, or not at all.
///
/// 1. `parent.mkdir(parents=True, exist_ok=True)`
/// 2. `mkstemp(prefix=".plan-approval-guard-", suffix=".tmp")`
/// 3. write the sorted, indent-2 JSON plus a newline, flush, `fsync`
/// 4. `flock(LOCK_EX | LOCK_NB)` on the staged inode
/// 5. `os.link(tmp, guard)` (`FileExistsError` when a guard exists)
/// 6. published: keep the descriptor as this lease's holder lock; else close it;
///    always unlink the temp file
/// 7. record primitive `"1"` (only after a successful publish)
pub fn publish_plan_approval_guard(
    repo_root: &Path,
    body: &Value,
    path: &Path,
    temp: &dyn TempRoot,
) -> Result<(), WorkflowError> {
    let full = plan_approval_guard_path(repo_root, path);
    let parent = py_parent(&full);
    mkdir_parents_exist_ok(&parent)?;
    let payload = format!("{}\n", dumps_indent2_sorted(body)?);
    let (tmp, mut file) = make_temp(temp, &parent, ".plan-approval-guard-", ".tmp")?;
    let outcome = (|| -> Result<(), WorkflowError> {
        write_flush_fsync(&mut file, payload.as_bytes()).map_err(|e| oserror(&e, None, None))?;
        lock_guard_inode(&file, "PlanApprovalGuardUnavailableError", &full)?;
        link(&tmp, &full)
    })();
    let published = outcome.is_ok();
    let lease_id = match get(body, "lease_id") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    if published {
        keep_guard_lock(&lease_id, file);
    } else {
        drop(file);
    }
    unlink_missing_ok(&tmp)?;
    outcome?;
    note_primitive_acquired("1", &lease_id);
    Ok(())
}

/// `with _plan_approval_guard_lock(repo_root, path): body()` (line 3718): the stable
/// object every guard mutation serialises on. Created once, never unlinked.
///
/// 1. `parent.mkdir(parents=True, exist_ok=True)`
/// 2. `os.open(path, O_RDWR | O_CREAT, 0o600)` (no `O_NOFOLLOW`)
/// 3. `flock(LOCK_EX)` (blocking), record primitive `"7"`, run the body
/// 4. forget the primitive, close the descriptor (which releases the lock)
pub fn plan_approval_guard_lock<T>(
    repo_root: &Path,
    path: &Path,
    body: impl FnOnce() -> Result<T, WorkflowError>,
) -> Result<T, WorkflowError> {
    let full = py_join(repo_root, path);
    mkdir_parents_exist_ok(&py_parent(&full))?;
    let file = open_lock_file(&full, false)?;
    flock_blocking(&file, false).map_err(|e| oserror(&e, None, None))?;
    let _primitive = PrimitiveHeld::new("7", &path_text(&full));
    let result = body();
    drop(_primitive);
    drop(file);
    result
}

// ---------------------------------------------------------------------------
// acquire / release (lines 3738, 3799, 3891, 3914, 3936).
// ---------------------------------------------------------------------------

/// The keyword arguments of `acquire_plan_approval_guard`.
pub struct AcquireArgs<'a> {
    pub holder_owner_token: &'a str,
    pub step: &'a str,
    pub now: &'a str,
    /// `"owner"` (the default) or `"takeover"`.
    pub role: &'a str,
    pub authorized_lease_id: Option<&'a str>,
    pub guard_path: &'a Path,
    pub journal_path: &'a Path,
}

impl<'a> AcquireArgs<'a> {
    /// The defaults of the Python signature: `role="owner"`, the fixed guard and journal paths.
    pub fn new(holder_owner_token: &'a str, step: &'a str, now: &'a str) -> Self {
        AcquireArgs {
            holder_owner_token,
            step,
            now,
            role: "owner",
            authorized_lease_id: None,
            guard_path: Path::new(PLAN_APPROVAL_GUARD_PATH),
            journal_path: Path::new(PLAN_APPROVAL_JOURNAL_PATH),
        }
    }
}

/// [`AcquireArgs`] with the holder's owner token and the authorized lease as decoded values: a
/// takeover passes the token and the lease id it read from the evidence, which Python carries
/// into the guard body and compares with `==` whatever their type.
pub struct AcquireValues<'a> {
    pub holder_owner_token: &'a Value,
    pub step: &'a str,
    pub now: &'a str,
    /// `"owner"` or `"takeover"`.
    pub role: &'a str,
    /// `None` (or a JSON `null`) is Python's `None`.
    pub authorized_lease_id: Option<&'a Value>,
    pub guard_path: &'a Path,
    pub journal_path: &'a Path,
}

/// `acquire_plan_approval_guard(repo_root, ...)` (line 3738): one acquisition
/// attempt, no retry loop. The step must be classified first
/// (`PlanApprovalGuardUnavailableError`), the lease id is minted next, then the
/// decision runs under the guard-mutation lock. Returns the guard body.
pub fn acquire_plan_approval_guard(
    repo_root: &Path,
    args: &AcquireArgs<'_>,
    ids: &dyn IdSource,
    temp: &dyn TempRoot,
) -> Result<Value, WorkflowError> {
    let holder = lit(args.holder_owner_token);
    let authorized = args.authorized_lease_id.map(lit);
    let values = AcquireValues {
        holder_owner_token: &holder,
        step: args.step,
        now: args.now,
        role: args.role,
        authorized_lease_id: authorized.as_ref(),
        guard_path: args.guard_path,
        journal_path: args.journal_path,
    };
    acquire_plan_approval_guard_values(repo_root, &values, ids, temp)
}

/// [`acquire_plan_approval_guard`] with decoded values ([`AcquireValues`]).
pub fn acquire_plan_approval_guard_values(
    repo_root: &Path,
    args: &AcquireValues<'_>,
    ids: &dyn IdSource,
    temp: &dyn TempRoot,
) -> Result<Value, WorkflowError> {
    let step_class = plan_approval_step_class(args.step)?;
    let mut body = Map::new();
    body.insert("lease_id".into(), lit(&ids.next_hex()?));
    body.insert("holder_owner_token".into(), args.holder_owner_token.clone());
    body.insert("stage".into(), lit("plan"));
    body.insert("step".into(), lit(args.step));
    body.insert("step_class".into(), lit(step_class));
    body.insert("acquired_at".into(), lit(args.now));
    let body = Value::Object(body);
    plan_approval_guard_lock(repo_root, Path::new(PLAN_APPROVAL_GUARD_LOCK_PATH), || {
        acquire_plan_approval_guard_locked(repo_root, &body, args, temp)
    })
}

fn is_exists(e: &WorkflowError) -> bool {
    e.class() == "FileExistsError"
}

fn takeover_hint(held: &Value) -> Result<String, WorkflowError> {
    Ok(format!(
        "`workflow_state.plan_approval_takeover_evidence`, then `workflow_state.take_over_plan_approval_transaction` with the takeover literal and the guard-release literal {}",
        crate::pyfmt::py_repr_str(&plan_approval_guard_release_authorization_literal(held)?)
    ))
}

/// `_acquire_plan_approval_guard_locked(repo_root, *, body, holder_owner_token, role,
/// authorized_lease_id, guard_path, journal_path)` (line 3799), the decision table. The caller
/// holds the guard-mutation lock (`_plan_approval_guard_lock`); `body` is the guard body
/// `acquire_plan_approval_guard` built (a dict whose `lease_id` is a `str`).
pub fn acquire_plan_approval_guard_locked(
    repo_root: &Path,
    body: &Value,
    args: &AcquireValues<'_>,
    temp: &dyn TempRoot,
) -> Result<Value, WorkflowError> {
    match publish_plan_approval_guard(repo_root, body, args.guard_path, temp) {
        Ok(()) => return Ok(body.clone()),
        Err(e) if is_exists(&e) => {}
        Err(e) => return Err(e),
    }
    let Some(held) = read_plan_approval_guard(repo_root, args.guard_path)? else {
        // released between the two operations
        publish_plan_approval_guard(repo_root, body, args.guard_path, temp)?;
        return Ok(body.clone());
    };
    let current_journal = read_plan_approval_journal(repo_root, args.journal_path)?;
    let current_owner_token: Option<Value> = current_journal
        .as_ref()
        .and_then(|j| get(j, "owner_token").cloned());
    let guard_file = plan_approval_guard_path(repo_root, args.guard_path);
    // `held.get("holder_owner_token")`: a missing key is `None`
    let held_holder = get(&held, "holder_owner_token").unwrap_or(&Value::Null);
    let held_holder_eq_current = py_eq(
        held_holder,
        current_owner_token.as_ref().unwrap_or(&Value::Null),
    );
    let held_by_this_token = py_eq(held_holder, args.holder_owner_token);
    let mut reclaim = false;
    if !held_holder_eq_current {
        reclaim = true; // superseded epoch
    } else if args.role == "owner" && get_is(&held, "step", "takeover") && held_by_this_token {
        return Err(WorkflowError::new(
            "PlanApprovalGuardHeldError",
            format!(
                "the plan-approval mutation guard (lease {}) is a takeover's, and it carries this session's own owner token: a takeover of this transaction is in progress, or was left by one that died before it rotated the journal, so this session must not enter its own window. Let a running takeover finish (this session's next owner assertion then refuses); to clear a leftover one, re-run it: {}",
                repr_get(&held, "lease_id"),
                takeover_hint(&held)?
            ),
        ));
    } else if args.role == "owner" && held_by_this_token {
        let lease = str_of(&held, "lease_id");
        if guard_held_by_another_process(
            &guard_file,
            &lease,
            Some("PlanApprovalGuardUnavailableError"),
        )? {
            return Err(WorkflowError::new(
                "PlanApprovalGuardHeldError",
                live_holder_message("the plan-approval mutation guard", &held, &guard_file),
            ));
        }
        reclaim = true;
    } else if args.role == "takeover" {
        refuse_unless_takeover_may_break_plan_approval_guard(
            repo_root,
            &held,
            args.authorized_lease_id,
            args.guard_path,
        )?;
        reclaim = true; // the authorized break, exactly as quoted
    }
    if !reclaim {
        let next_step = if get_is(&held, "step", "takeover") {
            format!(
                "that guard is a takeover's: let a running takeover finish, or, if it died, re-run it: {}",
                takeover_hint(&held)?
            )
        } else if get_is(&held, "step_class", DESTRUCTIVE) {
            format!(
                "let the owning session finish (no takeover authorization breaks a destructive window); if that session is genuinely gone, remove {} by hand once that is independently established; then run this again",
                path_text(&guard_file)
            )
        } else {
            format!(
                "let the owning session finish, or, if that session is gone, take the transaction over: {}; then run this again",
                takeover_hint(&held)?
            )
        };
        return Err(WorkflowError::new(
            "PlanApprovalGuardHeldError",
            format!(
                "the plan-approval mutation guard is held by lease {} (step {}, class {}) -- refusing to mutate the transaction concurrently with its owner; this session presents a token that is not the owner's, so it is not the holder: {next_step}",
                repr_get(&held, "lease_id"),
                repr_get(&held, "step"),
                repr_get(&held, "step_class")
            ),
        ));
    }
    release_locked(repo_root, get(&held, "lease_id"), args.guard_path)?;
    match publish_plan_approval_guard(repo_root, body, args.guard_path, temp) {
        Ok(()) => Ok(body.clone()),
        Err(e) if is_exists(&e) => Err(WorkflowError::new(
            "PlanApprovalGuardHeldError",
            "the plan-approval mutation guard was re-acquired by another session during reclamation -- refusing, having mutated nothing",
        )),
        Err(e) => Err(e),
    }
}

/// `_refuse_unless_takeover_may_break_plan_approval_guard(repo_root, held, authorized_lease_id,
/// guard_path)` (line 3891, Workflow 2.29.22): a takeover's rule for a guard of the current epoch,
/// read by the guard acquisition and by the takeover's own check before it claims anything. A
/// `"destructive"` guard is never broken, and an ordinary one only when its `lease_id` is exactly
/// the authorized one (`PlanApprovalTakeoverRefusedError`). `None` and `Some(Value::Null)` are
/// both Python's `None`.
pub fn refuse_unless_takeover_may_break_plan_approval_guard(
    repo_root: &Path,
    held: &Value,
    authorized_lease_id: Option<&Value>,
    guard_path: &Path,
) -> Result<(), WorkflowError> {
    if get_is(held, "step_class", DESTRUCTIVE) {
        return Err(WorkflowError::new(
            "PlanApprovalTakeoverRefusedError",
            format!(
                "the owner is inside destructive step {} (lease {}) -- no takeover authorization breaks that window; resume in the owning session, or, if it is genuinely gone, remove {} by hand once that is independently established",
                repr_get(held, "step"),
                repr_get(held, "lease_id"),
                path_text(&plan_approval_guard_path(repo_root, guard_path))
            ),
        ));
    }
    let authorized = authorized_lease_id.filter(|a| !a.is_null());
    let held_lease = get(held, "lease_id").unwrap_or(&Value::Null);
    if !authorized.is_some_and(|a| py_eq(a, held_lease)) {
        return Err(WorkflowError::new(
            "PlanApprovalTakeoverRefusedError",
            format!(
                "the mutation guard is held (lease {}, step {}) and does not match the authorized lease {} -- the owner is live; refusing to break it",
                repr_get(held, "lease_id"),
                repr_get(held, "step"),
                authorized.map_or_else(|| "None".into(), py_repr_json)
            ),
        ));
    }
    Ok(())
}

/// `_release_plan_approval_guard_locked(repo_root, lease_id, path)` (line 3914):
/// compare-and-delete on `lease_id`. The caller holds the guard-mutation lock.
/// Shared with slice 3c; do not port again.
pub fn release_locked(
    repo_root: &Path,
    lease_id: Option<&Value>,
    path: &Path,
) -> Result<(), WorkflowError> {
    let lease = match lease_id {
        Some(Value::String(s)) if !s.is_empty() => s.as_str(),
        other => {
            return Err(unavailable(format!(
                "releasing the plan-approval mutation guard requires the exact lease_id being released, got {}",
                other.map(py_repr_json).unwrap_or_else(|| "None".into())
            )))
        }
    };
    let full = plan_approval_guard_path(repo_root, path);
    let held = match read_plan_approval_guard(repo_root, path) {
        Ok(h) => h,
        Err(e) if e.class() == "PlanApprovalGuardUnavailableError" => return Ok(()),
        Err(e) => return Err(e),
    };
    match held {
        Some(h) if get_is(&h, "lease_id", lease) => {}
        _ => return Ok(()),
    }
    unlink_missing_ok(&full)?;
    drop_guard_lock(Some(lease));
    note_primitive_released("1", lease);
    Ok(())
}

/// `release_plan_approval_guard(repo_root, lease, path)` (line 3936): under the
/// guard-mutation lock, remove the guard if it still names this lease; then, on
/// every exit, drop this process's holder lock and forget primitive `"1"`.
pub fn release_plan_approval_guard(
    repo_root: &Path,
    lease: &Value,
    path: &Path,
) -> Result<(), WorkflowError> {
    let lease_id = get(lease, "lease_id");
    let result =
        plan_approval_guard_lock(repo_root, Path::new(PLAN_APPROVAL_GUARD_LOCK_PATH), || {
            release_locked(repo_root, lease_id, path)
        });
    if let Some(Value::String(s)) = lease_id {
        drop_guard_lock(Some(s));
        note_primitive_released("1", s);
    }
    result
}

// ---------------------------------------------------------------------------
// Owner progress, guarded window (lines 3981, 4021) and journal replacement (4361).
// ---------------------------------------------------------------------------

/// `n + 1` for an integer literal beyond `i64`. Digits are carried by hand: a positive literal
/// grows, a negative one (below `i64::MIN`, so at least 19 digits) loses 1 of its magnitude.
fn increment_big(literal: &str) -> Result<Value, WorkflowError> {
    let (negative, digits) = match literal.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, literal),
    };
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return Err(WorkflowError::builtin(
            "OverflowError",
            "step_seq is outside the supported range",
        ));
    }
    let mut out: Vec<u8> = digits.bytes().collect();
    let mut i = out.len();
    if negative {
        // Borrow: the magnitude is huge, so it never reaches zero.
        while i > 0 {
            i -= 1;
            if out[i] == b'0' {
                out[i] = b'9';
            } else {
                out[i] -= 1;
                break;
            }
        }
        while out.len() > 1 && out[0] == b'0' {
            out.remove(0);
        }
    } else {
        loop {
            if i == 0 {
                out.insert(0, b'1');
                break;
            }
            i -= 1;
            if out[i] == b'9' {
                out[i] = b'0';
            } else {
                out[i] += 1;
                break;
            }
        }
    }
    let mut text = String::from_utf8(out).expect("ascii digits");
    if negative {
        text.insert(0, '-');
    }
    text.parse::<serde_json::Number>()
        .map(Value::Number)
        .map_err(|_| {
            WorkflowError::builtin("OverflowError", "step_seq is outside the supported range")
        })
}

/// `_advance_plan_approval_owner_progress(repo_root, owner_token, step, now)` (line 3981).
/// Written inside the guard after the step's own mutation; atomic temp write and
/// `os.replace`, same directory.
///
/// 1. read the previous record (`PlanApprovalGuardUnavailableError` if malformed)
/// 2. `parent.mkdir(parents=True, exist_ok=True)`
/// 3. `mkstemp(prefix=".plan-approval-owner-", suffix=".tmp")`, write, flush, `fsync`
/// 4. `os.replace(tmp, path)` (no directory `fsync`); on any failure unlink the temp, re-raise
pub fn advance_plan_approval_owner_progress(
    repo_root: &Path,
    owner_token: &str,
    step: &str,
    now: &str,
    temp: &dyn TempRoot,
) -> Result<Value, WorkflowError> {
    let full = plan_approval_owner_progress_path(repo_root, owner_token)?;
    let previous = read_plan_approval_owner_progress(repo_root, owner_token)?;
    let seq = match &previous {
        Some(p) => match get(p, "step_seq") {
            Some(Value::Number(n)) => {
                // Python's int does not overflow: past `i64::MAX` the increment is done on the
                // decimal digits and carried as an arbitrary-precision JSON number (D-008).
                match n.as_i64().and_then(|c| c.checked_add(1)) {
                    Some(next) => Value::from(next),
                    None => increment_big(&n.to_string())?,
                }
            }
            _ => Value::from(1),
        },
        None => Value::from(1),
    };
    let mut record = Map::new();
    record.insert("owner_token".into(), lit(owner_token));
    record.insert("step".into(), lit(step));
    record.insert("step_seq".into(), seq);
    record.insert("updated_at".into(), lit(now));
    let record = Value::Object(record);
    let parent = py_parent(&full);
    mkdir_parents_exist_ok(&parent)?;
    let payload = format!("{}\n", dumps_indent2_sorted(&record)?);
    let (tmp, mut file) = make_temp(temp, &parent, ".plan-approval-owner-", ".tmp")?;
    let attempt = (|| -> Result<(), WorkflowError> {
        write_flush_fsync(&mut file, payload.as_bytes()).map_err(|e| oserror(&e, None, None))?;
        drop(file);
        replace(&tmp, &full)
    })();
    if let Err(e) = attempt {
        unlink_missing_ok(&tmp)?;
        return Err(e);
    }
    Ok(record)
}

/// The keyword arguments of `plan_approval_guarded_mutation`.
pub struct GuardedWindow<'a> {
    pub owner_token: &'a str,
    pub step: &'a str,
    pub now: &'a str,
    pub journal_path: &'a Path,
    pub guard_path: &'a Path,
}

impl<'a> GuardedWindow<'a> {
    /// The defaults of the Python signature: the fixed journal and guard paths.
    pub fn new(owner_token: &'a str, step: &'a str, now: &'a str) -> Self {
        GuardedWindow {
            owner_token,
            step,
            now,
            journal_path: Path::new(PLAN_APPROVAL_JOURNAL_PATH),
            guard_path: Path::new(PLAN_APPROVAL_GUARD_PATH),
        }
    }
}

/// `with plan_approval_guarded_mutation(repo_root, owner_token=..., step=..., now=...) as lease: body(lease)`
/// (line 4021). The window: acquire the guard (role `owner`), `assert_owner` against
/// the journal re-read under the guard, run the body, advance the owner-progress
/// record, release the guard on every exit. A failing body or assertion leaves the
/// progress record unadvanced; a release that itself fails replaces any earlier failure.
pub fn plan_approval_guarded_mutation<T>(
    repo_root: &Path,
    window: &GuardedWindow<'_>,
    ids: &dyn IdSource,
    temp: &dyn TempRoot,
    body: impl FnOnce(&Value) -> Result<T, WorkflowError>,
) -> Result<T, WorkflowError> {
    let mut args = AcquireArgs::new(window.owner_token, window.step, window.now);
    args.guard_path = window.guard_path;
    args.journal_path = window.journal_path;
    let lease = acquire_plan_approval_guard(repo_root, &args, ids, temp)?;
    let result = (|| -> Result<T, WorkflowError> {
        assert_plan_approval_journal_owner(repo_root, window.owner_token, window.journal_path)?;
        let out = body(&lease)?;
        advance_plan_approval_owner_progress(
            repo_root,
            window.owner_token,
            window.step,
            window.now,
            temp,
        )?;
        Ok(out)
    })();
    release_plan_approval_guard(repo_root, &lease, window.guard_path)?;
    result
}

/// `_replace_plan_approval_journal(repo_root, journal, path)` (line 4361): the
/// takeover's journal rotation. Crash safety: the journal is touched only by the
/// `rename`, then the directory is synced so the rename itself is durable.
///
/// 1. `mkstemp(prefix=".plan-approval-journal-", suffix=".tmp")` (no `mkdir`)
/// 2. write the sorted, indent-2 JSON plus a newline, flush, `fsync`, close
/// 3. `os.replace(tmp, journal)`
/// 4. `fsync` the directory
/// 5. always: unlink the temp file (already gone after a successful replace)
pub fn replace_plan_approval_journal(
    repo_root: &Path,
    journal: &Value,
    path: &Path,
    temp: &dyn TempRoot,
) -> Result<(), WorkflowError> {
    let full = py_join(repo_root, path);
    let parent = py_parent(&full);
    let payload = format!("{}\n", dumps_indent2_sorted(journal)?);
    let (tmp, mut file) = make_temp(temp, &parent, ".plan-approval-journal-", ".tmp")?;
    let attempt = (|| -> Result<(), WorkflowError> {
        write_flush_fsync(&mut file, payload.as_bytes()).map_err(|e| oserror(&e, None, None))?;
        drop(file);
        replace(&tmp, &full)?;
        fsync_dir(&parent)
    })();
    unlink_missing_ok(&tmp)?; // a failure of the `finally` replaces the earlier one
    attempt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SequenceIds;
    use crate::temp::FixedRootTemp;
    use crate::testdir::TestDir;
    use serde_json::json;

    /// A scratch directory that goes away with the test, a failed assertion included
    /// (`/tmp` is a RAM file system).
    fn scratch(tag: &str) -> TestDir {
        TestDir::new(&format!("plan-guard-{tag}"))
    }

    fn journal(owner: &str) -> Value {
        let mut j = Map::new();
        for f in _PLAN_APPROVAL_JOURNAL_REQUIRED_STR_FIELDS {
            j.insert((*f).into(), json!("x"));
        }
        j.insert("owner_token".into(), json!(owner));
        j.insert("schema_version".into(), json!(3));
        j.insert("applicable_paths".into(), json!([]));
        j.insert("fifth_member_applies".into(), json!(false));
        j.insert("takeover_count".into(), json!(0));
        j.insert("previous_owner_tokens".into(), json!([]));
        Value::Object(j)
    }

    fn write_journal(root: &Path, owner: &str) {
        let p = root.join(PLAN_APPROVAL_JOURNAL_PATH);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, serde_json::to_string(&journal(owner)).unwrap()).unwrap();
    }

    /// Owner tokens of every other shape: a slash, a parent-directory part, a NUL, a
    /// non-hexadecimal character, upper case, the wrong lengths, surrounding white space.
    fn unshaped_tokens() -> Vec<String> {
        vec![
            format!("ab/{}", "0".repeat(29)),
            "..".into(),
            format!("../{}", "0".repeat(29)),
            format!("{}\u{0}", "0".repeat(31)),
            "g".repeat(32),
            "A".repeat(32),
            "0".repeat(31),
            "0".repeat(33),
            String::new(),
            format!(" {}", "0".repeat(32)),
            format!("{}\n", "0".repeat(32)),
        ]
    }

    #[test]
    fn only_the_minted_owner_token_shape_is_accepted() {
        assert!(plan_approval_owner_token_ok(&json!(
            "0123456789abcdef".repeat(2)
        )));
        for token in unshaped_tokens() {
            assert!(!plan_approval_owner_token_ok(&json!(token)), "{token:?}");
        }
        for value in [json!(null), json!(7), json!(["0".repeat(32)])] {
            assert!(!plan_approval_owner_token_ok(&value), "{value}");
        }
    }

    #[test]
    fn the_journal_reader_refuses_an_owner_token_of_another_shape() {
        let root = scratch("token-shape");
        let jp = Path::new(PLAN_APPROVAL_JOURNAL_PATH);
        for token in unshaped_tokens() {
            write_journal(&root, &token);
            let e = read_plan_approval_journal(&root, jp).unwrap_err();
            assert_eq!(
                e.class(),
                "PlanApprovalJournalUnavailableError",
                "{token:?}"
            );
            assert_eq!(
                e.message(),
                format!(
                    "{} carries an owner_token {} that is not 32 lowercase hexadecimal \
                     characters, the only shape the Workflow mints -- refusing to use it",
                    path_text(&py_join(&root, jp)),
                    crate::pyfmt::py_repr_str(&token)
                )
            );
        }
        write_journal(&root, &"0".repeat(32));
        assert!(read_plan_approval_journal(&root, jp).unwrap().is_some());
    }

    #[test]
    fn the_owner_progress_record_refuses_an_owner_token_of_another_shape() {
        let root = scratch("progress-shape");
        let runtime = root.join(".ai-review/runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        let temp = FixedRootTemp::new(&*root);
        for token in unshaped_tokens() {
            let e = plan_approval_owner_progress_path(&root, &token).unwrap_err();
            assert_eq!(
                e.class(),
                "PlanApprovalJournalUnavailableError",
                "{token:?}"
            );
            assert!(e
                .message()
                .starts_with("the owner progress record's caller carries"));
            assert!(read_plan_approval_owner_progress(&root, &token).is_err());
            assert!(
                advance_plan_approval_owner_progress(&root, &token, "takeover", "t", &temp)
                    .is_err()
            );
            assert!(
                crate::pure_state::paths::close_plan_approval_owner_progress(&root, &token)
                    .is_err()
            );
        }
        let e = read_plan_approval_owner_progress_value(&root, &json!(7)).unwrap_err();
        assert!(
            e.message().contains("an owner_token 7 that"),
            "{}",
            e.message()
        );
        assert_eq!(std::fs::read_dir(&runtime).unwrap().count(), 0);
        let token = "f".repeat(32);
        assert_eq!(
            plan_approval_owner_progress_path(&root, &token).unwrap(),
            py_join(
                &root,
                Path::new(&format!(
                    ".ai-review/runtime/PLAN_APPROVAL_OWNER.{token}.json"
                ))
            )
        );
    }

    #[test]
    fn unclassified_step_is_refused() {
        assert_eq!(plan_approval_step_class("takeover").unwrap(), ORDINARY);
        assert_eq!(
            plan_approval_step_class("step-6.5-commit").unwrap(),
            DESTRUCTIVE
        );
        let e = plan_approval_step_class("nope").unwrap_err();
        assert_eq!(
            e.message(),
            "unclassified plan-approval mutation step 'nope'"
        );
    }

    #[test]
    fn acquire_publishes_a_held_guard_and_release_removes_it() {
        let root = scratch("acq");
        let temp = FixedRootTemp::new(&*root);
        let ids = crate::ids::FixedId::new("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa01");
        let args = AcquireArgs::new("tok", "step-5-declaration-pin", "2026-01-01T00:00:00Z");
        let lease = acquire_plan_approval_guard(&root, &args, &ids, &temp).unwrap();
        let guard = root.join(PLAN_APPROVAL_GUARD_PATH);
        let on_disk: Value = serde_json::from_slice(&std::fs::read(&guard).unwrap()).unwrap();
        assert_eq!(on_disk, lease);
        assert_eq!(lease["step_class"], "ordinary");
        assert_eq!(lease["lease_id"], "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa01");
        assert!(held_has("1", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa01"));
        // This process holds the holder lock, so it is not "another process".
        assert!(
            !guard_held_by_another_process(&guard, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa01", None)
                .unwrap()
        );
        release_plan_approval_guard(&root, &lease, Path::new(PLAN_APPROVAL_GUARD_PATH)).unwrap();
        assert!(!guard.exists());
        assert!(!held_has("1", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa01"));
    }

    fn held_has(p: &str, id: &str) -> bool {
        crate::state_io::held_primitives()
            .iter()
            .any(|(a, b)| a == p && b == id)
    }

    #[test]
    fn a_second_session_with_another_token_is_refused_and_a_superseded_guard_is_reclaimed() {
        let root = scratch("held");
        let temp = FixedRootTemp::new(&*root);
        let ids = SequenceIds::starting_after(0x100);
        write_journal(&root, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let a = acquire_plan_approval_guard(
            &root,
            &AcquireArgs::new(
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "step-5-declaration-pin",
                "t",
            ),
            &ids,
            &temp,
        )
        .unwrap();
        // The journal's owner is "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa": a different token is not the holder.
        let e = acquire_plan_approval_guard(
            &root,
            &AcquireArgs::new(
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "step-5-declaration-pin",
                "t",
            ),
            &ids,
            &temp,
        )
        .unwrap_err();
        assert_eq!(e.class(), "PlanApprovalGuardHeldError");
        assert!(e
            .message()
            .contains("this session presents a token that is not the owner's"));
        // Rotate the journal to "cc...c": the guard of "aa...a" is now a superseded epoch.
        write_journal(&root, "cccccccccccccccccccccccccccccccc");
        let c = acquire_plan_approval_guard(
            &root,
            &AcquireArgs::new(
                "cccccccccccccccccccccccccccccccc",
                "step-5-declaration-pin",
                "t",
            ),
            &ids,
            &temp,
        )
        .unwrap();
        assert_ne!(c["lease_id"], a["lease_id"]);
        release_plan_approval_guard(&root, &c, Path::new(PLAN_APPROVAL_GUARD_PATH)).unwrap();
        release_plan_approval_guard(&root, &a, Path::new(PLAN_APPROVAL_GUARD_PATH)).unwrap();
    }

    #[test]
    fn guarded_mutation_advances_progress_only_on_success() {
        let root = scratch("window");
        let temp = FixedRootTemp::new(&*root);
        let ids = SequenceIds::starting_after(0x200);
        write_journal(&root, "00000000000000000000000000000000");
        let win = |owner, step, now| GuardedWindow::new(owner, step, now);
        let progress = |root: &Path| {
            read_plan_approval_owner_progress(root, "00000000000000000000000000000000")
                .unwrap()
                .unwrap()["step_seq"]
                .clone()
        };
        let w = win(
            "00000000000000000000000000000000",
            "step-5-declaration-pin",
            "t1",
        );
        let r = plan_approval_guarded_mutation(&root, &w, &ids, &temp, |_| Ok(5));
        assert_eq!(r.unwrap(), 5);
        assert_eq!(progress(&root), 1);
        let w = win(
            "00000000000000000000000000000000",
            "step-5-declaration-pin",
            "t2",
        );
        let e = plan_approval_guarded_mutation::<()>(&root, &w, &ids, &temp, |_| {
            Err(WorkflowError::new("CorruptJsonError", "body"))
        })
        .unwrap_err();
        assert_eq!(e.class(), "CorruptJsonError");
        assert_eq!(progress(&root), 1);
        assert!(
            !root.join(PLAN_APPROVAL_GUARD_PATH).exists(),
            "the guard is released on failure"
        );
        let w = win("00000000000000000000000000000000", "takeover", "t3");
        plan_approval_guarded_mutation(&root, &w, &ids, &temp, |_| Ok(())).unwrap();
        assert_eq!(progress(&root), 2);
        let w = win("11111111111111111111111111111111", "takeover", "t4");
        let e = plan_approval_guarded_mutation(&root, &w, &ids, &temp, |_| Ok(())).unwrap_err();
        assert_eq!(e.class(), "PlanApprovalOwnershipError");
    }

    #[test]
    fn journal_replacement_is_atomic() {
        let root = scratch("journal");
        let temp = FixedRootTemp::new(&*root);
        write_journal(&root, "dddddddddddddddddddddddddddddddd");
        let jp = Path::new(PLAN_APPROVAL_JOURNAL_PATH);
        replace_plan_approval_journal(
            &root,
            &journal("eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"),
            jp,
            &temp,
        )
        .unwrap();
        let j = read_plan_approval_journal(&root, jp).unwrap().unwrap();
        assert_eq!(j["owner_token"], "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee");
        let names: Vec<_> = std::fs::read_dir(root.join(".ai-review/runtime"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["PLAN_APPROVAL_JOURNAL.json".to_string()]);
    }

    #[test]
    fn the_staged_inode_lock_refuses_with_the_named_class() {
        let root = scratch("inode");
        let f1 = root.join("f");
        std::fs::write(&f1, "x").unwrap();
        let a = File::open(&f1).unwrap();
        let b = File::open(&f1).unwrap();
        lock_guard_inode(&a, "PlanApprovalGuardUnavailableError", &f1).unwrap();
        // flock locks belong to the open file description: a second open conflicts.
        let e = lock_guard_inode(&b, "CheckpointOwnershipUnavailableError", &f1).unwrap_err();
        assert_eq!(e.class(), "CheckpointOwnershipUnavailableError");
        assert_eq!(
            e.message(),
            format!(
                "cannot take the holder lock on the staged guard for {} ([Errno 11] Resource temporarily unavailable) -- publishing nothing",
                path_text(&f1)
            )
        );
        // Another process-like probe (a third open description) sees the holder.
        assert!(guard_held_by_another_process(&f1, "not-ours", None).unwrap());
        drop(a);
        // A concurrent test's `fork` can hold a copy of the descriptor until its `exec` closes it
        // (CLOEXEC), so the lock may outlive `drop` for an instant: wait, with a bound.
        let mut released = false;
        for _ in 0..200 {
            if !guard_held_by_another_process(&f1, "not-ours", None).unwrap() {
                released = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            released,
            "the lock is still held 2 s after the holder closed it"
        );
    }

    #[test]
    fn release_requires_an_exact_lease_id() {
        let root = scratch("release");
        let e = release_plan_approval_guard(&root, &json!({}), Path::new(PLAN_APPROVAL_GUARD_PATH))
            .unwrap_err();
        assert_eq!(
            e.message(),
            "releasing the plan-approval mutation guard requires the exact lease_id being released, got None"
        );
    }
}
