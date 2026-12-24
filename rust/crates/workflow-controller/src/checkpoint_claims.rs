//! Port of `controller/checkpoint_claims.py`: the managed repository's checkpoint claim and
//! amendment witness, read before the private clone of an implementer worker is made.
//!
//! The Workflow's own `claim_checkpoint` runs in that clone, whose Git common directory is empty:
//! it sees neither a claim that another run holds nor an open amendment. So [`check`] reads both in
//! the managed repository and refuses the launch when a worker must not start. The layout is a copy
//! of the Workflow's. Nothing here writes, and nothing follows a link.

use std::fs::{symlink_metadata, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::{refuse_nul_path, PyInt};
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    is_not_found, oserror_text, py_is_dir, py_join, py_realpath, strerror, O_NOFOLLOW,
};
use workflow_core::pyfmt::{int_of_digits, is_digit, py_lower};
use workflow_core::wferr;

use crate::errors::ControllerError;
use crate::gitrepo::{self, GitRepoError, Runner};
use crate::value::{dumps_with, loads_bytes, DumpOptions, Value};

/// Where the Workflow keeps its claims and witnesses, below the Git common directory.
pub const CLAIMS_RELDIR: &str = "ai-workflow/checkpoint-claims";

pub const WITNESS_SCHEMA_VERSION: i64 = 1;
/// Sorted.
pub const WITNESS_STATUSES: &[&str] = &["NONE", "OPEN", "RESOLVED", "RESOLVING"];
/// The statuses of an amendment in flight, sorted.
pub const OPEN_STATUSES: &[&str] = &["OPEN", "RESOLVING"];

/// What `apply_plan_approval` adds to an `amendment_history` entry when it resolves it, sorted.
pub const RESOLUTION_TIME_KEYS: &[&str] = &[
    "reconciliation_outcome",
    "resolved_at_plan_revision",
    "resolved_review_content_id",
];

/// The managed repository's state file.
pub const STATE_PATH: &str = "docs/ai-workflow/WORKFLOW_STATE.json";

/// The installation record that each worktree commits.
pub const INSTALLATION_RECORD_PATH: &str = ".workflow-manager/installation.json";
/// The first release whose claims take a repository of mixed releases into account. A worktree
/// whose `HEAD` records an older, unorderable or no release lags.
pub const LIFECYCLE_MIN_RELEASE: &str = "2.6.0";

/// The most that a claim, a witness or the committed state may weigh.
pub const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// Why the managed repository is refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cause {
    TreeNotClean,
    ClaimPresent,
    ClaimUnreadable,
    AmendmentOpen,
    AmendmentStale,
    AmendmentConflict,
    AmendmentLagging,
    AmendmentUnreadable,
}

/// Every cause, in Python's order.
pub const CAUSES: &[Cause] = &[
    Cause::TreeNotClean,
    Cause::ClaimPresent,
    Cause::ClaimUnreadable,
    Cause::AmendmentOpen,
    Cause::AmendmentStale,
    Cause::AmendmentConflict,
    Cause::AmendmentLagging,
    Cause::AmendmentUnreadable,
];

