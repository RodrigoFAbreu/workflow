//! The plan-stage pin, its staging generation and the stage baselines of
//! `workflow_fingerprint.py` (port step 2b-ii, D-004): the file IO of the generator-side
//! stage-document binding (`WFR-67`) and of the manual-review baselines, none of it reaching
//! git. Reference: `scripts/workflow_fingerprint.py` of Workflow 2.29.17 on CPython 3.14.
//!
//! Every function names the Python function it ports. Paths are `Path`s as pathlib spells
//! them (`py_join`); the Python behaviours of `os`, `pathlib` and `shutil` they use are in
//! [`crate::pyfmt::os`] and [`crate::pyfmt::shutil`]. JSON is read only through the one reader
//! (D-011). See `docs/FINGERPRINT_IO.md`.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::errors::WorkflowError;
use crate::fingerprint::{owner_executable, validate_staging_token, validate_work_item_id};
use crate::fingerprint_constants as c;
use crate::fingerprint_io::resolve_feedback_dir;
use crate::fingerprint_manifest::assert_stage_completeness;
use crate::ids::IdSource;
use crate::pyfmt::conv::PyInt;
use crate::pyfmt::ops::{py_key, py_sort_by_key, Hashing, PyKey};
use crate::pyfmt::os::{
    exception_repr, mkdir_parents, mkdir_parents_exist_ok, mkdir_plain, oserror, oserror_repr,
    path_text, py_exists, py_is_dir, py_is_file, py_is_symlink, py_join, py_name, py_normalize,
    py_parent, read_bytes, read_text, read_text_replace, rmtree_ignore_errors, scandir_names,
    str_units, walk_scan, write_bytes,
};
use crate::pyfmt::{py_repr_list, py_repr_str, shutil};
use crate::pyjson::loads;

pub type Fallible<T> = Result<T, WorkflowError>;

fn err(class: &str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::new(class, message)
}

fn value_error(message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin("ValueError", message)
}

fn valid_id(work_item_id: &str) -> Fallible<()> {
    validate_work_item_id(&Value::String(work_item_id.to_owned()))
}

fn join_all(base: &Path, parts: &[&str]) -> PathBuf {
    parts
        .iter()
        .fold(py_normalize(base), |acc, p| py_join(&acc, Path::new(p)))
}

/// `Path(repo_root) / ".ai-review" / work_item_id`.
fn item_root(repo_root: &Path, work_item_id: &str) -> PathBuf {
    join_all(repo_root, &[".ai-review", work_item_id])
}

/// What the plan-stage functions read of a `PlanStageMetadata`: the plan document's path, the
/// plan revision (the decoded value) and the protected paths (a `frozenset[str]`: the order of
/// this slice is irrelevant, every use sorts it by code point).
#[derive(Debug, Clone, Copy)]
pub struct PlanStageFields<'a> {
    pub plan_path: &'a str,
    pub plan_revision: &'a Value,
    pub protected_paths: &'a [String],
}

impl PlanStageFields<'_> {
    /// `sorted(metadata.protected_paths)`: `str` order is code point order, which the UTF-8
    /// byte order of a `String` is too.
    fn sorted_protected(&self) -> Vec<&str> {
        let mut paths: Vec<&str> = self.protected_paths.iter().map(String::as_str).collect();
        paths.sort_unstable();
        paths.dedup();
        paths
    }
}

// ---------------------------------------------------------------------------------------------
// The pin
// ---------------------------------------------------------------------------------------------

/// `Path.with_name(name + suffix)` where `name` is the path's own last component.
fn with_name_suffix(path: &Path, suffix: &str) -> Fallible<PathBuf> {
    let path = py_normalize(path);
    if py_name(&path).is_empty() {
        return Err(value_error(format!(
            "PosixPath({}) has an empty name",
            py_repr_str(&path_text(&path))
        )));
    }
    let bytes = path.as_os_str().as_bytes();
    let name = bytes.rsplit(|b| *b == b'/').next().unwrap_or(bytes);
    let mut renamed = name.to_vec();
    renamed.extend_from_slice(suffix.as_bytes());
    Ok(py_join(
        &py_parent(&path),
        Path::new(OsStr::from_bytes(&renamed)),
    ))
}

/// `capture_plan_stage_pin(repo_root, work_item_id, metadata, *, pin_dir=None)`: every protected
/// path copied (`copy2`) into `<pin_dir>.tmp`, which then replaces `pin_dir`. A protected path
/// that is absent, a symlink or not a regular file removes the partial copy and raises
/// `AbsentProtectedPathError`; any other failure leaves it behind.
pub fn capture_plan_stage_pin(
    repo_root: &Path,
    work_item_id: &str,
    metadata: &PlanStageFields,
    pin_dir: Option<&Path>,
) -> Fallible<PathBuf> {
    let pin_dir = match pin_dir {
        Some(p) => py_normalize(p),
        None => pin_dir_for_work_item(repo_root, work_item_id),
    };
    let tmp_pin_dir = with_name_suffix(&pin_dir, ".tmp")?;
    if py_exists(&tmp_pin_dir) {
        shutil::rmtree(&tmp_pin_dir)?;
    }
    mkdir_parents(&tmp_pin_dir)?;
    for rel_path in metadata.sorted_protected() {
        let abs_path = py_join(repo_root, Path::new(rel_path));
        if py_is_symlink(&abs_path) || !py_is_file(&abs_path) {
            rmtree_ignore_errors(&tmp_pin_dir);
            return Err(err("AbsentProtectedPathError", rel_path));
        }
        let dest = py_join(&tmp_pin_dir, Path::new(rel_path));
        mkdir_parents_exist_ok(&py_parent(&dest))?;
        shutil::copy2(&abs_path, &dest)?;
    }
    if py_exists(&pin_dir) {
        shutil::rmtree(&pin_dir)?;
    }
    fs::rename(&tmp_pin_dir, &pin_dir)
        .map_err(|e| oserror(&e, Some(&tmp_pin_dir), Some(&pin_dir)))?;
    Ok(pin_dir)
}

