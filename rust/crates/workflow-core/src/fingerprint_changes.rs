//! The reviewer's changes file and the stage baseline reader of `workflow_fingerprint.py` (slice
//! FG2): `write_changes_since_review` and the two stage builders it runs, the plan-pin and
//! implementation diffs, `read_stage_baseline` and its checked body, and the pin-sourced plan-stage
//! manifest and `review_content_id` (`_snapshot_pin` and the two `*_from_pin` functions; the third
//! of the trio, `refresh_files_copy_from_pin`, was ported with the pin in step 2b-ii).
//!
//! Every function names the Python function it ports (`scripts/workflow_fingerprint.py` of Workflow
//! 2.29.22 on CPython 3.14). Git runs through the 4a seam ([`crate::git`]) with the argv, the
//! environment, the working directory and the call order of the Python; the file system is read
//! the way pathlib reads it ([`crate::pyfmt::os`]); every JSON file is read through the one reader
//! (D-011). Callees that earlier steps ported are reused, never re-ported. See
//! `docs/protocol/fg2.md`.
//!
//! The three `except Exception` of the Python (the baseline reader's fallback, a section's own
//! failure, the whole file's failure) turn every Python exception into their value, but let a
//! refusal of the port's domain through ([`Error::is_parity_domain_refusal`]): Python raised
//! nothing there, so the port fails closed instead of answering for a value it did not read.

use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::errors::WorkflowError;
use crate::fingerprint::{
    artifacts_path_for_work_item, canonical_json, render_changes_since_review,
    stage_baseline_known_to_state, validate_work_item_id, validate_work_item_type, ChangesSection,
};
use crate::fingerprint_constants as c;
use crate::fingerprint_git::{
    builtin, classify_implementation_mapping,
    compute_review_content_id_implementation_stage_at_commit,
    load_implementation_stage_classification, load_workflow_state_work_items, loads_value,
    ImplementationClassification, R,
};
use crate::fingerprint_manifest::{
    read_manifest_binding_fields, read_manifest_identifiers, read_plan_stage_manifest_fields,
};
use crate::fingerprint_staging::{pin_files, previous_findings_text};
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_fingerprint::{
    core_file_mode_enabled, pinned_git_diff, read_bytes_at_source, resolve_base_value,
};
use crate::git_transitions_5c::discover_bundle_generation_record_commits;
use crate::pure_state::verifier::git_blob_sha1;
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::{py_get, py_iter, py_sorted, py_subscript, PyDict};
use crate::pyfmt::os::{
    path_text, py_is_dir, py_is_file, py_is_symlink, py_join, py_normalize, py_parent, py_realpath,
    read_bytes, read_text, read_text_replace, unlink_missing_ok, write_bytes, ReadTextFail,
};
use crate::pyfmt::setorder::{frozenset_of, OrderedSet};
use crate::pyfmt::{is_space, py_eq, py_repr_value, py_str_value, py_truthy, py_type_name};
use crate::pyjson::loads;
use crate::temp::{SystemTempRoot, TempRoot};
use crate::wferr::{os_error_for_path, Error};

const STATE_REL: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
const PLAN_ROLE: &str = "MANUAL_EXTERNAL_PLAN_REVIEW";
const IMPLEMENTATION_ROLE: &str = "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW";
const PLAN_ROLES: [&str; 2] = ["LOCAL_MODEL_PLAN_REVIEW", PLAN_ROLE];
const IMPLEMENTATION_ROLES: [&str; 2] = ["LOCAL_MODEL_IMPLEMENTATION_REVIEW", IMPLEMENTATION_ROLE];
/// `_SECTION_NO_RECORD`.
pub const SECTION_NO_RECORD: &str = "no previous review of this stage is recorded";
/// `_SECTION_UNIDENTIFIABLE`.
pub const SECTION_UNIDENTIFIABLE: &str = "the previous round cannot be identified";
/// `_STAGE_BASELINE_KEYS`, sorted.
const BASELINE_KEYS: [&str; 11] = [
    "bundle_id",
    "classification",
    "recorded_at",
    "revision",
    "review_content_id",
    "reviewed_implementation_head",
    "role",
    "schema_version",
    "state_revision",
    "verdict",
    "work_item_id",
];
const PLAN_CLASSIFICATION_KEYS: [&str; 3] =
    ["excluded_paths", "excluded_prefixes", "protected_paths"];
const IMPLEMENTATION_CLASSIFICATION_KEYS: [&str; 4] = [
    "protected_paths",
    "protected_prefixes",
    "excluded_paths",
    "excluded_prefixes",
];

fn value_error(message: impl Into<String>) -> Error {
    builtin("ValueError", message)
}

/// `x or {}` then `x.get(key)`: a falsy value reads as `{}`, a truthy non-dict is
/// `AttributeError`.
fn get_or_empty<'a>(x: Option<&'a Value>, key: &str) -> R<Option<&'a Value>> {
    match x {
        Some(v) if py_truthy(v) => Ok(py_get(v, key)?),
        _ => Ok(None),
    }
}

/// `isinstance(v, int) and not isinstance(v, bool)`: the sign and digits of an `int`.
fn plain_int(v: &Value) -> Option<(bool, String)> {
    match v {
        Value::Number(_) => crate::pyfmt::py_int(v),
        _ => None,
    }
}

fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `Path.read_text()` with its failures as the exceptions Python raises.
fn read_str(path: &Path) -> R<String> {
    read_text(path).map_err(|f| match f {
        ReadTextFail::Os(f) => Error::Workflow(f.exception(path)),
        ReadTextFail::Decode(e) => builtin("UnicodeDecodeError", e.to_string()),
    })
}

// ---------------------------------------------------------------------------------------------
// The pin-sourced plan-stage manifest and review_content_id
// ---------------------------------------------------------------------------------------------

/// `{"exists", "mode", "blob"}`.
fn snapshot(exists: bool, mode: Option<&str>, blob: Option<String>) -> Value {
    let mut m = Map::new();
    m.insert("exists".into(), Value::Bool(exists));
    m.insert(
        "mode".into(),
        mode.map_or(Value::Null, |s| Value::String(s.into())),
    );
    m.insert("blob".into(), blob.map_or(Value::Null, Value::String));
    Value::Object(m)
}