impl Cause {
    pub fn name(self) -> &'static str {
        match self {
            Cause::TreeNotClean => "managed_tree_not_clean",
            Cause::ClaimPresent => "managed_claim_present",
            Cause::ClaimUnreadable => "managed_claim_unreadable",
            Cause::AmendmentOpen => "managed_amendment_open",
            Cause::AmendmentStale => "managed_amendment_stale",
            Cause::AmendmentConflict => "managed_amendment_conflict",
            Cause::AmendmentLagging => "managed_amendment_lagging",
            Cause::AmendmentUnreadable => "managed_amendment_unreadable",
        }
    }

    /// What the refusal tells the operator to do.
    pub fn remedy(self) -> &'static str {
        match self {
            Cause::TreeNotClean => {
                "commit, or reset, the managed tree's own uncommitted work, or route the role to \
                 `claude-code`"
            }
            Cause::ClaimPresent => {
                "resume or release the claim with the Workflow's commands on the managed tree, or \
                 route the role to `claude-code`"
            }
            Cause::ClaimUnreadable => {
                "inspect and repair the claim path by hand, or route the role to `claude-code`"
            }
            Cause::AmendmentOpen => {
                "finish the amendment (`/milestone-plan`, review, `/approve-review plan`) and \
                 merge its approval into this branch, or route the role to `claude-code`"
            }
            Cause::AmendmentStale => {
                "merge the resolved amendment into this branch, or route the role to `claude-code`"
            }
            Cause::AmendmentConflict => {
                "discard the divergent approval on this branch and merge the recorded one, or \
                 route the role to `claude-code`"
            }
            Cause::AmendmentLagging => {
                "finish or discard the amendment in that worktree, or merge the Workflow update \
                 into its branch, or route the role to `claude-code`"
            }
            Cause::AmendmentUnreadable => {
                "inspect and repair the amendment witness, or the committed state, by hand, or \
                 route the role to `claude-code`"
            }
        }
    }
}

/// The managed repository is not in a state that a worker's clone may start from. It is raised
/// before the clone is made. Its message names the cause and ends with the remedy.
#[derive(Clone, Debug)]
pub struct ManagedStateRefused {
    pub cause: Cause,
    pub message: String,
    pub evidence: Vec<(String, Value)>,
}

impl ManagedStateRefused {
    /// Both the Python class and its `code`.
    pub const CODE: &'static str = "ManagedStateRefused";

    pub fn new(cause: Cause, message: impl AsRef<str>, evidence: Vec<(String, Value)>) -> Self {
        let mut evidence = evidence;
        let named = Value::Str(cause.name().to_owned());
        match evidence.iter_mut().find(|(key, _)| key == "cause") {
            Some((_, value)) => *value = named,
            None => evidence.push(("cause".to_owned(), named)),
        }
        ManagedStateRefused {
            cause,
            message: format!("{}: {}; {}", cause.name(), message.as_ref(), cause.remedy()),
            evidence,
        }
    }
}

impl std::fmt::Display for ManagedStateRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// What [`check`] raises.
#[derive(Clone, Debug)]
pub enum ClaimsError {
    Refused(ManagedStateRefused),
    /// Any other Python exception that the module lets through, such as the `TypeError` for a
    /// witness whose status is a list.
    Raised(wferr::Error),
}

impl std::fmt::Display for ClaimsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClaimsError::Refused(error) => error.fmt(f),
            ClaimsError::Raised(error) => f.write_str(&error.message()),
        }
    }
}

impl std::error::Error for ClaimsError {}

impl From<ManagedStateRefused> for ClaimsError {
    fn from(error: ManagedStateRefused) -> Self {
        ClaimsError::Refused(error)
    }
}

impl From<WorkflowError> for ClaimsError {
    fn from(error: WorkflowError) -> Self {
        ClaimsError::Raised(error.into())
    }
}

type Res<T> = Result<T, ClaimsError>;