/// `_pin_dir_for_work_item(repo_root, work_item_id)`: `repo_root/.ai-review/<id>/.pin`.
pub fn pin_dir_for_work_item(repo_root: &Path, work_item_id: &str) -> PathBuf {
    join_all(repo_root, &[".ai-review", work_item_id, ".pin"])
}

/// `derive_plan_stage_document(pin_dir, bundle_dir, metadata)`: `bundle_dir/PLAN.md` is the
/// pinned plan document, then `assert_stage_completeness(bundle_dir, "plan", ...)`.
pub fn derive_plan_stage_document(
    pin_dir: &Path,
    bundle_dir: &Path,
    metadata: &PlanStageFields,
) -> Fallible<()> {
    let pinned = py_join(pin_dir, Path::new(metadata.plan_path));
    let pinned_plan_bytes = read_bytes(&pinned).map_err(|f| f.exception(&pinned))?;
    write_bytes(
        &py_join(bundle_dir, Path::new("PLAN.md")),
        &pinned_plan_bytes,
    )?;
    assert_stage_completeness(
        bundle_dir,
        &Value::String("plan".to_owned()),
        Some(metadata.plan_revision),
        None,
    )
}

/// `refresh_files_copy_from_pin(pin_dir, bundle_dir, metadata)`: each protected path that is a
/// file under `bundle_dir/files/` is overwritten with the pinned bytes (read first, so a failing
/// read leaves the copy as it was).
pub fn refresh_files_copy_from_pin(
    pin_dir: &Path,
    bundle_dir: &Path,
    metadata: &PlanStageFields,
) -> Fallible<()> {
    for rel_path in metadata.sorted_protected() {
        let files_copy = py_join(
            &py_join(bundle_dir, Path::new("files")),
            Path::new(rel_path),
        );
        if py_is_file(&files_copy) {
            let pinned = py_join(pin_dir, Path::new(rel_path));
            let bytes = read_bytes(&pinned).map_err(|f| f.exception(&pinned))?;
            write_bytes(&files_copy, &bytes)?;
        }
    }
    Ok(())
}

/// `assert_plan_stage_document_matches_pin(pin_dir, bundle_dir, metadata, archive_extracted_root)`:
/// `PLAN.md`, `files/<plan_path>` (when a file) and the archive's `PLAN.md` all equal the pinned
/// plan document; otherwise `PlanStageDocumentStaleError` listing the ones that differ.
pub fn assert_plan_stage_document_matches_pin(
    pin_dir: &Path,
    bundle_dir: &Path,
    metadata: &PlanStageFields,
    archive_extracted_root: &Path,
) -> Fallible<()> {
    let pinned_path = py_join(pin_dir, Path::new(metadata.plan_path));
    let pinned_bytes = read_bytes(&pinned_path).map_err(|f| f.exception(&pinned_path))?;
    let differs = |path: &Path| -> Fallible<bool> {
        Ok(read_bytes(path).map_err(|f| f.exception(path))? != pinned_bytes)
    };
    let mut mismatches: Vec<String> = Vec::new();

    let plan_md = py_join(bundle_dir, Path::new("PLAN.md"));
    if !py_is_file(&plan_md) || differs(&plan_md)? {
        mismatches.push(path_text(&plan_md));
    }
    let files_copy = py_join(
        &py_join(bundle_dir, Path::new("files")),
        Path::new(metadata.plan_path),
    );
    if py_is_file(&files_copy) && differs(&files_copy)? {
        mismatches.push(path_text(&files_copy));
    }
    let archived_plan_md = py_join(archive_extracted_root, Path::new("PLAN.md"));
    if !py_is_file(&archived_plan_md) || differs(&archived_plan_md)? {
        mismatches.push(path_text(&archived_plan_md));
    }
    if mismatches.is_empty() {
        return Ok(());
    }
    Err(err(
        "PlanStageDocumentStaleError",
        format!(
            "bundle PLAN.md is not byte-identical to the pinned plan_path ({}) snapshot this \
             generation derived it from: {}",
            py_repr_str(metadata.plan_path),
            py_repr_list(&mismatches)
        ),
    ))
}

// ---------------------------------------------------------------------------------------------
// The staging generation
// ---------------------------------------------------------------------------------------------

/// `remove_leftover_plan_stage_staging(repo_root, work_item_id)`: removes every
/// `current.staging-*`, `.pin.staging-*`, `current.old-*` and `.pin.old-*` entry of the item
/// directory in sorted order (a link or a non-directory is unlinked, a directory removed with
/// its tree); returns the names removed. A failure leaves the earlier removals done.
pub fn remove_leftover_plan_stage_staging(
    repo_root: &Path,
    work_item_id: &str,
) -> Fallible<Vec<String>> {
    valid_id(work_item_id)?;
    let item_root = item_root(repo_root, work_item_id);
    let mut removed = Vec::new();
    if !py_is_dir(&item_root) {
        return Ok(removed);
    }
    let mut names: Vec<OsString> = scandir_names(&item_root)?;
    names.sort_by_key(|n| str_units(n.as_bytes()));
    for name in names {
        let leftover = c::_LEFTOVER_STAGING_PREFIXES
            .iter()
            .any(|p| name.as_bytes().starts_with(p.as_bytes()));
        if !leftover {
            continue;
        }
        let entry = py_join(&item_root, Path::new(&name));
        if py_is_symlink(&entry) || !py_is_dir(&entry) {
            fs::remove_file(&entry).map_err(|e| oserror(&e, Some(&entry), None))?;
        } else {
            shutil::rmtree(&entry)?;
        }
        removed.push(path_text(Path::new(&name)));
    }
    Ok(removed)
}

/// The paths of `plan_stage_staging_paths` this slice uses.
struct StagingPaths {
    root: PathBuf,
    bundle_dir: PathBuf,
    archive: PathBuf,
    amendment_diff: PathBuf,
    changes_since_review: PathBuf,
    pin_dir: PathBuf,
}