/// `_snapshot_pin(repo_root, pin_dir, rel_path)` (workflow_fingerprint.py:2662): the pinned copy
/// of one path. Anything `is_file()` denies (absent, a directory, a dangling link) is
/// `exists: false`; a link to a file is read through. The mode is `100755` only when git honours
/// the executable bit (asked of git first) and the owner-execute bit is set; the blob is
/// computed here, never by git. `rel_path` is any decoded value: `pin_dir / rel_path` is a
/// `TypeError` for anything but a `str`.
pub fn snapshot_pin(
    git: &dyn GitRunner,
    repo_root: &Path,
    pin_dir: &Path,
    rel_path: &Value,
) -> R<Value> {
    let Value::String(rel) = rel_path else {
        return Err(builtin(
            "TypeError",
            format!(
                "unsupported operand type(s) for /: 'PosixPath' and '{}'",
                py_type_name(rel_path)
            ),
        ));
    };
    let abs_path = py_join(pin_dir, Path::new(rel));
    if !py_is_file(&abs_path) {
        return Ok(snapshot(false, None, None));
    }
    let executable = core_file_mode_enabled(git, repo_root)? && {
        let meta = std::fs::metadata(py_normalize(&abs_path))
            .map_err(|e| os_error_for_path(&e, &path_text(&abs_path)))?;
        meta.mode() & 0o100 != 0
    };
    let mode = if executable { "100755" } else { "100644" };
    let data = read_bytes(&abs_path).map_err(|f| Error::Workflow(f.exception(&abs_path)))?;
    Ok(snapshot(true, Some(mode), Some(git_blob_sha1(&data))))
}

/// `compute_review_content_manifest_plan_stage_from_pin(repo_root, pin_dir, protected)`
/// (workflow_fingerprint.py:2678): one `{path, exists, mode, blob}` entry per protected path, in
/// `sorted()` order, read from the pin; a path the pin lacks is `AbsentProtectedPathError`.
pub fn compute_review_content_manifest_plan_stage_from_pin(
    git: &dyn GitRunner,
    repo_root: &Path,
    pin_dir: &Path,
    protected: &OrderedSet,
) -> R<Vec<Value>> {
    let mut manifest = Vec::new();
    for path in py_sorted(&protected.order())? {
        let entry = snapshot_pin(git, repo_root, pin_dir, &path)?;
        if entry.get("exists") != Some(&Value::Bool(true)) {
            // `_snapshot_pin` raised for anything but a `str`
            return Err(Error::workflow(
                "AbsentProtectedPathError",
                py_str_value(&path),
            ));
        }
        let mut item = Map::new();
        item.insert("path".into(), path);
        if let Value::Object(fields) = entry {
            item.extend(fields);
        }
        manifest.push(Value::Object(item));
    }
    Ok(manifest)
}

/// The plan-stage classification a `*_from_pin` call takes: `frozenset(protected)` and the two
/// read-only dicts, unvalidated (any hashable member or key).
#[derive(Debug, Clone)]
pub struct PinClassification {
    pub protected: OrderedSet,
    pub excluded_paths: PyDict,
    pub excluded_prefixes: PyDict,
}

/// `compute_review_content_id_plan_stage_from_pin(repo_root, pin_dir, base, work_item_type,
/// work_item_id, plan_revision, protected, excluded_paths, excluded_prefixes)`
/// (workflow_fingerprint.py:2694): the digest and projection of the plan stage as the pin holds
/// it. The id and the type are validated first, then `base` resolved, then the manifest read
/// (no classification of changed paths and no work-item naming of its errors), then the three
/// lists sorted.
#[allow(clippy::too_many_arguments)]
pub fn compute_review_content_id_plan_stage_from_pin(
    git: &dyn GitRunner,
    repo_root: &Path,
    pin_dir: &Path,
    base: &Value,
    work_item_type: &Value,
    work_item_id: &Value,
    plan_revision: &Value,
    class: &PinClassification,
) -> R<(String, Value)> {
    validate_work_item_id(work_item_id)?;
    validate_work_item_type(work_item_type)?;
    let base_full = resolve_base_value(git, repo_root, base)?;
    let manifest = compute_review_content_manifest_plan_stage_from_pin(
        git,
        repo_root,
        pin_dir,
        &class.protected,
    )?;
    let mut projection = Map::new();
    projection.insert("stage".into(), "plan".into());
    projection.insert("work_item_type".into(), work_item_type.clone());
    projection.insert("work_item_id".into(), work_item_id.clone());
    projection.insert("plan_revision".into(), plan_revision.clone());
    projection.insert("base_commit".into(), Value::String(base_full));
    projection.insert("reviewed_implementation_head".into(), Value::Null);
    projection.insert("review_content_manifest".into(), Value::Array(manifest));
    projection.insert(
        "protected_paths".into(),
        Value::Array(py_sorted(&class.protected.order())?),
    );
    projection.insert(
        "excluded_paths".into(),
        Value::Array(py_sorted(&class.excluded_paths.keys())?),
    );
    projection.insert(
        "excluded_prefixes".into(),
        Value::Array(py_sorted(&class.excluded_prefixes.keys())?),
    );
    let projection = Value::Object(projection);
    let bytes = canonical_json(&projection)
        .map_err(|e| Error::Workflow(WorkflowError::from_json_error(&e)))?;
    Ok((sha256_hex(&bytes), projection))
}

// ---------------------------------------------------------------------------------------------
// The stage baseline reader
// ---------------------------------------------------------------------------------------------

/// What `read_stage_baseline` returns: the record (a dict with exactly `_STAGE_BASELINE_KEYS`),
/// plus `verdict_text` and `pin_dir` (the copied pin at the plan stage, else `None`).
#[derive(Debug, Clone, PartialEq)]
pub struct StageBaseline {
    pub record: Map<String, Value>,
    pub verdict_text: String,
    pub pin_dir: Option<PathBuf>,
}

impl StageBaseline {
    fn field(&self, key: &str) -> &Value {
        self.record.get(key).expect("the key set was checked")
    }
}

/// `Path(repo_root) / ".ai-review" / work_item_id / "review-baselines"`.
fn baseline_root(repo_root: &Path, work_item_id: &str) -> PathBuf {
    [".ai-review", work_item_id, c::STAGE_BASELINE_DIR]
        .iter()
        .fold(py_normalize(repo_root), |acc, p| {
            py_join(&acc, Path::new(p))
        })
}