fn refusal(cause: Cause, message: impl AsRef<str>, evidence: &[(&str, Value)]) -> ClaimsError {
    let evidence = evidence.iter();
    let evidence = evidence.map(|(key, value)| ((*key).to_owned(), value.clone()));
    ManagedStateRefused::new(cause, message, evidence.collect()).into()
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Splits a failed Git call: a refusal is the caller's to turn into its own, anything else goes up.
fn git_refusal<T>(result: Result<T, GitRepoError>) -> Res<Result<T, ControllerError>> {
    match result {
        Ok(found) => Ok(Ok(found)),
        Err(GitRepoError::Refused(error)) => Ok(Err(error)),
        Err(GitRepoError::Raised(error)) => Err(ClaimsError::Raised(error)),
    }
}

// ---------------------------------------------------------------------------
// The Workflow's layout.
// ---------------------------------------------------------------------------

fn claims_file(common_dir: &Path, work_item_id: &str, suffix: &str) -> PathBuf {
    let token = sha256_hex(work_item_id.as_bytes());
    let name = format!("{CLAIMS_RELDIR}/{token}{suffix}");
    py_join(common_dir, Path::new(&name))
}

/// The claim of a repository whose common directory is `common_dir`.
pub fn claim_path(common_dir: &Path, work_item_id: &str) -> PathBuf {
    claims_file(common_dir, work_item_id, ".json")
}

pub fn witness_path(common_dir: &Path, work_item_id: &str) -> PathBuf {
    claims_file(common_dir, work_item_id, ".amendment.json")
}

fn canonical_sha256(items: Vec<(String, Value)>) -> Result<String, WorkflowError> {
    let options = DumpOptions {
        ensure_ascii: false,
        ..DumpOptions::COMPACT_SORTED
    };
    Ok(sha256_hex(
        dumps_with(&Value::Dict(items), &options)?.as_bytes(),
    ))
}

/// The hash of an `amendment_history` entry without its resolution keys. `entry` is a dict.
pub fn request_projection_sha256(entry: &Value) -> Result<String, WorkflowError> {
    let Value::Dict(items) = entry else {
        return Err(no_items(entry));
    };
    let kept = items
        .iter()
        .filter(|(key, _)| !RESOLUTION_TIME_KEYS.contains(&key.as_str()));
    canonical_sha256(kept.cloned().collect())
}

/// The hash of an entry's request projection and its resolution.
pub fn resolution_projection_sha256(entry: &Value) -> Result<String, WorkflowError> {
    let request = string(request_projection_sha256(entry)?);
    let mut items = vec![("request_projection_sha256".to_owned(), request)];
    for key in RESOLUTION_TIME_KEYS {
        let value = entry.get(key).cloned().unwrap_or(Value::None);
        items.push(((*key).to_owned(), value));
    }
    canonical_sha256(items)
}

fn no_items(value: &Value) -> WorkflowError {
    let message = format!("'{}' object has no attribute 'items'", value.type_name());
    WorkflowError::builtin("AttributeError", message)
}

/// `value.get(key)` is not `None`.
fn is_set(value: &Value, key: &str) -> bool {
    !matches!(value.get(key), None | Some(Value::None))
}

// ---------------------------------------------------------------------------
// Reading files.
// ---------------------------------------------------------------------------

/// An `OSError`: its `strerror`, and its whole text.
struct FileError {
    strerror: String,
    text: String,
}

impl FileError {
    /// One that Python's module raises itself.
    fn own(errno: i32, strerror: &str) -> Self {
        FileError {
            strerror: strerror.to_owned(),
            text: format!("[Errno {errno}] {strerror}"),
        }
    }

    fn of(error: &io::Error, path: Option<&Path>) -> Self {
        FileError {
            strerror: strerror(error.raw_os_error().unwrap_or(0)),
            text: oserror_text(error, path, None),
        }
    }

    fn too_large() -> Self {
        FileError::own(27, "too large")
    }
}

/// `O_NONBLOCK` of Linux: opening a FIFO must not wait for a writer.
const O_NONBLOCK: i32 = 0o4000;

/// The bytes of the regular file at `path`, `None` when nothing is there, and an error for a link,
/// a directory, a special file and one that is too large or cannot be read. The open refuses a link
/// too, so one that is put there after the first look is not followed.
fn read(path: &Path) -> Res<Result<Option<Vec<u8>>, FileError>> {
    refuse_nul_path(path, Some("lstat"))?;
    Ok(read_regular(path))
}

fn read_regular(path: &Path) -> Result<Option<Vec<u8>>, FileError> {
    let info = match symlink_metadata(path) {
        Ok(info) => info,
        Err(error) if is_not_found(&error) => return Ok(None),
        Err(error) => return Err(FileError::of(&error, Some(path))),
    };
    if !info.is_file() {
        return Err(FileError::own(22, "not a regular file"));
    }
    if info.len() > MAX_BYTES {
        return Err(FileError::too_large());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)
        .map_err(|error| FileError::of(&error, Some(path)))?;
    let mut data = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|error| FileError::of(&error, None))?;
    if data.len() as u64 > MAX_BYTES {
        return Err(FileError::too_large());
    }
    Ok(Some(data))
}