/// `plan_stage_staging_paths(repo_root, work_item_id, token)` as paths; the token is the string
/// [`validate_staging_token`] accepted.
fn staging_paths(repo_root: &Path, work_item_id: &str, token: &str) -> Fallible<StagingPaths> {
    validate_staging_token(work_item_id, &Value::String(token.to_owned()))?;
    let item_root = item_root(repo_root, work_item_id);
    let root = py_join(&item_root, Path::new(&format!("current.staging-{token}")));
    Ok(StagingPaths {
        bundle_dir: py_join(&root, Path::new("current")),
        archive: py_join(&root, Path::new("review-bundle.tar.gz")),
        amendment_diff: py_join(&root, Path::new("AMENDMENT_DIFF.patch")),
        changes_since_review: py_join(&root, Path::new("CHANGES_SINCE_REVIEW.md")),
        pin_dir: py_join(&item_root, Path::new(&format!(".pin.staging-{token}"))),
        root,
    })
}

/// `discard_plan_stage_staging(repo_root, work_item_id, token)`: removes the staging area and the
/// staging pin when they are directories and not links; idempotent.
pub fn discard_plan_stage_staging(
    repo_root: &Path,
    work_item_id: &str,
    token: &str,
) -> Fallible<()> {
    let paths = staging_paths(repo_root, work_item_id, token)?;
    for path in [&paths.root, &paths.pin_dir] {
        if py_is_dir(path) && !py_is_symlink(path) {
            shutil::rmtree(path)?;
        }
    }
    Ok(())
}

/// `seed_plan_review_inputs(repo_root, work_item_id, bundle_dir)`: each of the four input files
/// is copied byte for byte, with the owner-executable bit as `0o755`/`0o644`, from
/// `plan-inputs/` when present, else from `current/`, else an empty stub (mode untouched).
/// Returns `{file: source}` in file order.
pub fn seed_plan_review_inputs(
    repo_root: &Path,
    work_item_id: &str,
    bundle_dir: &Path,
) -> Fallible<Vec<(String, &'static str)>> {
    valid_id(work_item_id)?;
    let item_root = item_root(repo_root, work_item_id);
    let inputs_dir = py_join(&item_root, Path::new("plan-inputs"));
    let current_dir = py_join(&item_root, Path::new("current"));
    let mut sources = Vec::new();
    for name in c::PLAN_REVIEW_INPUT_FILES {
        let dest = py_join(bundle_dir, Path::new(name));
        let mut seeded = None;
        for (label, source) in [
            ("plan-inputs", py_join(&inputs_dir, Path::new(name))),
            ("current", py_join(&current_dir, Path::new(name))),
        ] {
            if py_is_symlink(&source) || (py_exists(&source) && !py_is_file(&source)) {
                return Err(err(
                    "PlanReviewInputPathError",
                    format!("{} is a symlink or not a regular file", path_text(&source)),
                ));
            }
            if py_is_file(&source) {
                let bytes = read_bytes(&source).map_err(|f| f.exception(&source))?;
                write_bytes(&dest, &bytes)?;
                let mode = fs::metadata(&source)
                    .map_err(|e| oserror(&e, Some(&source), None))?
                    .permissions()
                    .mode();
                let chmod = if owner_executable(i64::from(mode)) {
                    0o755
                } else {
                    0o644
                };
                fs::set_permissions(&dest, fs::Permissions::from_mode(chmod))
                    .map_err(|e| oserror(&e, Some(&dest), None))?;
                seeded = Some(label);
                break;
            }
        }
        match seeded {
            Some(label) => sources.push(((*name).to_owned(), label)),
            None => {
                write_bytes(&dest, b"")?;
                sources.push(((*name).to_owned(), "stub"));
            }
        }
    }
    Ok(sources)
}

/// What a step of [`promote_plan_stage_staging`] failed with.
enum StepFailure {
    Io(io::Error),
    Raised(WorkflowError),
}

impl From<io::Error> for StepFailure {
    fn from(e: io::Error) -> Self {
        StepFailure::Io(e)
    }
}

impl From<WorkflowError> for StepFailure {
    fn from(e: WorkflowError) -> Self {
        StepFailure::Raised(e)
    }
}