/// `dict(record, verdict_text=..., pin_dir=...)`'s view of the keys a caller reads.
fn header_field<'a>(header: &'a [(&'static str, Option<String>)], key: &str) -> Option<&'a str> {
    header
        .iter()
        .find(|(k, _)| *k == key)
        .and_then(|(_, v)| v.as_deref())
}

/// `_read_stage_baseline_checked(repo_root, work_item_id, role)` (workflow_fingerprint.py:3411):
/// the role's record, verified against itself, its `VERDICT.md`, the repository (the plan pin's
/// recomputed `review_content_id`, or the implementation head's ancestry and recomputed id) and
/// the item's state; the first inconsistency raises. An unknown role is the `StopIteration` of
/// the role lookup.
pub fn read_stage_baseline_checked(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    role: &str,
) -> R<StageBaseline> {
    let stage = match role {
        PLAN_ROLE => "plan",
        IMPLEMENTATION_ROLE => "implementation",
        _ => return Err(builtin("StopIteration", "")),
    };
    let root = baseline_root(repo_root, work_item_id);
    let role_dir = py_join(&root, Path::new(role));
    for directory in [py_parent(&root), root.clone(), role_dir.clone()] {
        if py_is_symlink(&directory) || !py_is_dir(&directory) {
            return Err(value_error(format!(
                "{} is not a directory",
                path_text(&directory)
            )));
        }
    }
    let record_path = py_join(&role_dir, Path::new("BASELINE.json"));
    let verdict_path = py_join(&role_dir, Path::new("VERDICT.md"));
    for path in [&record_path, &verdict_path] {
        if py_is_symlink(path) || !py_is_file(path) {
            return Err(value_error(format!(
                "{} is not a regular file",
                path_text(path)
            )));
        }
    }
    let record = loads(&read_str(&record_path)?)?;
    let record = match record {
        Value::Object(m)
            if m.len() == BASELINE_KEYS.len()
                && BASELINE_KEYS.iter().all(|k| m.contains_key(*k)) =>
        {
            m
        }
        _ => return Err(value_error("the record's key set is wrong")),
    };
    let field = |key: &str| record.get(key).expect("the key set was checked");
    if !py_eq(field("schema_version"), &Value::from(1))
        || !py_eq(field("work_item_id"), &Value::String(work_item_id.into()))
        || !py_eq(field("role"), &Value::String(role.into()))
    {
        return Err(value_error("the record names another item, role or schema"));
    }
    let verdict = field("verdict");
    if !["REVISE", "APPROVE"]
        .iter()
        .any(|v| py_eq(verdict, &Value::String((*v).into())))
    {
        return Err(value_error(
            "the record's verdict is neither REVISE nor APPROVE",
        ));
    }
    for key in ["state_revision", "revision"] {
        match plain_int(field(key)) {
            Some((false, digits)) if digits != "0" => {}
            _ => {
                return Err(value_error(format!(
                    "the record's {key} is not a positive integer"
                )))
            }
        }
    }
    let review_content_id = match field("review_content_id") {
        Value::String(s) if is_hex(s, 64) => s.clone(),
        _ => return Err(value_error("the record's review_content_id is not 64 hex")),
    };
    if !matches!(field("bundle_id"), Value::Null | Value::String(_)) {
        return Err(value_error(
            "the record's bundle_id is neither a string nor null",
        ));
    }
    if !field("recorded_at").is_string() {
        return Err(value_error("the record's recorded_at is not a string"));
    }
    let classification = match field("classification") {
        Value::Object(m) => {
            let keys: &[&str] = if stage == "plan" {
                &PLAN_CLASSIFICATION_KEYS
            } else {
                &IMPLEMENTATION_CLASSIFICATION_KEYS
            };
            if m.len() != keys.len() || !keys.iter().all(|k| m.contains_key(*k)) {
                return Err(value_error("the record's classification key set is wrong"));
            }
            m
        }
        _ => return Err(value_error("the record's classification key set is wrong")),
    };
    let head = field("reviewed_implementation_head");
    if stage == "plan" {
        if !head.is_null() {
            return Err(value_error("a plan baseline names no implementation head"));
        }
    } else if !matches!(head, Value::String(h) if is_hex(h, 40)) {
        return Err(value_error(
            "the record's reviewed_implementation_head is not 40 hex",
        ));
    }

    let verdict_text = read_str(&verdict_path)?;
    let header = crate::feedback::parse_review_feedback_header(&verdict_text);
    let named = header_field(&header, "work_item");
    let verdict_str = verdict.as_str().expect("the verdict is REVISE or APPROVE");
    if named.is_some_and(|w| w != work_item_id)
        || header_field(&header, "reviewer_role") != Some(role)
        || header_field(&header, "status") != Some(verdict_str)
        || header_field(&header, "review_content_id") != Some(review_content_id.as_str())
    {
        return Err(value_error("VERDICT.md disagrees with the record"));
    }

    let (work_items, _active) = load_workflow_state_work_items(git, repo_root, None)?;
    let work_item = match py_get(&work_items, work_item_id)? {
        Some(w @ Value::Object(_)) => w.clone(),
        _ => return Err(value_error("the work item is unknown")),
    };
    let base = py_subscript(&work_item, "base_commit")?;
    let work_item_type = py_subscript(&work_item, "work_item_type")?;
    let id_value = Value::String(work_item_id.to_owned());
    let mut pin_dir = None;
    let recomputed = if stage == "plan" {
        let dir = py_join(&role_dir, Path::new("pin"));
        pin_files(&dir)?;
        let class = PinClassification {
            protected: frozenset_of(&classification["protected_paths"])?,
            excluded_paths: PyDict::of(&classification["excluded_paths"])?,
            excluded_prefixes: PyDict::of(&classification["excluded_prefixes"])?,
        };
        let (digest, _) = compute_review_content_id_plan_stage_from_pin(
            git,
            repo_root,
            &dir,
            base,
            work_item_type,
            &id_value,
            field("revision"),
            &class,
        )?;
        pin_dir = Some(dir);
        digest
    } else {
        let head = head.as_str().expect("checked: 40 hex");
        run_text(
            git,
            &["git", "merge-base", "--is-ancestor", head, "HEAD"],
            repo_root,
            GitEnv::Inherit,
        )?;
        let class = ImplementationClassification {
            protected_paths: PyDict::of(&classification["protected_paths"])?,
            protected_prefixes: PyDict::of(&classification["protected_prefixes"])?,
            excluded_paths: PyDict::of(&classification["excluded_paths"])?,
            excluded_prefixes: PyDict::of(&classification["excluded_prefixes"])?,
        };
        let Some(type_text) = work_item_type.as_str() else {
            // the at-commit function validates the id, then the type
            validate_work_item_id(&id_value)?;
            validate_work_item_type(work_item_type)?;
            unreachable!("a non-str type is refused")
        };
        compute_review_content_id_implementation_stage_at_commit(
            git,
            repo_root,
            base,
            &Value::String(head.to_owned()),
            type_text,
            work_item_id,
            &class,
        )?
        .0
    };
    if recomputed != review_content_id {
        return Err(value_error(
            "the recorded content no longer recomputes to the recorded review_content_id",
        ));
    }
    let record_value = Value::Object(record.clone());
    if !stage_baseline_known_to_state(&work_item, stage, &record_value)? {
        return Err(value_error(
            "the item's state does not know the recorded round",
        ));
    }
    Ok(StageBaseline {
        record,
        verdict_text,
        pin_dir,
    })
}

/// `read_stage_baseline(repo_root, work_item_id, role)` (workflow_fingerprint.py:3486): the
/// checked record, or `None` for anything missing, malformed or inconsistent (every Python
/// exception). A refusal of the port's domain is raised, not turned into `None`.
pub fn read_stage_baseline(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    role: &str,
) -> R<Option<StageBaseline>> {
    if validate_work_item_id(work_item_id).is_err() {
        return Ok(None);
    }
    let id = work_item_id.as_str().expect("a valid id is a str");
    match read_stage_baseline_checked(git, repo_root, id, role) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.is_parity_domain_refusal() => Err(e),
        Err(_) => Ok(None),
    }
}

// ---------------------------------------------------------------------------------------------
// The two diffs
// ---------------------------------------------------------------------------------------------

/// A pin file's key, `entry.relative_to(pin_dir).as_posix()`, as text. A name that is not UTF-8 is
/// refused (D-007, `DIV-FG2-PIN-NONUTF8`): Python diffs it, but the git seam carries `str`
/// arguments only, and no Workflow command writes such a name into a pin (the pinned paths are
/// JSON strings).
fn pin_key(rel: &Path) -> R<String> {
    let bytes = rel.as_os_str().as_bytes();
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok(s.to_owned()),
        Err(_) => Err(Error::Workflow(WorkflowError::domain_refusal(
            "D-007",
            format!(
                "the pin file name {} is not UTF-8: outside the port's domain (D-007)",
                crate::pyfmt::py_repr_bytes(bytes)
            ),
        ))),
    }
}