enum ClaimsDirectory {
    Absent,
    Present,
    /// A link, no directory, or one that cannot be looked at.
    Unreadable,
}

fn claims_directory(path: &Path) -> Res<ClaimsDirectory> {
    refuse_nul_path(path, Some("lstat"))?;
    Ok(match symlink_metadata(path) {
        Ok(info) if info.is_dir() => ClaimsDirectory::Present,
        Err(error) if is_not_found(&error) => ClaimsDirectory::Absent,
        _ => ClaimsDirectory::Unreadable,
    })
}

// ---------------------------------------------------------------------------
// The witness and the committed state.
// ---------------------------------------------------------------------------

/// `value in WITNESS_STATUSES`, where Python cannot hash a list or a dict.
fn is_status(value: &Value) -> Result<bool, WorkflowError> {
    if matches!(value, Value::List(_) | Value::Dict(_)) {
        let kind = value.type_name();
        return Err(unhashable(kind, kind));
    }
    Ok(matches!(value, Value::Str(text) if WITNESS_STATUSES.contains(&text.as_str())))
}

fn unhashable(element: &str, inner: &str) -> WorkflowError {
    let message = format!("cannot use '{element}' as a set element (unhashable type: '{inner}')");
    WorkflowError::builtin("TypeError", message)
}

/// A witness in the Workflow's schema.
struct Witness {
    data: Value,
    status: String,
    /// Not negative. One over `u64` compares as the largest, which is above every history.
    seq: u64,
}

/// The parsed witness, or `None` for a shape that the Workflow's own reader refuses.
fn witness_of(raw: &[u8], work_item_id: &str) -> Result<Option<Witness>, WorkflowError> {
    let Ok(data @ Value::Dict(_)) = loads_bytes(raw) else {
        return Ok(None);
    };
    if data.get("schema_version") != Some(&Value::int(WITNESS_SCHEMA_VERSION))
        || data.get("work_item_id") != Some(&string(work_item_id))
        || !is_status(data.get("status").unwrap_or(&Value::None))?
    {
        return Ok(None);
    }
    let (Some(Value::Str(status)), Some(Value::Int(seq))) =
        (data.get("status"), data.get("amendment_seq"))
    else {
        return Ok(None);
    };
    if seq.starts_with('-') || (status == "NONE") != (seq == "0") {
        return Ok(None);
    }
    Ok(Some(Witness {
        status: status.clone(),
        seq: seq.parse().unwrap_or(u64::MAX),
        data,
    }))
}

/// `entries[seq - 1]`, for a `seq` from 1 to their number.
fn entry_at(entries: &[Value], seq: u64) -> Option<&Value> {
    let index = usize::try_from(seq).ok()?.checked_sub(1)?;
    entries.get(index)
}

/// `work_items[<id>].amendment_history[seq - 1]` of the state that `HEAD` commits, or `None` when
/// it is absent or not resolved.
fn committed_entry(
    root: &Path,
    work_item_id: &str,
    seq: u64,
    runner: &Runner,
) -> Res<Option<Value>> {
    let unreadable = |reason: &str| {
        refusal(
            Cause::AmendmentUnreadable,
            format!("the managed repository's committed state {reason}"),
            &[("path", string(STATE_PATH))],
        )
    };
    let raw = git_refusal(gitrepo::show(root, "HEAD", STATE_PATH, Some(runner)))?
        .map_err(|error| unreadable(&format!("cannot be read ({})", error.message)))?;
    let Some(raw) = raw.filter(|raw| raw.len() as u64 <= MAX_BYTES) else {
        return Err(unreadable("is absent or too large"));
    };
    let state = loads_bytes(&raw).ok();
    let item = state
        .as_ref()
        .and_then(|state| state.get("work_items")?.get(work_item_id))
        .filter(|item| matches!(item, Value::Dict(_)))
        .ok_or_else(|| unreadable("is not the Workflow's state shape"))?;
    let history = match item.get("amendment_history") {
        None | Some(Value::None) => return Ok(None),
        Some(Value::List(history)) => history,
        Some(_) => return Err(unreadable("holds an amendment_history that is not a list")),
    };
    match entry_at(history, seq) {
        None => Ok(None),
        Some(entry @ Value::Dict(_)) => {
            Ok(is_set(entry, "resolved_at_plan_revision").then(|| entry.clone()))
        }
        Some(_) => Err(unreadable(
            "holds an amendment_history entry that is not an object",
        )),
    }
}