/// `_promote_plan_stage_staging(repo_root, work_item_id, token)`: renames a verified staging
/// generation into place, one step at a time: the pin, `current/`, the archive,
/// `AMENDMENT_DIFF.patch` and `CHANGES_SINCE_REVIEW.md` (each removed when this generation wrote
/// none), then the superseded copies and the staging area. An `OSError` of any step is a
/// `PlanStagePromotionError` naming the step; what was renamed stays.
pub fn promote_plan_stage_staging(
    repo_root: &Path,
    work_item_id: &str,
    token: &str,
) -> Fallible<()> {
    let paths = staging_paths(repo_root, work_item_id, token)?;
    let item_root = item_root(repo_root, work_item_id);
    let live_current = py_join(&item_root, Path::new("current"));
    let live_pin = py_join(&item_root, Path::new(".pin"));
    let old_current = py_join(&item_root, Path::new(&format!("current.old-{token}")));
    let old_pin = py_join(&item_root, Path::new(&format!(".pin.old-{token}")));
    let mut step = "start";
    let result = (|| -> Result<(), StepFailure> {
        step = "rename pin";
        if py_is_dir(&paths.pin_dir) {
            if py_exists(&live_pin) {
                fs::rename(&live_pin, &old_pin)?;
            }
            fs::rename(&paths.pin_dir, &live_pin)?;
        }
        step = "rename current/";
        if py_exists(&live_current) {
            fs::rename(&live_current, &old_current)?;
        }
        fs::rename(&paths.bundle_dir, &live_current)?;
        step = "rename archive";
        fs::rename(
            &paths.archive,
            py_join(&item_root, Path::new("review-bundle.tar.gz")),
        )?;
        step = "rename AMENDMENT_DIFF.patch";
        let amendment = py_join(&item_root, Path::new("AMENDMENT_DIFF.patch"));
        if py_is_file(&paths.amendment_diff) {
            fs::rename(&paths.amendment_diff, &amendment)?;
        } else {
            unlink_missing_ok(&amendment)?;
        }
        step = "rename CHANGES_SINCE_REVIEW.md";
        let changes = py_join(&item_root, Path::new(c::CHANGES_SINCE_REVIEW_FILE));
        if py_is_file(&paths.changes_since_review) {
            fs::rename(&paths.changes_since_review, &changes)?;
        } else {
            unlink_missing_ok(&changes)?;
        }
        step = "remove superseded copies";
        for leftover in [&old_current, &old_pin, &paths.root] {
            if py_is_dir(leftover) {
                shutil::rmtree(leftover)?;
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(()),
        Err(failure) => {
            let shown = match &failure {
                StepFailure::Io(e) => oserror_repr(e),
                StepFailure::Raised(e) => exception_repr(e),
            };
            Err(err(
                "PlanStagePromotionError",
                format!(
                    "promoting staged plan-stage generation {token} for {} failed at step {} \
                     ({shown}) -- regenerate; the verifier refuses the partial result",
                    py_repr_str(work_item_id),
                    py_repr_str(step)
                ),
            ))
        }
    }
}

fn unlink_missing_ok(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.raw_os_error() == Some(2) => Ok(()),
        other => other,
    }
}

// ---------------------------------------------------------------------------------------------
// Stage baselines
// ---------------------------------------------------------------------------------------------

/// `_stage_baseline_root(repo_root, work_item_id)`.
fn stage_baseline_root(repo_root: &Path, work_item_id: &str) -> PathBuf {
    join_all(
        repo_root,
        &[".ai-review", work_item_id, c::STAGE_BASELINE_DIR],
    )
}

fn baseline_role_known(role: &str) -> bool {
    matches!(
        role,
        "MANUAL_EXTERNAL_PLAN_REVIEW" | "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"
    )
}

/// `_stage_baseline_role_dir(repo_root, work_item_id, role)`: `ValueError` for an unknown role.
fn stage_baseline_role_dir(repo_root: &Path, work_item_id: &str, role: &str) -> Fallible<PathBuf> {
    if !baseline_role_known(role) {
        return Err(value_error(format!(
            "unknown stage baseline role {}",
            py_repr_str(role)
        )));
    }
    Ok(py_join(
        &stage_baseline_root(repo_root, work_item_id),
        Path::new(role),
    ))
}

/// `remove_stage_baseline(repo_root, work_item_id, role, *, only_state_revision=None)`: removes
/// the role's record (a link is unlinked, a directory removed with its tree), only when it
/// carries exactly `only_state_revision` if one is given. Never fails: every error is swallowed
/// (a partial removal stays partial).
pub fn remove_stage_baseline(
    repo_root: &Path,
    work_item_id: &str,
    role: &str,
    only_state_revision: Option<&PyInt>,
) {
    let _ = (|| -> Fallible<()> {
        let role_dir = stage_baseline_role_dir(repo_root, work_item_id, role)?;
        if !(py_is_symlink(&role_dir) || py_exists(&role_dir)) {
            return Ok(());
        }
        if let Some(only) = only_state_revision {
            if read_stage_baseline_state_revision(&role_dir).as_ref() != Some(only) {
                return Ok(());
            }
        }
        if py_is_symlink(&role_dir) {
            fs::remove_file(&role_dir).map_err(|e| oserror(&e, Some(&role_dir), None))
        } else {
            shutil::rmtree(&role_dir)
        }
    })();
}

/// `_read_stage_baseline_state_revision(role_dir)`: the `state_revision` of `BASELINE.json` when
/// it is an `int` (a `bool` is not), else `None` for anything unreadable or of another shape.
/// A document the reader refuses (a float, a lone surrogate, nesting over 1000: `DIV-FLOAT`,
/// `DIV-LONE-SURROGATE`, `DIV-NESTING`) is `None`, where Python reads it.
pub fn read_stage_baseline_state_revision(role_dir: &Path) -> Option<PyInt> {
    let text = read_text(&py_join(role_dir, Path::new("BASELINE.json"))).ok()?;
    let record = loads(&text).ok()?;
    match record.as_object()?.get("state_revision")? {
        value @ Value::Number(_) => PyInt::from_value(value),
        _ => None,
    }
}

/// A value of the `classification` argument: JSON, or a `dict` whose keys are decoded JSON
/// scalars of any type (a hand-edited declaration can type a key `1`, `true` or `null`),
/// `json.dumps(..., sort_keys=True)`-able exactly as Python does it.
///
/// Temporary stand-in for `pyfmt::ops::PyDict` of PR #261 (the `dict(x)` construction with its
/// exact errors): when that lands, `Dict` should hold a `PyDict` and `Cls::dict` go.
#[derive(Debug, Clone, PartialEq)]
pub enum Cls {
    Json(Value),
    List(Vec<Cls>),
    /// `dict(pairs)`: a repeated key (`True` and `1` are one) keeps the first position and
    /// the last value; the key object is the first one's.
    Dict(Vec<(Value, Cls)>),
}

impl Cls {
    /// A dict from `(key, value)` pairs as `dict(pairs)` builds it; an unhashable key is the
    /// `TypeError` of the construction.
    pub fn dict(pairs: Vec<(Value, Cls)>) -> Fallible<Cls> {
        let mut out: Vec<(Value, Cls)> = Vec::new();
        let mut index: std::collections::HashMap<PyKey, usize> = std::collections::HashMap::new();
        for (key, value) in pairs {
            let k = py_key(&key, Hashing::DictKey)?;
            match index.get(&k) {
                Some(&at) => out[at].1 = value,
                None => {
                    index.insert(k, out.len());
                    out.push((key, value));
                }
            }
        }
        Ok(Cls::Dict(out))
    }
}

/// `json.dumps` of a dict key that is not a `str`: `1` is `"1"`, `True` is `"true"`, `None` is
/// `"null"`; as the quoted, ASCII-escaped text.
fn dumps_key(key: &Value) -> Fallible<Vec<u8>> {
    let text = match key {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(true) => "true".to_owned(),
        Value::Bool(false) => "false".to_owned(),
        Value::Number(_) => {
            let (neg, digits) = crate::pyfmt::py_int(key).ok_or_else(|| {
                WorkflowError::builtin("TypeError", "keys must be str, int, float, bool or None")
            })?;
            format!("{}{digits}", if neg { "-" } else { "" })
        }
        other => {
            return Err(WorkflowError::builtin(
                "TypeError",
                format!(
                    "keys must be str, int, float, bool or None, not {}",
                    crate::pyfmt::py_type_name(other)
                ),
            ))
        }
    };
    crate::fingerprint::canonical_json(&Value::String(text)).map_err(|e| value_error(e.to_string()))
}

/// `json.dumps(value, sort_keys=True, separators=(",", ":"))`: a dict's items are sorted by their
/// original keys (mixed types are Python's `TypeError`), then the keys are written as text.
fn dumps_cls(value: &Cls) -> Fallible<Vec<u8>> {
    match value {
        Cls::Json(v) => {
            crate::fingerprint::canonical_json(v).map_err(|e| value_error(e.to_string()))
        }
        Cls::List(items) => {
            let mut out = vec![b'['];
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                out.extend(dumps_cls(item)?);
            }
            out.push(b']');
            Ok(out)
        }
        Cls::Dict(pairs) => {
            let keyed: Vec<(Value, &Cls)> = pairs.iter().map(|(k, v)| (k.clone(), v)).collect();
            let mut out = vec![b'{'];
            for (i, (key, v)) in py_sort_by_key(keyed)?.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                out.extend(dumps_key(&key)?);
                out.push(b':');
                out.extend(dumps_cls(v)?);
            }
            out.push(b'}');
            Ok(out)
        }
    }
}