/// `_plan_pin_diff(old_pin_dir, new_pin_dir)` (workflow_fingerprint.py:3608): one pinned
/// `git diff --no-index` per file of either pin (sorted by code point), the old side through a
/// link `a` and the new through `b` in a scratch directory, with empty prefixes; a file one side
/// lacks is `/dev/null` there. Each pin is walked first (`_pin_files`: a missing directory, a link
/// or a non-regular entry refuses).
pub fn plan_pin_diff(git: &dyn GitRunner, old_pin_dir: &Path, new_pin_dir: &Path) -> R<Vec<u8>> {
    let old_files = pin_files(old_pin_dir)?;
    let new_files = pin_files(new_pin_dir)?;
    let mut old_keys = Vec::new();
    for f in &old_files {
        old_keys.push(pin_key(&f.rel)?);
    }
    let mut new_keys = Vec::new();
    for f in &new_files {
        new_keys.push(pin_key(&f.rel)?);
    }
    let tmp = SystemTempRoot
        .make_dir("tmp")
        .map_err(|e| Error::Workflow(crate::pyfmt::os::oserror(&e, None, None)))?;
    let result = (|| -> R<Vec<u8>> {
        for (side, dir) in [("a", old_pin_dir), ("b", new_pin_dir)] {
            let target = py_realpath(dir)?;
            let link = tmp.join(side);
            std::os::unix::fs::symlink(&target, &link).map_err(|e| {
                Error::Workflow(crate::pyfmt::os::oserror(&e, Some(&target), Some(&link)))
            })?;
        }
        let mut rels: Vec<&String> = old_keys.iter().chain(new_keys.iter()).collect();
        rels.sort();
        rels.dedup();
        let mut diff = Vec::new();
        for rel in rels {
            let left = if old_keys.contains(rel) {
                format!("a/{rel}")
            } else {
                "/dev/null".to_owned()
            };
            let right = if new_keys.contains(rel) {
                format!("b/{rel}")
            } else {
                "/dev/null".to_owned()
            };
            diff.extend(pinned_git_diff(
                git,
                &["--no-index", "--", &left, &right],
                &tmp,
                ("", ""),
            )?);
        }
        Ok(diff)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// `_implementation_diff(repo_root, old_head, old_sets, new_sets)` (workflow_fingerprint.py:3682):
/// the pinned diff from `old_head` to the working tree of the changed tracked paths that either
/// classification calls protected (a path neither classifies is skipped; any other error of the
/// classifier raises); empty when there is none.
pub fn implementation_diff(
    git: &dyn GitRunner,
    repo_root: &Path,
    old_head: &str,
    old_sets: &ImplementationClassification,
    new_sets: &ImplementationClassification,
) -> R<Vec<u8>> {
    let changed = run_text(
        git,
        &[
            "git",
            "-c",
            "core.quotepath=off",
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            old_head,
        ],
        repo_root,
        GitEnv::Inherit,
    )?;
    let mut protected: Vec<&str> = Vec::new();
    for path in changed.split('\0').filter(|p| !p.is_empty()) {
        for sets in [old_sets, new_sets] {
            match classify_implementation_mapping(path, sets) {
                Ok("protected") => {
                    if !protected.contains(&path) {
                        protected.push(path);
                    }
                }
                Ok(_) => {}
                Err(Error::Workflow(e)) if e.class() == "UnclassifiedPathError" => {}
                Err(e) => return Err(e),
            }
        }
    }
    if protected.is_empty() {
        return Ok(Vec::new());
    }
    protected.sort_unstable();
    let mut args = vec![old_head, "--"];
    args.extend(protected);
    pinned_git_diff(git, &args, repo_root, ("a/", "b/"))
}

// ---------------------------------------------------------------------------------------------
// The sections and the two stages
// ---------------------------------------------------------------------------------------------

/// What one section builder answers: a basis, or the `_NoSectionBasis` reason it raised.
#[derive(Debug, Clone)]
pub enum Built {
    Basis(ChangesSection),
    NoBasis(&'static str),
}

/// `_collect_sections(stage, builders)` (workflow_fingerprint.py:3572): each role's builder run
/// on its own, in the stage's role order: a `_NoSectionBasis` is that section's reason, any other
/// exception is "the previous round cannot be identified" plus one warning line on `warn`. A
/// refusal of the port's domain is raised.
pub fn collect_sections(
    roles: [&str; 2],
    builders: &mut [&mut dyn FnMut() -> R<Built>; 2],
    warn: &mut dyn Write,
) -> R<Vec<(String, ChangesSection)>> {
    let mut sections = Vec::new();
    for (role, builder) in roles.iter().zip(builders.iter_mut()) {
        let section = match builder() {
            Ok(Built::Basis(s)) => s,
            Ok(Built::NoBasis(reason)) => ChangesSection::Unavailable(reason.to_owned()),
            Err(e) if e.is_parity_domain_refusal() => return Err(e),
            Err(e) => {
                let _ = writeln!(
                    warn,
                    "warning: {} {role} section not written ({}: {})",
                    c::CHANGES_SINCE_REVIEW_FILE,
                    e.class_name(),
                    e.message()
                );
                ChangesSection::Unavailable(SECTION_UNIDENTIFIABLE.to_owned())
            }
        };
        sections.push(((*role).to_owned(), section));
    }
    Ok(sections)
}

/// `str(x) if x is not None else None` for the revision lines.
fn revision_text(v: &Value) -> Option<String> {
    (!v.is_null()).then(|| py_str_value(v))
}

/// `_CHANGES_PREAMBLE_ID_RE.search(data.decode("utf-8", errors="replace"))`: the first line that is
/// exactly `review_content_id: <64 hex>`. The decode cannot join a line break into a replaced
/// sequence, so the lines of the bytes are the lines of the text.
fn preamble_id(data: &[u8]) -> Option<&str> {
    data.split(|b| *b == b'\n').find_map(|line| {
        let hex = line.strip_prefix(b"review_content_id: ")?;
        let hex = std::str::from_utf8(hex).ok()?;
        is_hex(hex, 64).then_some(hex)
    })
}

/// The union `_consumed_plan_review_content_ids_of(repo_root, work_item_id)` reads: the durable
/// `consumed_plan_review_content_ids` list (its `str` members) and the `plan_review_binding`
/// slot's consumed id. Ported here for `_plan_stage_changes`, its one caller in this slice.
fn consumed_plan_review_content_ids_of(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<Vec<String>> {
    let (work_items, _active) = load_workflow_state_work_items(git, repo_root, None)?;
    let work_item = py_get(&work_items, work_item_id)?;
    let mut ids = Vec::new();
    if let Some(list) = get_or_empty(work_item, "consumed_plan_review_content_ids")? {
        if py_truthy(list) {
            for v in py_iter(list)? {
                if let Value::String(s) = v {
                    ids.push(s);
                }
            }
        }
    }
    if let Some(Value::Object(binding)) = get_or_empty(work_item, "plan_review_binding")? {
        if let Some(Value::Object(consumed)) = binding.get("consumed") {
            if let Some(Value::String(id)) = consumed.get("review_content_id") {
                ids.push(id.clone());
            }
        }
    }
    Ok(ids)
}

fn field_str<'a>(fields: &'a Value, key: &str) -> &'a Value {
    fields.get(key).unwrap_or(&Value::Null)
}

/// `_plan_stage_changes(repo_root, work_item_id, out_path, outgoing_bundle_dir,
/// outgoing_pin_dir, staging_pin_dir)` (workflow_fingerprint.py:3623): the plan stage's changes
/// file, or `None` when the new manifest is not this item's plan stage with an id, when an
/// unchanged regeneration has no live file naming this content, or when neither section has a
/// basis.
#[allow(clippy::too_many_arguments)]
pub fn plan_stage_changes(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    out_path: &Path,
    outgoing_bundle_dir: &Path,
    outgoing_pin_dir: &Path,
    staging_pin_dir: &Path,
    warn: &mut dyn Write,
) -> R<Option<Vec<u8>>> {
    let new_manifest = py_join(
        &py_join(&py_parent(out_path), Path::new("current")),
        Path::new("MANIFEST.md"),
    );
    let new_fields = read_plan_stage_manifest_fields(&new_manifest)?;
    let id_value = Value::String(work_item_id.to_owned());
    let current_id = field_str(&new_fields, "review_content_id").clone();
    if !py_eq(field_str(&new_fields, "stage"), &Value::from("plan"))
        || !py_eq(field_str(&new_fields, "work_item_id"), &id_value)
        || !py_truthy(&current_id)
    {
        return Ok(None);
    }
    let current_id = current_id
        .as_str()
        .expect("a manifest id is a str")
        .to_owned();
    let old_manifest = py_join(outgoing_bundle_dir, Path::new("MANIFEST.md"));
    let old_fields = read_plan_stage_manifest_fields(&old_manifest)?;
    let previous_id = field_str(&old_fields, "review_content_id").clone();
    let old_is_this_plan = py_eq(field_str(&old_fields, "stage"), &Value::from("plan"))
        && py_eq(field_str(&old_fields, "work_item_id"), &id_value);
    if previous_id.as_str() == Some(current_id.as_str()) && old_is_this_plan {
        let live = py_join(
            &py_parent(outgoing_bundle_dir),
            Path::new(c::CHANGES_SINCE_REVIEW_FILE),
        );
        if py_is_symlink(&live) || !py_is_file(&live) {
            return Ok(None);
        }
        let data = read_bytes(&live).map_err(|f| Error::Workflow(f.exception(&live)))?;
        let names_this = preamble_id(&data) == Some(current_id.as_str());
        return Ok(names_this.then_some(data));
    }

    let mut local = || -> R<Built> {
        if !py_is_file(&old_manifest) {
            return Ok(Built::NoBasis(SECTION_NO_RECORD));
        }
        if !old_is_this_plan || !py_truthy(&previous_id) {
            return Ok(Built::NoBasis(SECTION_UNIDENTIFIABLE));
        }
        let previous = previous_id.as_str().expect("a manifest id is a str");
        if !consumed_plan_review_content_ids_of(git, repo_root, work_item_id)?
            .iter()
            .any(|id| id == previous)
        {
            return Ok(Built::NoBasis(SECTION_NO_RECORD));
        }
        let findings = previous_findings_text(repo_root, work_item_id, Some(previous))?;
        let diff = plan_pin_diff(git, outgoing_pin_dir, staging_pin_dir)?;
        Ok(Built::Basis(ChangesSection::Basis {
            previous_id: Some(previous.to_owned()),
            previous_revision: revision_text(field_str(&old_fields, "plan_revision")),
            extra_lines: Vec::new(),
            findings,
            diff,
        }))
    };
    let mut manual = || -> R<Built> {
        let Some(baseline) = read_stage_baseline(git, repo_root, &id_value, PLAN_ROLE)? else {
            return Ok(Built::NoBasis(SECTION_NO_RECORD));
        };
        let previous = baseline
            .field("review_content_id")
            .as_str()
            .expect("checked: 64 hex");
        // Equal ids: the round is identified and nothing changed since it, but the section still
        // reads "cannot be identified" (REVIEW_PROTOCOL.md says so; no third reason).
        if previous == current_id {
            return Ok(Built::NoBasis(SECTION_UNIDENTIFIABLE));
        }
        let pin = baseline.pin_dir.clone().expect("a plan baseline has a pin");
        Ok(Built::Basis(ChangesSection::Basis {
            previous_id: Some(previous.to_owned()),
            previous_revision: revision_text(baseline.field("revision")),
            extra_lines: Vec::new(),
            findings: baseline.verdict_text.trim_end_matches('\n').to_owned(),
            diff: plan_pin_diff(git, &pin, staging_pin_dir)?,
        }))
    };
    let sections = collect_sections(PLAN_ROLES, &mut [&mut local, &mut manual], warn)?;
    if sections
        .iter()
        .all(|(_, s)| matches!(s, ChangesSection::Unavailable(_)))
    {
        return Ok(None);
    }
    Ok(Some(render_changes_since_review(
        work_item_id,
        "plan",
        &current_id,
        revision_text(field_str(&new_fields, "plan_revision")).as_deref(),
        &sections,
    )))
}

/// `^<label>(\S+)$` / `^<label>([0-9a-f]{40})$`, the first line (`re.MULTILINE` search).
fn first_line_value<'t>(
    text: &'t str,
    label: &str,
    accept: impl Fn(&str) -> bool,
) -> Option<&'t str> {
    text.split('\n')
        .find_map(|l| l.strip_prefix(label).filter(|r| accept(r)))
}

/// `_implementation_stage_changes(repo_root, work_item_id, out_path, outgoing_bundle_dir)`
/// (workflow_fingerprint.py:3699): the implementation stage's changes file, or `None` when the new
/// manifest states no `review_content_id` or neither section has a basis.
pub fn implementation_stage_changes(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    out_path: &Path,
    outgoing_bundle_dir: &Path,
    warn: &mut dyn Write,
) -> R<Option<Vec<u8>>> {
    let (work_items, _active) = load_workflow_state_work_items(git, repo_root, None)?;
    let work_item = py_get(&work_items, work_item_id)?.cloned();
    let revision = get_or_empty(work_item.as_ref(), "implementation_revision")?
        .cloned()
        .unwrap_or(Value::Null);
    let new_manifest = py_join(
        &py_join(&py_parent(out_path), Path::new("current")),
        Path::new("MANIFEST.md"),
    );
    let new_fields = read_manifest_identifiers(&new_manifest)?;
    let current_id = match new_fields.iter().find(|(k, _)| k == "review_content_id") {
        Some((_, v)) if !v.is_empty() => v.clone(),
        _ => return Ok(None),
    };
    let artifacts_path = artifacts_path_for_work_item(work_item_id)?;
    let new_sets = load_implementation_stage_classification(git, repo_root, &artifacts_path, None)?;
    let id_value = Value::String(work_item_id.to_owned());

    let mut local = || -> R<Built> {
        let previous_revision = match plain_int(&revision) {
            Some((false, digits)) if digits.len() > 1 || digits.as_str() >= "2" => {
                decrement(&digits)
            }
            _ => return Ok(Built::NoBasis(SECTION_NO_RECORD)),
        };
        // `work_item` is a dict here: `.get` succeeded on it, and a falsy one has no revision
        let item = work_item.as_ref().expect("an item with a revision");
        let base = py_subscript(item, "base_commit")?;
        let records = discover_bundle_generation_record_commits(
            git,
            repo_root,
            &id_value,
            &py_str_value(base),
            "HEAD",
        )?;
        let key = format!("{work_item_id}/{previous_revision}");
        let Some((_, record_commit)) = records.iter().find(|(k, _)| *k == key) else {
            return Ok(Built::NoBasis(SECTION_UNIDENTIFIABLE));
        };
        let old_state = loads_value(&read_bytes_at_source(
            git,
            repo_root,
            STATE_REL,
            Some(record_commit),
        )?)?;
        let old_head = py_subscript(
            py_subscript(py_subscript(&old_state, "work_items")?, work_item_id)?,
            "reviewed_implementation_head",
        )?;
        let old_head = match old_head {
            Value::String(h) if is_hex(h, 40) => h.clone(),
            _ => return Ok(Built::NoBasis(SECTION_UNIDENTIFIABLE)),
        };
        let old_sets = load_implementation_stage_classification(
            git,
            repo_root,
            &artifacts_path,
            Some(&old_head),
        )?;
        let diff = implementation_diff(git, repo_root, &old_head, &old_sets, &new_sets)?;
        let mut previous_id = None;
        let old_manifest = py_join(outgoing_bundle_dir, Path::new("MANIFEST.md"));
        if py_is_file(&old_manifest) {
            let text = read_text_replace(&old_manifest)
                .map_err(|f| Error::Workflow(f.exception(&old_manifest)))?;
            let stage = first_line_value(&text, "stage: ", |r| {
                !r.is_empty() && !r.chars().any(is_space)
            });
            let head = first_line_value(&text, "reviewed_implementation_head: ", |r| is_hex(r, 40));
            if stage == Some("implementation")
                && read_manifest_binding_fields(&old_manifest)?.0.as_deref() == Some(work_item_id)
                && head == Some(old_head.as_str())
            {
                previous_id = read_manifest_identifiers(&old_manifest)?
                    .into_iter()
                    .find(|(k, _)| k == "review_content_id")
                    .map(|(_, v)| v);
            }
        }
        let findings = previous_findings_text(repo_root, work_item_id, previous_id.as_deref())?;
        Ok(Built::Basis(ChangesSection::Basis {
            previous_id,
            previous_revision: Some(previous_revision),
            extra_lines: vec![format!("previous_reviewed_implementation_head: {old_head}")],
            findings,
            diff,
        }))
    };
    let mut manual = || -> R<Built> {
        let Some(baseline) = read_stage_baseline(git, repo_root, &id_value, IMPLEMENTATION_ROLE)?
        else {
            return Ok(Built::NoBasis(SECTION_NO_RECORD));
        };
        let previous = baseline
            .field("review_content_id")
            .as_str()
            .expect("checked: 64 hex");
        // Equal ids: the round is identified and nothing changed since it, but the section still
        // reads "cannot be identified" (REVIEW_PROTOCOL.md says so; no third reason).
        if previous == current_id {
            return Ok(Built::NoBasis(SECTION_UNIDENTIFIABLE));
        }
        let old_head = baseline
            .field("reviewed_implementation_head")
            .as_str()
            .expect("checked: 40 hex")
            .to_owned();
        let classification = baseline.field("classification");
        let old_sets = ImplementationClassification {
            protected_paths: PyDict::of(&classification["protected_paths"])?,
            protected_prefixes: PyDict::of(&classification["protected_prefixes"])?,
            excluded_paths: PyDict::of(&classification["excluded_paths"])?,
            excluded_prefixes: PyDict::of(&classification["excluded_prefixes"])?,
        };
        Ok(Built::Basis(ChangesSection::Basis {
            previous_id: Some(previous.to_owned()),
            previous_revision: revision_text(baseline.field("revision")),
            extra_lines: vec![format!("previous_reviewed_implementation_head: {old_head}")],
            findings: baseline.verdict_text.trim_end_matches('\n').to_owned(),
            diff: implementation_diff(git, repo_root, &old_head, &old_sets, &new_sets)?,
        }))
    };
    let sections = collect_sections(IMPLEMENTATION_ROLES, &mut [&mut local, &mut manual], warn)?;
    if sections
        .iter()
        .all(|(_, s)| matches!(s, ChangesSection::Unavailable(_)))
    {
        return Ok(None);
    }
    Ok(Some(render_changes_since_review(
        work_item_id,
        "implementation",
        &current_id,
        revision_text(&revision).as_deref(),
        &sections,
    )))
}

/// `n - 1` of a positive decimal integer's digits (n >= 1).
fn decrement(digits: &str) -> String {
    let mut out: Vec<u8> = digits.bytes().collect();
    let mut i = out.len();
    while i > 0 {
        i -= 1;
        if out[i] == b'0' {
            out[i] = b'9';
        } else {
            out[i] -= 1;
            break;
        }
    }
    let text = String::from_utf8(out).expect("ASCII digits");
    let trimmed = text.trim_start_matches('0');
    if trimmed.is_empty() {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// The directories `write_changes_since_review` takes by keyword: `Path(outgoing_bundle_dir)`,
/// and for the plan stage `Path(outgoing_pin_dir)` and `Path(staging_pin_dir)`; each may be `None`
/// (a `TypeError` of `Path(None)`, inside the function's `try`).
#[derive(Debug, Clone, Copy)]
pub struct ChangesDirs<'a> {
    pub outgoing_bundle_dir: Option<&'a Path>,
    pub outgoing_pin_dir: Option<&'a Path>,
    pub staging_pin_dir: Option<&'a Path>,
}

/// `Path(None)`.
fn path_of_none() -> Error {
    builtin(
        "TypeError",
        "argument should be a str or an os.PathLike object where __fspath__ returns a str, not 'NoneType'",
    )
}

/// `write_changes_since_review(repo_root, work_item_id, stage, out_path, *, outgoing_bundle_dir,
/// outgoing_pin_dir=None, staging_pin_dir=None)` (workflow_fingerprint.py:3775): writes the changes
/// file at `out_path` and answers `True`, or removes `out_path` and answers `False` when there is
/// nothing to write. Any failure of the stage removes `out_path`, writes one warning line on
/// `warn` and answers `False`; a failure to remove or to write `out_path` itself is raised, as is a
/// refusal of the port's domain. `stage` is any decoded value (`"plan"` or `"implementation"`, else
/// a `ValueError` naming its `repr`).
#[allow(clippy::too_many_arguments)]
pub fn write_changes_since_review(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    stage: &Value,
    out_path: &Path,
    dirs: ChangesDirs<'_>,
    warn: &mut dyn Write,
) -> R<bool> {
    let built = match stage.as_str() {
        Some("plan") => (|| {
            let bundle = dirs.outgoing_bundle_dir.ok_or_else(path_of_none)?;
            let outgoing = dirs.outgoing_pin_dir.ok_or_else(path_of_none)?;
            let staging = dirs.staging_pin_dir.ok_or_else(path_of_none)?;
            plan_stage_changes(
                git,
                repo_root,
                work_item_id,
                out_path,
                bundle,
                outgoing,
                staging,
                warn,
            )
        })(),
        Some("implementation") => (|| {
            let bundle = dirs.outgoing_bundle_dir.ok_or_else(path_of_none)?;
            implementation_stage_changes(git, repo_root, work_item_id, out_path, bundle, warn)
        })(),
        _ => Err(value_error(format!(
            "unknown stage {}",
            py_repr_value(stage)
        ))),
    };
    match built {
        Err(e) if e.is_parity_domain_refusal() => Err(e),
        Err(e) => {
            unlink_missing_ok(out_path)?;
            let _ = writeln!(
                warn,
                "warning: {} not written ({}: {})",
                c::CHANGES_SINCE_REVIEW_FILE,
                e.class_name(),
                e.message()
            );
            Ok(false)
        }
        Ok(None) => {
            unlink_missing_ok(out_path)?;
            Ok(false)
        }
        Ok(Some(content)) => {
            write_bytes(out_path, &content)?;
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrement_borrows_and_trims() {
        assert_eq!(decrement("2"), "1");
        assert_eq!(decrement("10"), "9");
        assert_eq!(decrement("100"), "99");
        assert_eq!(decrement("1"), "0");
        assert_eq!(
            decrement("100000000000000000000000"),
            "99999999999999999999999"
        );
    }

    #[test]
    fn the_preamble_id_is_the_first_exact_line() {
        let id = "a".repeat(64);
        let other = "b".repeat(64);
        let text = format!("x\nreview_content_id: {id} \nreview_content_id: {other}\n");
        assert_eq!(preamble_id(text.as_bytes()), Some(other.as_str()));
        let text = format!("review_content_id: {id}\r\n");
        assert_eq!(preamble_id(text.as_bytes()), None, "no \\r before $");
        let mut bytes = b"\xff\n".to_vec();
        bytes.extend_from_slice(format!("review_content_id: {id}").as_bytes());
        assert_eq!(preamble_id(&bytes), Some(id.as_str()));
        assert_eq!(
            preamble_id(format!(" review_content_id: {id}").as_bytes()),
            None
        );
    }

    #[test]
    fn a_section_failure_warns_and_a_domain_refusal_is_raised() {
        let mut warn = Vec::new();
        let mut ok = || Ok(Built::NoBasis(SECTION_NO_RECORD));
        let mut bad = || Err(builtin("KeyError", "'base_commit'"));
        let sections =
            collect_sections(IMPLEMENTATION_ROLES, &mut [&mut ok, &mut bad], &mut warn).unwrap();
        assert_eq!(
            String::from_utf8(warn).unwrap(),
            "warning: CHANGES_SINCE_REVIEW.md MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW section not \
             written (KeyError: 'base_commit')\n"
        );
        assert!(
            matches!(&sections[1].1, ChangesSection::Unavailable(r) if r == SECTION_UNIDENTIFIABLE)
        );
        let mut refused = || {
            Err(Error::Workflow(WorkflowError::domain_refusal(
                "D-007", "a float",
            )))
        };
        let mut ok = || Ok(Built::NoBasis(SECTION_NO_RECORD));
        let mut warn = Vec::new();
        let e = collect_sections(PLAN_ROLES, &mut [&mut refused, &mut ok], &mut warn).unwrap_err();
        assert!(e.is_parity_domain_refusal());
        assert!(warn.is_empty());
    }

    #[test]
    fn a_non_str_prefix_is_a_type_error_only_when_reached() {
        use serde_json::json;
        let dict = |v: Value| PyDict::of(&v).unwrap();
        let class = |protected_prefixes: Value| ImplementationClassification {
            protected_paths: dict(json!({"a.py": 1})),
            protected_prefixes: dict(protected_prefixes),
            excluded_paths: dict(json!({})),
            excluded_prefixes: dict(json!([[null, "x"]])),
        };
        let c = class(json!([["src/", "s"], [1, "x"]]));
        assert_eq!(
            classify_implementation_mapping("a.py", &c).unwrap(),
            "protected"
        );
        assert_eq!(
            classify_implementation_mapping("src/m.py", &c).unwrap(),
            "protected"
        );
        let e = classify_implementation_mapping("doc.md", &c).unwrap_err();
        assert_eq!(
            (e.class_name(), e.message().as_str()),
            (
                "TypeError",
                "startswith first arg must be str or a tuple of str, not int"
            )
        );
        let c = class(json!([["src/", "s"]]));
        let e = classify_implementation_mapping("doc.md", &c).unwrap_err();
        assert_eq!(
            e.message(),
            "startswith first arg must be str or a tuple of str, not NoneType"
        );
    }

    #[test]
    fn a_pin_name_that_is_not_utf8_is_a_domain_refusal() {
        use std::ffi::OsStr;
        let e = pin_key(Path::new(OsStr::from_bytes(b"docs/\xff.md"))).unwrap_err();
        assert!(e.is_parity_domain_refusal());
        assert_eq!(pin_key(Path::new("docs/plan.md")).unwrap(), "docs/plan.md");
    }

    #[test]
    fn an_unknown_stage_or_a_missing_pin_warns_and_answers_false() {
        let root = crate::testdir::TestDir::new("fg2-stage");
        let out = root.join("CHANGES_SINCE_REVIEW.md");
        std::fs::write(&out, "stale").unwrap();
        let git = crate::git::SystemGit::default();
        let mut warn = Vec::new();
        let none = ChangesDirs {
            outgoing_bundle_dir: Some(&root),
            outgoing_pin_dir: None,
            staging_pin_dir: None,
        };
        let wrote = write_changes_since_review(
            &git,
            &root,
            "wi",
            &Value::from("review"),
            &out,
            none,
            &mut warn,
        )
        .unwrap();
        assert!(!wrote);
        assert!(!out.exists(), "the stale file is removed");
        assert_eq!(
            String::from_utf8(std::mem::take(&mut warn)).unwrap(),
            "warning: CHANGES_SINCE_REVIEW.md not written (ValueError: unknown stage 'review')\n"
        );
        let wrote = write_changes_since_review(
            &git,
            &root,
            "wi",
            &Value::from("plan"),
            &out,
            none,
            &mut warn,
        )
        .unwrap();
        assert!(!wrote);
        assert!(String::from_utf8(warn)
            .unwrap()
            .ends_with("(TypeError: argument should be a str or an os.PathLike object where __fspath__ returns a str, not 'NoneType')\n"));
        // a directory at out_path: the removal's own error is raised
        std::fs::create_dir(&out).unwrap();
        let e = write_changes_since_review(
            &git,
            &root,
            "wi",
            &Value::from(1),
            &out,
            none,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert_eq!(e.class_name(), "IsADirectoryError");
        let _ = std::fs::remove_dir_all(&root);
    }
}