/// Refuses when the managed repository at `managed_root` holds a checkpoint claim for
/// `work_item_id`, or an amendment of it that a worker in a clone could not see. The claim comes
/// first, then the witness, then the worktrees of older releases.
pub fn check(managed_root: &Path, work_item_id: &str, runner: &Runner) -> Res<()> {
    let root = managed_root;
    let common = match git_refusal(gitrepo::common_dir(root, Some(runner)))? {
        Ok(common) => common,
        Err(error) => {
            let message = format!(
                "the managed repository's common directory cannot be read ({})",
                error.message
            );
            return Err(
                ManagedStateRefused::new(Cause::ClaimUnreadable, message, error.evidence).into(),
            );
        }
    };
    let directory = py_join(&common, Path::new(CLAIMS_RELDIR));
    let claim = claim_path(&common, work_item_id);
    let witness = witness_path(&common, work_item_id);
    let at_claim = [("path", string(shown(&claim)))];
    let present = match claims_directory(&directory)? {
        ClaimsDirectory::Absent => false,
        ClaimsDirectory::Present => true,
        ClaimsDirectory::Unreadable => {
            let message = format!("{} is a link or not a directory", directory.display());
            return Err(refusal(Cause::ClaimUnreadable, message, &at_claim));
        }
    };
    let read = |path: &Path| if present { read(path) } else { Ok(Ok(None)) };

    match read(&claim)? {
        Ok(None) => {}
        Ok(Some(_)) => {
            let message = format!(
                "{} holds a checkpoint claim for {work_item_id}",
                claim.display()
            );
            return Err(refusal(Cause::ClaimPresent, message, &at_claim));
        }
        Err(error) => {
            let message = format!("{} cannot be read ({})", claim.display(), error.strerror);
            return Err(refusal(Cause::ClaimUnreadable, message, &at_claim));
        }
    }

    let witness_at = ("path", string(shown(&witness)));
    let unreadable = |reason: &str| {
        refusal(
            Cause::AmendmentUnreadable,
            format!("the amendment witness {} {reason}", witness.display()),
            std::slice::from_ref(&witness_at),
        )
    };
    let raw = read(&witness)?
        .map_err(|error| unreadable(&format!("cannot be read ({})", error.strerror)))?;
    let Some(raw) = raw else {
        return check_lagging_worktrees(root, work_item_id, None, runner);
    };
    let Some(found) = witness_of(&raw, work_item_id)? else {
        return Err(unreadable(
            "is torn, of another schema or item, or has an unknown status",
        ));
    };
    if found.status == "NONE" {
        return check_lagging_worktrees(root, work_item_id, Some(&found), runner);
    }
    let seq = found.data.get("amendment_seq").cloned();
    let seq = seq.unwrap_or(Value::None);
    let seq_text = seq.py_repr()?;
    if OPEN_STATUSES.contains(&found.status.as_str()) {
        let message = format!(
            "an amendment of {work_item_id} is {} in this repository (sequence {seq_text})",
            py_lower(&found.status)
        );
        let status = ("status", string(&found.status));
        return Err(refusal(
            Cause::AmendmentOpen,
            message,
            &[witness_at, status],
        ));
    }
    let Some(Value::Str(recorded)) = found.data.get("resolution_projection_sha256") else {
        return Err(unreadable(
            "is RESOLVED without a positive amendment_seq or a resolution projection",
        ));
    };
    let Some(entry) = committed_entry(root, work_item_id, found.seq, runner)? else {
        let message = format!(
            "the amendment of {work_item_id} resolved elsewhere (sequence {seq_text}) is not in \
             this branch's committed state"
        );
        let seq = ("amendment_seq", seq);
        return Err(refusal(Cause::AmendmentStale, message, &[witness_at, seq]));
    };
    let committed = resolution_projection_sha256(&entry)?;
    if committed != *recorded {
        let message = format!(
            "this branch's resolution of amendment {seq_text} of {work_item_id} differs from the \
             one the repository records"
        );
        return Err(refusal(
            Cause::AmendmentConflict,
            message,
            &[
                witness_at,
                ("amendment_seq", seq),
                ("recorded", string(recorded)),
                ("committed", string(committed)),
            ],
        ));
    }
    check_lagging_worktrees(root, work_item_id, Some(&found), runner)
}