/// The arguments of `record_stage_baseline` after the repository and the work item.
#[derive(Debug, Clone, Copy)]
pub struct StageBaseline<'a> {
    pub stage: &'a str,
    pub role: &'a str,
    pub verdict: &'a str,
    pub review_content_id: &'a str,
    pub bundle_id: Option<&'a str>,
    /// The revision as the caller passed it (an `int`, any JSON value is written as given).
    pub revision: &'a Value,
    pub reviewed_implementation_head: Option<&'a str>,
    pub classification: &'a Cls,
    pub verdict_text: &'a str,
    pub now: &'a str,
    pub state_revision: &'a PyInt,
}

/// `record_stage_baseline(repo_root, work_item_id, *, stage, role, verdict, ...)`: records the
/// manual stage's baseline and returns whether it did. The role's record is removed first, a
/// sibling directory staged and renamed into place; a record with a higher `state_revision` is
/// left alone (`false`, no warning). Its own errors are caught: one `warning:` line on
/// `stderr`, the role's record removed, `false`. `ids` is the `uuid.uuid4().hex` seam (D-005).
pub fn record_stage_baseline(
    repo_root: &Path,
    work_item_id: &str,
    baseline: &StageBaseline,
    ids: &dyn IdSource,
    stderr: &mut dyn Write,
) -> bool {
    let mut staging: Option<PathBuf> = None;
    let outcome = record_inner(repo_root, work_item_id, baseline, ids, &mut staging);
    let recorded = match outcome {
        Ok(recorded) => recorded,
        Err(exc) => {
            let _ = writeln!(
                stderr,
                "warning: stage baseline not recorded ({}: {})",
                exc.class(),
                exc.message()
            );
            remove_stage_baseline(repo_root, work_item_id, baseline.role, None);
            false
        }
    };
    if let Some(staging) = staging {
        rmtree_ignore_errors(&staging);
    }
    recorded
}

fn record_inner(
    repo_root: &Path,
    work_item_id: &str,
    b: &StageBaseline,
    ids: &dyn IdSource,
    staging: &mut Option<PathBuf>,
) -> Fallible<bool> {
    valid_id(work_item_id)?;
    let stage_role = match b.stage {
        "plan" => Some("MANUAL_EXTERNAL_PLAN_REVIEW"),
        "implementation" => Some("MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"),
        _ => None,
    };
    if stage_role != Some(b.role) {
        return Err(value_error(format!(
            "stage {} has no baseline role {}",
            py_repr_str(b.stage),
            py_repr_str(b.role)
        )));
    }
    if !c::_STAGE_BASELINE_VERDICTS.contains(&b.verdict) {
        return Err(value_error(format!(
            "a {} verdict records no baseline",
            py_repr_str(b.verdict)
        )));
    }
    let role_dir = stage_baseline_role_dir(repo_root, work_item_id, b.role)?;
    let existing = if py_is_dir(&role_dir) {
        read_stage_baseline_state_revision(&role_dir)
    } else {
        None
    };
    if existing.as_ref().is_some_and(|e| e > b.state_revision) {
        return Ok(false);
    }
    remove_stage_baseline(repo_root, work_item_id, b.role, None);
    if py_is_symlink(&role_dir) || py_exists(&role_dir) {
        return Err(WorkflowError::builtin(
            "OSError",
            format!("{} could not be removed", path_text(&role_dir)),
        ));
    }
    let root = stage_baseline_root(repo_root, work_item_id);
    mkdir_parents_exist_ok(&root)?;
    let staged = py_join(
        &root,
        Path::new(&format!(".{}.staging-{}", b.role, ids.next_hex())),
    );
    *staging = Some(staged.clone());
    mkdir_plain(&staged)?;
    let opt = |s: Option<&str>| s.map_or(Value::Null, |s| Value::String(s.to_owned()));
    let mut record: Vec<(&str, Cls)> = vec![
        ("schema_version", Cls::Json(Value::from(1))),
        ("state_revision", Cls::Json(b.state_revision.to_value())),
        ("work_item_id", Cls::Json(work_item_id.into())),
        ("role", Cls::Json(b.role.into())),
        ("verdict", Cls::Json(b.verdict.into())),
        ("review_content_id", Cls::Json(b.review_content_id.into())),
        ("bundle_id", Cls::Json(opt(b.bundle_id))),
        ("revision", Cls::Json(b.revision.clone())),
        (
            "reviewed_implementation_head",
            Cls::Json(opt(b.reviewed_implementation_head)),
        ),
        ("classification", b.classification.clone()),
        ("recorded_at", Cls::Json(b.now.into())),
    ];
    // `json.dumps(record, sort_keys=True)`: the keys of the record are all `str`
    record.sort_by(|x, y| x.0.cmp(y.0));
    let mut body = Vec::new();
    body.push(b'{');
    for (i, (key, value)) in record.iter().enumerate() {
        if i > 0 {
            body.push(b',');
        }
        body.extend(dumps_key(&Value::String((*key).to_owned()))?);
        body.push(b':');
        body.extend(dumps_cls(value)?);
    }
    body.push(b'}');
    body.push(b'\n');
    write_bytes(&py_join(&staged, Path::new("BASELINE.json")), &body)?;
    crate::pyfmt::os::write_text(&py_join(&staged, Path::new("VERDICT.md")), b.verdict_text)?;
    if b.stage == "plan" {
        let pin = pin_dir_for_work_item(repo_root, work_item_id);
        for file in pin_files(&pin)? {
            let dest = py_join(&py_join(&staged, Path::new("pin")), &file.rel);
            mkdir_parents_exist_ok(&py_parent(&dest))?;
            shutil::copy2(&file.source, &dest)?;
        }
        if !py_is_dir(&py_join(&staged, Path::new("pin"))) {
            return Err(value_error("the item's .pin holds no files"));
        }
    }
    fs::rename(&staged, &role_dir).map_err(|e| oserror(&e, Some(&staged), Some(&role_dir)))?;
    *staging = None;
    Ok(true)
}