// ---------------------------------------------------------------------------
// Worktrees of older releases.
// ---------------------------------------------------------------------------

/// `tuple(int(part) for part in re.split(r"[.\-_]", version))`, or `None` for a version that is
/// not made of `isdigit()` parts. `int()` refuses some digits that `isdigit()` admits, such as `²`.
fn release_key(version: &str) -> Result<Option<Vec<PyInt>>, WorkflowError> {
    let parts: Vec<&str> = version.split(['.', '-', '_']).collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || !part.chars().all(is_digit))
    {
        return Ok(None);
    }
    let key = parts.into_iter().map(|part| {
        let digits = int_of_digits(part).map_err(|text| WorkflowError::builtin("ValueError", text));
        digits.map(|digits| PyInt { neg: false, digits })
    });
    key.collect::<Result<_, _>>().map(Some)
}

/// Whether a version cannot be ordered or is below [`LIFECYCLE_MIN_RELEASE`].
fn release_lags(version: &Value) -> Result<bool, WorkflowError> {
    let Value::Str(version) = version else {
        return Ok(true);
    };
    Ok(match release_key(version)? {
        None => true,
        found => found < release_key(LIFECYCLE_MIN_RELEASE)?,
    })
}

/// `(amendment_history, amendment_base_commit)` of the item in a state document; empty when the
/// document or the item is absent.
fn history_of(raw: Option<&[u8]>, work_item_id: &str, place: &str) -> Res<(Vec<Value>, Value)> {
    let unreadable = |reason: &str| {
        refusal(
            Cause::AmendmentUnreadable,
            format!("the state {place} {reason}"),
            &[("path", string(place))],
        )
    };
    let Some(raw) = raw else {
        return Ok((Vec::new(), Value::None));
    };
    let shape = || unreadable("is not the Workflow's state shape");
    let state = loads_bytes(raw).map_err(|_| shape())?;
    let item = match (&state, state.get("work_items")) {
        (Value::Dict(_), None) => None,
        (_, Some(items @ Value::Dict(_))) => items.get(work_item_id),
        _ => return Err(shape()),
    };
    let item = match item {
        None | Some(Value::None) => return Ok((Vec::new(), Value::None)),
        Some(item @ Value::Dict(_)) => item,
        Some(_) => return Err(unreadable("holds a work item that is not an object")),
    };
    let history = match item.get("amendment_history") {
        Some(history) if history.truthy() => match history {
            Value::List(entries) if entries.iter().all(|e| matches!(e, Value::Dict(_))) => {
                entries.clone()
            }
            _ => {
                return Err(unreadable(
                    "holds an amendment_history that is not a list of objects",
                ))
            }
        },
        _ => Vec::new(),
    };
    let base = item.get("amendment_base_commit").cloned();
    Ok((history, base.unwrap_or(Value::None)))
}

/// One worktree of the repository.
struct Worktree {
    path: String,
    /// `str()` of the version that its `HEAD` records.
    version: String,
    lagging: bool,
}

/// The item's history in one state of a worktree.
struct View<'a> {
    worktree: &'a Worktree,
    /// `working tree` or `HEAD`.
    place: &'static str,
    history: Vec<Value>,
    base: Value,
}

/// The version that a committed installation record names, or `None`.
fn installed_version(record: Option<&[u8]>) -> Value {
    record
        .and_then(|record| loads_bytes(record).ok())
        .and_then(|installed| installed.get("workflow_version").cloned())
        .unwrap_or(Value::None)
}

/// The repository's worktrees whose directory exists.
fn worktrees(root: &Path, runner: &Runner) -> Res<Vec<Worktree>> {
    let paths = match git_refusal(gitrepo::worktree_branches(root, Some(runner)))? {
        Ok(paths) => paths,
        Err(error) => {
            let message = format!(
                "the repository's worktrees cannot be listed ({})",
                error.message
            );
            let cause = Cause::AmendmentUnreadable;
            return Err(ManagedStateRefused::new(cause, message, error.evidence).into());
        }
    };
    let here = py_realpath(root)?;
    let mut present = Vec::new();
    for (path, _) in paths {
        let folder = Path::new(&path);
        if !py_is_dir(folder) {
            continue;
        }
        let record = gitrepo::show(folder, "HEAD", INSTALLATION_RECORD_PATH, Some(runner));
        let record = git_refusal(record)?.unwrap_or(None);
        let version = installed_version(record.as_deref());
        let lagging = py_realpath(folder)? != here && release_lags(&version)?;
        let version = match version {
            Value::Str(text) => text,
            other => other.py_repr()?,
        };
        present.push(Worktree {
            path,
            version,
            lagging,
        });
    }
    Ok(present)
}

/// The state file of a worktree, as it lies there or as its `HEAD` holds it; the text of the
/// failure otherwise.
fn worktree_state(
    path: &Path,
    place: &str,
    runner: &Runner,
) -> Res<Result<Option<Vec<u8>>, String>> {
    if place != "HEAD" {
        let file = py_join(path, Path::new(STATE_PATH));
        return Ok(read(&file)?.map_err(|error| error.text));
    }
    let raw = git_refusal(gitrepo::show(path, "HEAD", STATE_PATH, Some(runner)))?;
    Ok(match raw {
        Err(error) => Err(error.message),
        Ok(Some(raw)) if raw.len() as u64 > MAX_BYTES => Err(FileError::too_large().text),
        Ok(raw) => Ok(raw),
    })
}

/// `(index, request projection, base commit)`, as an element of a Python set.
fn derived(index: usize, held: &Value, base: &Value) -> Result<Value, WorkflowError> {
    let request = request_projection_sha256(held)?;
    if matches!(base, Value::List(_) | Value::Dict(_)) {
        return Err(unhashable("tuple", base.type_name()));
    }
    Ok(Value::List(vec![
        Value::Int(index.to_string()),
        string(request),
        base.clone(),
    ]))
}