// ---------------------------------------------------------------------------------------------
// Reviewer-aid helpers
// ---------------------------------------------------------------------------------------------

/// `_previous_findings_text(repo_root, work_item_id, previous_id)`: the text of
/// `<feedback_dir>/REVIEW_FEEDBACK.md`, trailing newlines removed, when its header states
/// `previous_id` as its `review_content_id`; else `"not available"`.
pub fn previous_findings_text(
    repo_root: &Path,
    work_item_id: &str,
    previous_id: Option<&str>,
) -> Fallible<String> {
    let Some(previous_id) = previous_id else {
        return Ok(c::_CHANGES_NOT_AVAILABLE.to_owned());
    };
    let path = py_join(
        &py_join(repo_root, &resolve_feedback_dir(repo_root, work_item_id)?),
        Path::new("REVIEW_FEEDBACK.md"),
    );
    if py_is_symlink(&path) || !py_is_file(&path) {
        return Ok(c::_CHANGES_NOT_AVAILABLE.to_owned());
    }
    let content = read_text_replace(&path).map_err(|f| f.exception(&path))?;
    if crate::feedback::parse_feedback_review_content_id(&content).as_deref() != Some(previous_id) {
        return Ok(c::_CHANGES_NOT_AVAILABLE.to_owned());
    }
    Ok(content.trim_end_matches('\n').to_owned())
}

/// One file of a plan-stage pin: its path relative to the pin (`as_posix()` of the key) and the
/// path of the entry itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinFile {
    pub rel: PathBuf,
    pub source: PathBuf,
}

/// `_pin_files(pin_dir)`: every file of a plan-stage pin in `os.walk` order (top down, each
/// directory in listing order: its links first checked, then its files, then its
/// subdirectories). A missing directory, a symlink or a non-regular entry is a `ValueError`; a
/// directory that cannot be listed is skipped.
pub fn pin_files(pin_dir: &Path) -> Fallible<Vec<PinFile>> {
    if py_is_symlink(pin_dir) || !py_is_dir(pin_dir) {
        return Err(value_error(format!(
            "{} is not a pin directory",
            path_text(pin_dir)
        )));
    }
    let mut files = Vec::new();
    let mut stack = vec![(py_normalize(pin_dir), PathBuf::new())];
    while let Some((top, rel)) = stack.pop() {
        let Some((dirnames, filenames)) = walk_scan(&top) else {
            continue;
        };
        for name in &dirnames {
            let path = py_join(&top, Path::new(name));
            if py_is_symlink(&path) {
                return Err(value_error(format!(
                    "{} is a symlink inside a pin",
                    path_text(&path)
                )));
            }
        }
        for name in &filenames {
            let entry = py_join(&top, Path::new(name));
            if py_is_symlink(&entry) || !py_is_file(&entry) {
                return Err(value_error(format!(
                    "{} is not a regular file inside a pin",
                    path_text(&entry)
                )));
            }
            files.push(PinFile {
                rel: rel.join(name),
                source: entry,
            });
        }
        for name in dirnames.iter().rev() {
            let path = py_join(&top, Path::new(name));
            if !py_is_symlink(&path) {
                stack.push((path, rel.join(name)));
            }
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SequenceIds;
    use serde_json::json;

    fn scratch(tag: &str) -> crate::testdir::TestDir {
        crate::testdir::TestDir::new(&format!("fpst-{tag}"))
    }

    fn put(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    fn fields<'a>(paths: &'a [String], revision: &'a Value) -> PlanStageFields<'a> {
        PlanStageFields {
            plan_path: "docs/plan.md",
            plan_revision: revision,
            protected_paths: paths,
        }
    }

    #[test]
    fn a_pin_replaces_the_old_one_and_keeps_the_bytes() {
        let root = scratch("pin");
        put(&root, "docs/plan.md", "plan");
        put(&root, "docs/other.md", "other");
        put(&root, ".ai-review/wi/.pin/stale", "old");
        let paths = vec!["docs/plan.md".to_owned(), "docs/other.md".to_owned()];
        let rev = json!(1);
        let pin = capture_plan_stage_pin(&root, "wi", &fields(&paths, &rev), None).unwrap();
        assert_eq!(pin.as_os_str(), root.join(".ai-review/wi/.pin").as_os_str());
        assert_eq!(fs::read(pin.join("docs/plan.md")).unwrap(), b"plan");
        assert!(!pin.join("stale").exists());
        assert!(!root.join(".ai-review/wi/.pin.tmp").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_absent_protected_path_removes_the_partial_pin() {
        let root = scratch("absent");
        put(&root, "a", "a");
        let paths = vec!["a".to_owned(), "b".to_owned()];
        let rev = json!(1);
        let e = capture_plan_stage_pin(&root, "wi", &fields(&paths, &rev), None).unwrap_err();
        assert_eq!(e.class(), "AbsentProtectedPathError");
        assert_eq!(e.message(), "b");
        assert!(!root.join(".ai-review/wi/.pin.tmp").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_empty_pin_dir_name_is_a_value_error() {
        let root = scratch("emptyname");
        let paths: Vec<String> = Vec::new();
        let rev = json!(1);
        let e = capture_plan_stage_pin(&root, "wi", &fields(&paths, &rev), Some(Path::new(".")))
            .unwrap_err();
        assert_eq!(e.class(), "ValueError");
        assert_eq!(e.message(), "PosixPath('.') has an empty name");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_promotion_failure_names_its_step_and_keeps_what_was_renamed() {
        let root = scratch("promote");
        let token = "0123456789abcdef0123456789abcdef";
        put(
            &root,
            &format!(".ai-review/wi/.pin.staging-{token}/docs/plan.md"),
            "new",
        );
        put(&root, ".ai-review/wi/.pin/docs/plan.md", "old");
        // no staged current/: the second step fails after the pin was renamed
        let e = promote_plan_stage_staging(&root, "wi", token).unwrap_err();
        assert_eq!(e.class(), "PlanStagePromotionError");
        assert_eq!(
            e.message(),
            format!(
                "promoting staged plan-stage generation {token} for 'wi' failed at step \
                 'rename current/' (FileNotFoundError(2, 'No such file or directory')) -- \
                 regenerate; the verifier refuses the partial result"
            )
        );
        assert_eq!(
            fs::read(root.join(".ai-review/wi/.pin/docs/plan.md")).unwrap(),
            b"new"
        );
        assert_eq!(
            fs::read(root.join(format!(".ai-review/wi/.pin.old-{token}/docs/plan.md"))).unwrap(),
            b"old"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_leftover_sweep_lists_in_code_point_order() {
        let root = scratch("leftover");
        for name in [
            "current.old-b",
            "current.old-B",
            ".pin.old-a",
            "current",
            "keep",
        ] {
            put(&root, &format!(".ai-review/wi/{name}/x"), "x");
        }
        std::os::unix::fs::symlink("nowhere", root.join(".ai-review/wi/current.staging-l"))
            .unwrap();
        let removed = remove_leftover_plan_stage_staging(&root, "wi").unwrap();
        assert_eq!(
            removed,
            vec![
                ".pin.old-a",
                "current.old-B",
                "current.old-b",
                "current.staging-l"
            ]
        );
        assert!(root.join(".ai-review/wi/current/x").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_baseline_of_a_higher_revision_is_left_alone_and_a_failure_warns() {
        let root = scratch("baseline");
        let classification = Cls::Json(
            json!({"protected_paths": ["p"], "excluded_paths": [], "excluded_prefixes": []}),
        );
        let revision = json!(2);
        let state = PyInt::from_i64(7);
        let base = StageBaseline {
            stage: "implementation",
            role: "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
            verdict: "APPROVE",
            review_content_id: &"a".repeat(64),
            bundle_id: None,
            revision: &revision,
            reviewed_implementation_head: None,
            classification: &classification,
            verdict_text: "ok\n",
            now: "2026-01-01T00:00:00Z",
            state_revision: &state,
        };
        let ids = SequenceIds::new();
        let mut warn = Vec::new();
        assert!(record_stage_baseline(&root, "wi", &base, &ids, &mut warn));
        assert!(warn.is_empty());
        let dir = root.join(".ai-review/wi/review-baselines/MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW");
        assert_eq!(fs::read(dir.join("VERDICT.md")).unwrap(), b"ok\n");
        let lower = PyInt::from_i64(3);
        let older = StageBaseline {
            state_revision: &lower,
            ..base
        };
        assert!(!record_stage_baseline(&root, "wi", &older, &ids, &mut warn));
        assert!(warn.is_empty(), "a newer record is not an error");
        let plan = StageBaseline {
            stage: "plan",
            ..base
        };
        assert!(!record_stage_baseline(&root, "wi", &plan, &ids, &mut warn));
        assert_eq!(
            String::from_utf8(warn).unwrap(),
            "warning: stage baseline not recorded (ValueError: stage 'plan' has no baseline role \
             'MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW')\n"
        );
        assert!(!dir.exists(), "the failure path removes the role's record");
        let _ = fs::remove_dir_all(&root);
    }

    /// Expected texts generated with CPython 3.14: `json.dumps(d, sort_keys=True, separators=(",", ":"))`.
    #[test]
    fn dict_keys_sort_by_their_own_type_and_print_as_text() {
        let d = |pairs: Vec<(Value, Value)>| {
            Cls::dict(pairs.into_iter().map(|(k, v)| (k, Cls::Json(v))).collect()).unwrap()
        };
        let ok = |c: &Cls| String::from_utf8(dumps_cls(c).unwrap()).unwrap();
        assert_eq!(
            ok(&d(vec![(json!(10), json!(1)), (json!(9), json!(2))])),
            r#"{"9":2,"10":1}"#
        );
        assert_eq!(
            ok(&d(vec![
                (json!(true), json!("t")),
                (json!(false), json!("f")),
                (json!(2), json!(0))
            ])),
            r#"{"false":"f","true":"t","2":0}"#
        );
        // True and 1 are one key: the first key object, the last value
        assert_eq!(
            ok(&d(vec![(json!(1), json!("a")), (json!(true), json!("b"))])),
            r#"{"1":"b"}"#
        );
        assert_eq!(
            ok(&d(vec![(json!(false), json!("a")), (json!(0), json!("b"))])),
            r#"{"false":"b"}"#
        );
        assert_eq!(ok(&d(vec![(json!(null), json!(1))])), r#"{"null":1}"#);
        for (a, b, text) in [
            (json!(1), json!("x"), "'str' and 'int'"),
            (json!(null), json!("x"), "'str' and 'NoneType'"),
            (json!(null), json!(1), "'int' and 'NoneType'"),
        ] {
            let e = dumps_cls(&d(vec![(a, json!(0)), (b, json!(0))])).unwrap_err();
            assert_eq!(e.class(), "TypeError");
            assert_eq!(
                e.message(),
                format!("'<' not supported between instances of {text}")
            );
        }
        let e = Cls::dict(vec![(json!([1]), Cls::Json(json!(0)))]).unwrap_err();
        assert_eq!(
            e.message(),
            "cannot use 'list' as a dict key (unhashable type: 'list')"
        );
    }

    /// The process umask, from `/proc/self/status` (`None` where there is none).
    fn umask() -> Option<u32> {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        let line = status.lines().find_map(|l| l.strip_prefix("Umask:"))?;
        u32::from_str_radix(line.trim(), 8).ok()
    }

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    /// The harness snapshot pins only the executable bit: the permission bits these functions
    /// set are pinned here (created files `0o666`, directories `0o777`, both less the umask;
    /// copies keep the source's bits; seeded inputs are `0o755` or `0o644`).
    #[test]
    fn the_modes_these_functions_set() {
        let Some(mask) = umask() else { return };
        let (file, dir) = (0o666 & !mask, 0o777 & !mask);
        let root = scratch("modes");
        put(&root, "docs/plan.md", "# Plan (Revision 3)\n");
        fs::set_permissions(root.join("docs/plan.md"), fs::Permissions::from_mode(0o640)).unwrap();
        put(&root, "docs/other.md", "o");
        fs::set_permissions(
            root.join("docs/other.md"),
            fs::Permissions::from_mode(0o750),
        )
        .unwrap();
        let paths = vec!["docs/plan.md".to_owned(), "docs/other.md".to_owned()];
        let rev = json!(3);
        let md = fields(&paths, &rev);
        let pin = capture_plan_stage_pin(&root, "wi", &md, None).unwrap();
        assert_eq!(mode_of(&pin), dir);
        assert_eq!(mode_of(&pin.join("docs")), dir);
        assert_eq!(
            mode_of(&pin.join("docs/plan.md")),
            0o640,
            "copystat keeps the source bits"
        );
        assert_eq!(mode_of(&pin.join("docs/other.md")), 0o750);
        // derive: PLAN.md is created with the umask mode
        fs::create_dir_all(root.join("bd")).unwrap();
        derive_plan_stage_document(&pin, &root.join("bd"), &md).unwrap();
        assert_eq!(mode_of(&root.join("bd/PLAN.md")), file);
        // seed: a plain source is 0o644, an owner-executable one 0o755, a stub keeps the umask mode
        put(&root, ".ai-review/wi/plan-inputs/REVIEW_REQUEST.md", "r");
        put(&root, ".ai-review/wi/plan-inputs/TEST_RESULTS.md", "t");
        fs::set_permissions(
            root.join(".ai-review/wi/plan-inputs/TEST_RESULTS.md"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        seed_plan_review_inputs(&root, "wi", &root.join("bd")).unwrap();
        assert_eq!(mode_of(&root.join("bd/REVIEW_REQUEST.md")), 0o644);
        assert_eq!(mode_of(&root.join("bd/TEST_RESULTS.md")), 0o755);
        assert_eq!(mode_of(&root.join("bd/CONTEXT_FILES.txt")), file);
        // record: the role directory, its files and the copied pin
        let classification = Cls::Json(json!({}));
        let (revision, state) = (json!(1), PyInt::from_i64(1));
        let base = StageBaseline {
            stage: "plan",
            role: "MANUAL_EXTERNAL_PLAN_REVIEW",
            verdict: "APPROVE",
            review_content_id: "a",
            bundle_id: None,
            revision: &revision,
            reviewed_implementation_head: None,
            classification: &classification,
            verdict_text: "v",
            now: "n",
            state_revision: &state,
        };
        let mut warn = Vec::new();
        assert!(
            record_stage_baseline(
                &root,
                "wi",
                &base,
                &crate::ids::SequenceIds::new(),
                &mut warn
            ),
            "{}",
            String::from_utf8_lossy(&warn)
        );
        let rd = root.join(".ai-review/wi/review-baselines/MANUAL_EXTERNAL_PLAN_REVIEW");
        assert_eq!(mode_of(&rd), dir);
        assert_eq!(mode_of(&rd.join("BASELINE.json")), file);
        assert_eq!(mode_of(&rd.join("VERDICT.md")), file);
        assert_eq!(mode_of(&rd.join("pin")), dir);
        assert_eq!(mode_of(&rd.join("pin/docs/plan.md")), 0o640);
        assert_eq!(mode_of(&root.join(".ai-review/wi/review-baselines")), dir);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_pin_walk_refuses_links_and_lists_files_in_order() {
        let root = scratch("pinfiles");
        put(&root, "pin/a/b", "b");
        put(&root, "pin/c", "c");
        let files = pin_files(&root.join("pin")).unwrap();
        let mut rels: Vec<String> = files.iter().map(|f| path_text(&f.rel)).collect();
        rels.sort();
        assert_eq!(rels, vec!["a/b", "c"]);
        std::os::unix::fs::symlink("c", root.join("pin/l")).unwrap();
        let e = pin_files(&root.join("pin")).unwrap_err();
        assert_eq!(e.class(), "ValueError");
        assert!(
            e.message()
                .ends_with("/pin/l is not a regular file inside a pin"),
            "{e}"
        );
        let e = pin_files(&root.join("pin/c")).unwrap_err();
        assert!(
            e.message().ends_with("/pin/c is not a pin directory"),
            "{e}"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