/// The Workflow's check of a repository with mixed releases, for the worktrees that a clone cannot
/// see: an unresolved amendment in a lagging worktree that the witness does not record refuses.
/// Recorded is a sequence below the witness's, or the same one with the same request and base.
/// Without a witness, an entry that a worktree which does not lag also holds counts as recorded.
fn check_lagging_worktrees(
    root: &Path,
    work_item_id: &str,
    witness: Option<&Witness>,
    runner: &Runner,
) -> Res<()> {
    let present = worktrees(root, runner)?;
    if !present.iter().any(|worktree| worktree.lagging) {
        return Ok(());
    }
    // A worktree that does not lag matters only for what an absent witness would record.
    let mut views = Vec::new();
    for worktree in present.iter().filter(|w| w.lagging || witness.is_none()) {
        let path = &worktree.path;
        for place in ["working tree", "HEAD"] {
            let raw = worktree_state(Path::new(path), place, runner)?.map_err(|error| {
                refusal(
                    Cause::AmendmentUnreadable,
                    format!("the state of worktree {path} ({place}) cannot be read ({error})"),
                    &[("path", string(path))],
                )
            })?;
            let place_text = format!("of worktree {path} ({place})");
            let (history, base) = history_of(raw.as_deref(), work_item_id, &place_text)?;
            views.push(View {
                worktree,
                place,
                history,
                base,
            });
        }
    }
    let mut derivable = Vec::new();
    if witness.is_none() {
        for view in views.iter().filter(|view| !view.worktree.lagging) {
            for (index, held) in unresolved(&view.history) {
                derivable.push(derived(index, held, &view.base)?);
            }
        }
    }
    for view in views.iter().filter(|view| view.worktree.lagging) {
        check_view(view, work_item_id, witness, &derivable)?;
    }
    Ok(())
}

/// The unresolved entries, counted from 1.
fn unresolved(history: &[Value]) -> impl Iterator<Item = (usize, &Value)> {
    let entries = history.iter().enumerate();
    entries
        .filter(|(_, held)| !is_set(held, "resolved_at_plan_revision"))
        .map(|(index, held)| (index + 1, held))
}

fn check_view(
    view: &View,
    work_item_id: &str,
    witness: Option<&Witness>,
    derivable: &[Value],
) -> Res<()> {
    let Worktree { path, version, .. } = view.worktree;
    let place = view.place;
    for (index, held) in unresolved(&view.history) {
        let known = match witness.filter(|witness| witness.status != "NONE") {
            Some(witness) => is_recorded(witness, index as u64, held, &view.base)?,
            None => false,
        };
        // Python hashes the element also when the set is empty, and a base that is a list raises.
        if known || derivable.contains(&derived(index, held, &view.base)?) {
            continue;
        }
        return Err(refusal(
            Cause::AmendmentLagging,
            format!(
                "worktree {path} (installed Workflow {version}) holds an unresolved amendment \
                 {index} of {work_item_id} in its {place} that the repository's amendment witness \
                 does not record"
            ),
            &[
                ("worktree", string(path)),
                ("installed_version", string(version)),
                ("seq", Value::Int(index.to_string())),
            ],
        ));
    }
    let Some(witness) = witness.filter(|w| place == "HEAD" && w.status == "RESOLVED") else {
        return Ok(());
    };
    let resolved = entry_at(&view.history, witness.seq)
        .filter(|entry| is_set(entry, "resolved_at_plan_revision"));
    let Some(resolved) = resolved else {
        return Ok(());
    };
    let actual = string(resolution_projection_sha256(resolved)?);
    let expected = witness.data.get("resolution_projection_sha256");
    if Some(&actual) == expected {
        return Ok(());
    }
    let seq = witness.seq;
    Err(refusal(
        Cause::AmendmentConflict,
        format!(
            "worktree {path} (installed Workflow {version}) carries a different resolution of \
             amendment {seq} of {work_item_id} in its HEAD than the repository records"
        ),
        &[
            ("worktree", string(path)),
            ("installed_version", string(version)),
            ("amendment_seq", Value::Int(seq.to_string())),
            ("recorded", expected.cloned().unwrap_or(Value::None)),
            ("divergent", actual),
        ],
    ))
}

/// Whether the witness covers the unresolved entry `held`, the `index`th of its history.
fn is_recorded(
    witness: &Witness,
    index: u64,
    held: &Value,
    base: &Value,
) -> Result<bool, WorkflowError> {
    if index != witness.seq {
        return Ok(index < witness.seq);
    }
    let request = string(request_projection_sha256(held)?);
    let recorded = |key: &str| witness.data.get(key).unwrap_or(&Value::None);
    Ok(request == *recorded("request_projection_sha256")
        && *base == *recorded("amendment_base_commit"))
}
