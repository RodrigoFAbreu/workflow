//! The git-reaching functions of `workflow_fingerprint.py` that steps 5f and 5g call (port step
//! 2c-alpha): the plan-stage resolver (`resolve_plan_stage_metadata` and what it reads), the
//! plan-approval commit member set, the commit-source `review_content_id`, the implementation-stage
//! classification loader, the local-generation check and the functional-review consumed marker.
//!
//! Every function names the Python function it ports (`scripts/workflow_fingerprint.py` of Workflow
//! 2.29.17 on CPython 3.14). Git runs through the 4a seam ([`crate::git`]) with the argv, the
//! environment, the working directory and the call order of the Python; callees that earlier steps
//! ported ([`crate::git_fingerprint`], [`crate::fingerprint`], [`crate::fingerprint_io`],
//! [`crate::fingerprint_manifest`]) are reused. Every JSON file is read through the one reader
//! ([`crate::pyjson::loads_bytes`], D-011) and kept as a decoded value, so a hand-edited file of the
//! wrong type raises the `AttributeError`, `TypeError` or `ValueError` Python raises ([`crate::pyfmt::ops`]).
//!
//! Sets and mappings the loaders build keep Python's semantics (`frozenset(x)`, `dict(x)`: a
//! non-`str` member or key is legal and is only ever compared, sorted and listed): see
//! [`PlanClassification`] and [`ImplementationClassification`], and `docs/FINGERPRINT_GIT.md`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::fingerprint::{
    artifacts_path_for_work_item, canonical_json, classify_path,
    classify_path_implementation_stage, naming_work_item, validate_work_item_id,
    validate_work_item_type,
};
use crate::fingerprint_constants as c;
use crate::fingerprint_io::{
    ensure_feedback_dir, resolve_bundle_dir, resolve_feedback_dir,
    resolve_functional_review_consumed_marker_path,
};
use crate::fingerprint_manifest::{
    is_hex_lower, plan_title_revision, read_manifest_generation_metadata,
};
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_fingerprint::{
    hash_object, path_exists_at_source, read_bytes_at_source, resolve_base_value, snapshot_commit,
    validate_plan_stage_metadata_path,
};
use crate::git_transitions::nul_set;
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::{py_contains_str, py_get, py_sorted, py_subscript, PyDict};
use crate::pyfmt::os::{
    path_text, py_is_file, py_join, py_normalize, read_bytes, read_text, ReadTextFail,
};
use crate::pyfmt::setorder::{frozenset_of, OrderedSet};
use crate::pyfmt::{
    decode_utf8_strict, int_of_digits, py_eq, py_int, py_repr_str, py_repr_value, py_strip,
    py_type_name, splitlines,
};
use crate::pyjson::{loads_bytes, LoadsBytesError};
use crate::state_io::{make_temp, replace, write_flush_fsync};
use crate::temp::TempRoot;
use crate::wferr::Error;

/// Where the minimal state reader of the plan-stage resolver reads (`_load_workflow_state_work_items`).
const STATE_REL: &str = "docs/ai-workflow/WORKFLOW_STATE.json";

pub type R<T> = Result<T, Error>;

pub(crate) fn wf(class: &str, message: impl Into<String>) -> Error {
    Error::workflow(class, message)
}

pub(crate) fn builtin(class: &'static str, message: impl Into<String>) -> Error {
    Error::builtin(class, message)
}

/// `str(Path(p))`: how pathlib spells a path given as text.
fn posix(text: &str) -> String {
    path_text(&py_normalize(Path::new(text)))
}

/// `json.loads(bytes)`.
pub(crate) fn loads_value(bytes: &[u8]) -> R<Value> {
    // the exception's `object` is what `bytes.decode` got: the text after a UTF-8 BOM, the
    // whole input for the UTF-16/32 codecs
    let args = |codec: &str, object: &[u8], start: usize, end: usize, reason: &str| {
        format!(
            "{}, {}, {start}, {end}, {}",
            crate::pyfmt::py_repr_str(codec),
            crate::pyfmt::py_repr_bytes(object),
            crate::pyfmt::py_repr_str(reason)
        )
    };
    loads_bytes(bytes).map_err(|e| match e {
        LoadsBytesError::Unicode(e) => {
            let object = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
            Error::Workflow(
                crate::errors::WorkflowError::builtin("UnicodeDecodeError", e.to_string())
                    .with_args_repr(args("utf-8", object, e.start, e.end, e.reason)),
            )
        }
        LoadsBytesError::Codec(e) => Error::Workflow(
            crate::errors::WorkflowError::builtin("UnicodeDecodeError", e.to_string())
                .with_args_repr(args(e.codec, bytes, e.start, e.end, e.reason)),
        ),
        LoadsBytesError::Loads(e) => e.into(),
    })
}

/// `json.loads(_read_bytes_at_source(repo_root, rel, at_commit))`.
fn read_json(
    git: &dyn GitRunner,
    repo_root: &Path,
    rel: &str,
    at_commit: Option<&str>,
) -> R<Value> {
    loads_value(&read_bytes_at_source(git, repo_root, rel, at_commit)?)
}

/// `Path.read_text()` with its failures as the exceptions Python raises.
fn read_str(path: &Path) -> R<String> {
    read_text(path).map_err(|f| match f {
        ReadTextFail::Os(f) => Error::Workflow(f.exception(path)),
        ReadTextFail::Decode(e) => builtin("UnicodeDecodeError", e.to_string()),
    })
}

/// `x.get(key)` for a dict `x` (any other type is `AttributeError`), absent as `None`.
fn get<'a>(x: &'a Value, key: &str) -> R<Option<&'a Value>> {
    Ok(py_get(x, key)?)
}

// ---------------------------------------------------------------------------------------------
// The sets and mappings of a declaration
// ---------------------------------------------------------------------------------------------

/// `_validate_exclusion_prefixes(prefixes)` over a loaded mapping: every key is a `str` ending in
/// `/` (a `None`, `int` or `bool` key is `AttributeError: ... no attribute 'endswith'`).
fn validate_prefix_keys(prefixes: &PyDict) -> R<()> {
    for (key, _) in prefixes.items() {
        match key {
            Value::String(s) if s.ends_with('/') => {}
            Value::String(s) => return Err(wf("MalformedExclusionConstantError", s.clone())),
            other => {
                return Err(builtin(
                    "AttributeError",
                    format!(
                        "'{}' object has no attribute 'endswith'",
                        py_type_name(other)
                    ),
                ))
            }
        }
    }
    Ok(())
}

/// `data.get(key, default)` of a dict section that is read as `frozenset(...)`.
fn section_set(section: &Value, key: &str) -> R<OrderedSet> {
    match get(section, key)? {
        Some(v) => Ok(frozenset_of(v)?),
        None => Ok(frozenset_of(&Value::Array(Vec::new()))?),
    }
}

/// `MappingProxyType(dict(section.get(key, {})))`.
fn section_dict(section: &Value, key: &str) -> R<PyDict> {
    match get(section, key)? {
        Some(v) => Ok(PyDict::of(v)?),
        None => Ok(PyDict::new()),
    }
}

/// What `load_plan_stage_classification` returns: the protected paths as a `frozenset` and the
/// excluded paths and prefixes as read-only dicts. The members and keys of the sets and of
/// `excluded_paths` are not validated: any hashable JSON scalar is legal (`dict([[1, "x"]])` has
/// the key `1`), and a `str` is the only thing that can ever match a path. The prefix keys are all
/// `str` ending in `/` (validated).
#[derive(Debug, Clone)]
pub struct PlanClassification {
    pub protected: OrderedSet,
    pub excluded_paths: PyDict,
    pub excluded_prefixes: PyDict,
}

impl PlanClassification {
    /// The `str` protected paths, in iteration order (`path in protected` can only match these).
    pub fn protected_strs(&self) -> Vec<String> {
        self.protected.str_members()
    }
}

/// `load_plan_stage_classification(repo_root, artifacts_path, *, at_commit=None)`
/// (workflow_fingerprint.py:1012): the plan-stage classification of the declaration, read from the
/// worktree or from `at_commit`. `artifacts_path` is `str(Path)`.
pub fn load_plan_stage_classification(
    git: &dyn GitRunner,
    repo_root: &Path,
    artifacts_path: &str,
    at_commit: Option<&str>,
) -> R<PlanClassification> {
    let rel = posix(artifacts_path);
    if !path_exists_at_source(git, repo_root, &rel, at_commit)? {
        return Err(wf("MissingWorkItemArtifactsDeclarationError", rel));
    }
    let data = read_json(git, repo_root, &rel, at_commit)?;
    let plan_stage = match get(&data, "plan_stage")? {
        None | Some(Value::Null) => {
            return Err(wf(
                "MissingWorkItemArtifactsDeclarationError",
                format!("{rel} has no 'plan_stage' key"),
            ))
        }
        Some(v) => v,
    };
    let protected = section_set(plan_stage, "protected_paths")?;
    let excluded_paths = section_dict(plan_stage, "excluded_paths")?;
    let excluded_prefixes = section_dict(plan_stage, "excluded_prefixes")?;
    validate_prefix_keys(&excluded_prefixes)?;
    Ok(PlanClassification {
        protected,
        excluded_paths,
        excluded_prefixes,
    })
}

/// What `load_implementation_stage_classification` returns: the four read-only dicts. The
/// `protected_paths` and `excluded_paths` keys are not validated (a list of pairs gives non-`str`
/// keys); every key of the two prefix mappings is a `str` ending in `/`. A step-5b caller takes the
/// `str` keys with [`PyDict::str_keys`] (a non-`str` key never matches a path).
#[derive(Debug, Clone)]
pub struct ImplementationClassification {
    pub protected_paths: PyDict,
    pub protected_prefixes: PyDict,
    pub excluded_paths: PyDict,
    pub excluded_prefixes: PyDict,
}

/// `load_implementation_stage_classification(repo_root, artifacts_path, *, at_commit=None)`
/// (workflow_fingerprint.py:1821). `artifacts_path` is the `Path` as text (repo-relative).
pub fn load_implementation_stage_classification(
    git: &dyn GitRunner,
    repo_root: &Path,
    artifacts_path: &str,
    at_commit: Option<&str>,
) -> R<ImplementationClassification> {
    let rel = posix(artifacts_path);
    let full = path_text(&py_join(repo_root, Path::new(&rel)));
    if !path_exists_at_source(git, repo_root, &rel, at_commit)? {
        return Err(wf("MissingWorkItemArtifactsDeclarationError", rel));
    }
    let data = read_json(git, repo_root, &rel, at_commit)?;
    let section = match get(&data, "implementation_stage")? {
        None | Some(Value::Null) => {
            return Err(wf(
                "MissingWorkItemArtifactsDeclarationError",
                format!("{full} has no 'implementation_stage' key"),
            ))
        }
        Some(v) => v,
    };
    let protected_paths = section_dict(section, "protected_paths")?;
    let protected_prefixes = section_dict(section, "protected_prefixes")?;
    let excluded_paths = section_dict(section, "excluded_paths")?;
    let excluded_prefixes = section_dict(section, "excluded_prefixes")?;
    validate_prefix_keys(&protected_prefixes)?;
    validate_prefix_keys(&excluded_prefixes)?;
    Ok(ImplementationClassification {
        protected_paths,
        protected_prefixes,
        excluded_paths,
        excluded_prefixes,
    })
}

// ---------------------------------------------------------------------------------------------
// The state reader and the plan revision
// ---------------------------------------------------------------------------------------------

/// `_load_workflow_state_work_items(repo_root, at_commit)` (workflow_fingerprint.py:851):
/// `(work_items, active_work_item_id)` of the state file in the worktree or at a commit; `{}` and
/// `None` when a key is absent.
pub fn load_workflow_state_work_items(
    git: &dyn GitRunner,
    repo_root: &Path,
    at_commit: Option<&str>,
) -> R<(Value, Value)> {
    let data = read_json(git, repo_root, STATE_REL, at_commit)?;
    let work_items = get(&data, "work_items")?
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let active = get(&data, "active_work_item_id")?
        .cloned()
        .unwrap_or(Value::Null);
    Ok((work_items, active))
}

/// `load_plan_revision(repo_root, registry_path, plan_path, *, at_commit=None)`
/// (workflow_fingerprint.py:862): the registry's `plan_revision`, cross-checked against the
/// `(Revision N)` of the plan document's first line. Returns the registry's value (an `int`, or a
/// `bool` that equals it).
pub fn load_plan_revision(
    git: &dyn GitRunner,
    repo_root: &Path,
    registry_path: &str,
    plan_path: &str,
    at_commit: Option<&str>,
) -> R<Value> {
    let registry_rel = posix(registry_path);
    let plan_rel = posix(plan_path);
    let registry = read_json(git, repo_root, &registry_rel, at_commit)?;
    if !py_contains_str(&registry, "plan_revision")? {
        return Err(wf(
            "PlanRevisionMismatchError",
            format!("{registry_rel} has no 'plan_revision' field"),
        ));
    }
    let revision = py_subscript(&registry, "plan_revision")?.clone();
    let plan_bytes = read_bytes_at_source(git, repo_root, &plan_rel, at_commit)?;
    let plan_text = decode_utf8_strict(&plan_bytes)?;
    let title_line = match splitlines(&plan_text, false).first() {
        Some(line) => *line,
        None => return Err(builtin("IndexError", "list index out of range")),
    };
    let Some(digits) = plan_title_revision(title_line) else {
        return Err(wf(
            "PlanRevisionMismatchError",
            format!(
                "{plan_rel} title has no '(Revision N)' marker: {}",
                py_repr_str(title_line)
            ),
        ));
    };
    let canonical = int_of_digits(digits).map_err(|m| builtin("ValueError", m))?;
    let equal = py_int(&revision).is_some_and(|(neg, d)| !neg && d == canonical);
    if !equal {
        return Err(wf(
            "PlanRevisionMismatchError",
            format!(
                "registry {registry_rel} declares plan_revision={}, but {plan_rel} title declares Revision {digits}",
                py_repr_value(&revision)
            ),
        ));
    }
    Ok(revision)
}

// ---------------------------------------------------------------------------------------------
// resolve_plan_stage_metadata
// ---------------------------------------------------------------------------------------------

/// `PlanStageMetadata` (workflow_fingerprint.py:1038). The three document paths are `str`; the
/// base commit and the revision are the decoded values (any non-null JSON, an `int` revision).
#[derive(Debug, Clone)]
pub struct PlanStageMetadata {
    pub work_item_id: String,
    pub work_item_type: String,
    pub plan_path: String,
    pub registry_path: String,
    pub mapping_path: String,
    pub base_commit: Value,
    pub plan_revision: Value,
    pub protected_paths: OrderedSet,
    pub excluded_paths: PyDict,
    pub excluded_prefixes: PyDict,
}

pub(crate) fn valid_id(work_item_id: &str) -> R<()> {
    Ok(validate_work_item_id(&Value::String(
        work_item_id.to_owned(),
    ))?)
}

/// `resolve_plan_stage_metadata(repo_root, work_item_id, *, at_commit=None)`
/// (workflow_fingerprint.py:1056): the thirteen-step resolution of a work item's plan-stage
/// facts from the state file and its artifact declaration, read from the worktree or `at_commit`.
pub fn resolve_plan_stage_metadata(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    at_commit: Option<&str>,
) -> R<PlanStageMetadata> {
    valid_id(work_item_id)?;
    let (work_items, _active) = load_workflow_state_work_items(git, repo_root, at_commit)?;
    let entry = match get(&work_items, work_item_id)? {
        None | Some(Value::Null) => return Err(wf("UnknownWorkItemError", work_item_id)),
        Some(entry) => entry,
    };
    let entry_id = get(entry, "work_item_id")?;
    if !entry_id.is_some_and(|v| v.as_str() == Some(work_item_id)) {
        return Err(wf(
            "UnknownWorkItemError",
            format!(
                "work_items[{}].work_item_id == {}",
                py_repr_str(work_item_id),
                entry_id.map_or_else(|| "None".to_owned(), py_repr_value)
            ),
        ));
    }
    let work_item_type = get(entry, "work_item_type")?;
    let wtype = match work_item_type {
        Some(Value::String(s)) if c::WORK_ITEM_TYPES.contains(&s.as_str()) => s.clone(),
        other => {
            let mut sorted: Vec<String> =
                c::WORK_ITEM_TYPES.iter().map(|s| (*s).to_owned()).collect();
            sorted.sort();
            return Err(wf(
                "PlanStageNotApplicableError",
                format!(
                    "{} has work_item_type {}, not one of {}",
                    py_repr_str(work_item_id),
                    other.map_or_else(|| "None".to_owned(), py_repr_value),
                    crate::pyfmt::py_repr_list(&sorted)
                ),
            ));
        }
    };

    let mut declared: Vec<(&str, &Value)> = Vec::new();
    for field_name in ["plan_path", "registry_path", "mapping_path", "base_commit"] {
        match get(entry, field_name)? {
            None | Some(Value::Null) => {
                return Err(wf(
                    "MissingPlanStageMetadataError",
                    format!("{work_item_id}.{field_name} is null"),
                ))
            }
            Some(v) => declared.push((field_name, v)),
        }
    }
    let base_commit = declared[3].1.clone();
    let mut paths: Vec<String> = Vec::new();
    for (field_name, value) in &declared[..3] {
        // `_validate_plan_stage_metadata_path`: the grammar's `value.startswith("/")` comes first
        let Value::String(text) = value else {
            return Err(builtin(
                "AttributeError",
                format!(
                    "'{}' object has no attribute 'startswith'",
                    py_type_name(value)
                ),
            ));
        };
        validate_plan_stage_metadata_path(git, repo_root, field_name, text, at_commit)?;
        paths.push(text.clone());
    }
    let (plan_path, registry_path, mapping_path) =
        (paths[0].clone(), paths[1].clone(), paths[2].clone());

    let artifacts_rel = artifacts_path_for_work_item(work_item_id)?;
    if !path_exists_at_source(git, repo_root, &artifacts_rel, at_commit)? {
        return Err(wf(
            "MissingWorkItemArtifactsDeclarationError",
            artifacts_rel,
        ));
    }

    let id_checks: [(&str, &str, &str); 3] = [
        (
            &registry_path,
            "RegistryWorkItemIdMismatchError",
            "registry",
        ),
        (&mapping_path, "MappingWorkItemIdMismatchError", "mapping"),
        (
            &artifacts_rel,
            "ArtifactsWorkItemIdMismatchError",
            "artifacts",
        ),
    ];
    for (rel, class, _) in id_checks {
        let data = read_json(git, repo_root, rel, at_commit)?;
        let found = get(&data, "work_item_id")?;
        if !found.is_some_and(|v| v.as_str() == Some(work_item_id)) {
            return Err(wf(
                class,
                format!(
                    "expected {}, found {}",
                    py_repr_str(work_item_id),
                    found.map_or_else(|| "None".to_owned(), py_repr_value)
                ),
            ));
        }
    }

    let Value::Object(all_items) = &work_items else {
        unreachable!("`.get` succeeded, so work_items is a dict");
    };
    for (other_id, other) in all_items {
        if other_id == work_item_id {
            continue;
        }
        for (field_name, value) in [
            ("plan_path", &plan_path),
            ("registry_path", &registry_path),
            ("mapping_path", &mapping_path),
        ] {
            let claimed = get(other, field_name)?;
            if let Some(v) = claimed {
                if !v.is_null() && v.as_str() == Some(value.as_str()) {
                    return Err(wf(
                        "DuplicateWorkItemArtifactPathError",
                        format!(
                            "{field_name} {} is claimed by both {} and {}",
                            py_repr_str(value),
                            py_repr_str(work_item_id),
                            py_repr_str(other_id)
                        ),
                    ));
                }
            }
        }
    }

    let class = load_plan_stage_classification(git, repo_root, &artifacts_rel, at_commit)?;
    for (field_name, value) in [
        ("plan_path", &plan_path),
        ("registry_path", &registry_path),
        ("mapping_path", &mapping_path),
    ] {
        if !class.protected.contains(&Value::String(value.clone())) {
            return Err(wf(
                "PlanStageMetadataNotProtectedError",
                format!(
                    "{work_item_id}.{field_name} ({}) is not a member of its own resolved plan-stage protected-path set",
                    py_repr_str(value)
                ),
            ));
        }
    }
    let mut distinct = vec![&plan_path, &registry_path, &mapping_path];
    distinct.sort();
    distinct.dedup();
    if distinct.len() != 3 {
        return Err(wf(
            "PlanStageMetadataNotProtectedError",
            format!(
                "{work_item_id}'s plan_path/registry_path/mapping_path must be pairwise distinct: {}, {}, {}",
                py_repr_str(&plan_path),
                py_repr_str(&registry_path),
                py_repr_str(&mapping_path)
            ),
        ));
    }

    let plan_revision = load_plan_revision(git, repo_root, &registry_path, &plan_path, at_commit)?;
    Ok(PlanStageMetadata {
        work_item_id: work_item_id.to_owned(),
        work_item_type: wtype,
        plan_path,
        registry_path,
        mapping_path,
        base_commit,
        plan_revision,
        protected_paths: class.protected,
        excluded_paths: class.excluded_paths,
        excluded_prefixes: class.excluded_prefixes,
    })
}

// ---------------------------------------------------------------------------------------------
// resolve_plan_stage_approval_commit_paths
// ---------------------------------------------------------------------------------------------

/// `PlanApprovalCommitPlan` (workflow_fingerprint.py:1170). The member lists are values: a
/// declared protected path of another type than `str` is legal in the declaration and is listed as
/// it is (a caller's `git add` would then refuse it).
#[derive(Debug, Clone, PartialEq)]
pub struct PlanApprovalCommitPlan {
    pub paths: Vec<Value>,
    pub artifacts_declaration_path: Option<String>,
    pub artifacts_declaration_sha256: Option<String>,
    pub protected_paths: Vec<Value>,
    pub removal_paths: Vec<String>,
}

/// `os.path.lexists(repo_root / path)`.
fn lexists(repo_root: &Path, path: &str) -> bool {
    std::fs::symlink_metadata(py_join(repo_root, Path::new(path))).is_ok()
}

/// `_plan_approval_removal_paths(repo_root, artifacts_rel, current_protected)`
/// (workflow_fingerprint.py:1307): the paths protected under `HEAD`'s declaration, tracked at
/// `HEAD`, and absent from the current declaration and from the worktree, sorted.
pub fn plan_approval_removal_paths(
    git: &dyn GitRunner,
    repo_root: &Path,
    artifacts_rel: &str,
    current_protected: &OrderedSet,
) -> R<Vec<String>> {
    if !path_exists_at_source(git, repo_root, artifacts_rel, Some("HEAD"))? {
        return Ok(Vec::new());
    }
    let head_declaration = read_json(git, repo_root, artifacts_rel, Some("HEAD"))?;
    let has_plan_stage = matches!(&head_declaration, Value::Object(o) if o.get("plan_stage").is_some_and(|v| !v.is_null()));
    if !has_plan_stage {
        return Ok(Vec::new());
    }
    let head = load_plan_stage_classification(git, repo_root, artifacts_rel, Some("HEAD"))?;
    let diff = head.protected.difference(current_protected);
    let mut removals = Vec::new();
    for path in py_sorted(&diff)? {
        // `repo_root / path`: a pathlib join takes only a `str`
        let Value::String(path) = &path else {
            return Err(builtin(
                "TypeError",
                format!(
                    "unsupported operand type(s) for /: 'PosixPath' and '{}'",
                    py_type_name(&path)
                ),
            ));
        };
        if lexists(repo_root, path) {
            continue;
        }
        let snap = snapshot_commit(git, repo_root, "HEAD", path)?;
        if snap.get("exists") == Some(&Value::Bool(true)) {
            removals.push(path.clone());
        }
    }
    Ok(removals)
}

/// `resolve_plan_stage_approval_commit_paths(repo_root, work_item_id, state_path)`
/// (workflow_fingerprint.py:1192): the complete member set of a plan-stage approval commit, resolved
/// before any durable mutation. `state_path` is the `Path` as text.
pub fn resolve_plan_stage_approval_commit_paths(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    state_path: &str,
) -> R<PlanApprovalCommitPlan> {
    let metadata = resolve_plan_stage_metadata(git, repo_root, work_item_id, None)?;
    let state_rel = posix(state_path);
    let documents = [
        Value::String(metadata.plan_path.clone()),
        Value::String(metadata.registry_path.clone()),
        Value::String(metadata.mapping_path.clone()),
    ];
    let rest = metadata.protected_paths.difference_values(&documents);
    let mut ordered_protected: Vec<Value> = documents.to_vec();
    ordered_protected.extend(py_sorted(&rest)?);

    let artifacts_rel = artifacts_path_for_work_item(work_item_id)?;
    let removal_paths =
        plan_approval_removal_paths(git, repo_root, &artifacts_rel, &metadata.protected_paths)?;

    let plan = |declaration_member: Option<&str>, sha: Option<String>| {
        let mut members: Vec<Value> = Vec::new();
        let tail = std::iter::once(Value::String(state_rel.clone()))
            .chain(declaration_member.map(|d| Value::String(d.to_owned())))
            .chain(removal_paths.iter().map(|p| Value::String(p.clone())));
        for member in ordered_protected.iter().cloned().chain(tail) {
            if !members.iter().any(|m| py_eq(m, &member)) {
                members.push(member);
            }
        }
        PlanApprovalCommitPlan {
            paths: members,
            artifacts_declaration_path: declaration_member.map(str::to_owned),
            artifacts_declaration_sha256: sha,
            protected_paths: ordered_protected.clone(),
            removal_paths: removal_paths.clone(),
        }
    };

    let worktree_path = py_join(repo_root, Path::new(&artifacts_rel));
    let worktree_bytes =
        read_bytes(&worktree_path).map_err(|f| Error::Workflow(f.exception(&worktree_path)))?;
    let head_bytes = if path_exists_at_source(git, repo_root, &artifacts_rel, Some("HEAD"))? {
        Some(read_bytes_at_source(
            git,
            repo_root,
            &artifacts_rel,
            Some("HEAD"),
        )?)
    } else {
        None
    };
    if head_bytes.as_deref() == Some(worktree_bytes.as_slice()) {
        return Ok(plan(None, None));
    }

    let bundle_dir = resolve_bundle_dir(repo_root, work_item_id, Some("plan"))?;
    let captured_path = py_join(
        &py_join(&py_join(repo_root, &bundle_dir), Path::new("files")),
        Path::new(&artifacts_rel),
    );
    let captured_bytes = if py_is_file(&captured_path) {
        Some(read_bytes(&captured_path).map_err(|f| Error::Workflow(f.exception(&captured_path)))?)
    } else {
        None
    };
    if captured_bytes.as_deref() != Some(worktree_bytes.as_slice()) {
        return Err(wf(
            "StaleArtifactsDeclarationError",
            format!(
                "{artifacts_rel} is pending (differs from HEAD) but its working-tree bytes do not match the copy the current bundle captured at {} \u{2014} regenerate the bundle before approving, or revert the declaration to what the bundle/reviewer actually saw",
                path_text(&captured_path)
            ),
        ));
    }
    Ok(plan(
        Some(&artifacts_rel),
        Some(sha256_hex(&worktree_bytes)),
    ))
}

// ---------------------------------------------------------------------------------------------
// The commit-source review_content_id of the plan stage
// ---------------------------------------------------------------------------------------------

/// `_changed_tracked_paths_between(repo_root, base_full, target)` (workflow_fingerprint.py:787):
/// the names `git diff --name-only -z <base> <target>` lists (a set: sorted here, as every
/// caller sorts it).
pub fn changed_tracked_paths_between(
    git: &dyn GitRunner,
    repo_root: &Path,
    base_full: &str,
    target: &str,
) -> R<Vec<String>> {
    let out = run_text(
        git,
        &["git", "diff", "--name-only", "-z", base_full, target],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(nul_set(&out).into_iter().collect())
}

/// `assert_all_changed_paths_classified_commit(repo_root, base_full, commit, protected,
/// excluded_paths, excluded_prefixes)` (workflow_fingerprint.py:1576): every path changed from
/// `base` to `commit` is protected or excluded, in sorted order.
pub fn assert_all_changed_paths_classified_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    base_full: &str,
    commit: &str,
    class: &PlanClassification,
) -> R<()> {
    let protected = class.protected_strs();
    let protected: Vec<&str> = protected.iter().map(String::as_str).collect();
    let excluded_paths = class.excluded_paths.str_keys();
    let excluded_prefixes = class.excluded_prefixes.str_keys();
    for path in changed_tracked_paths_between(git, repo_root, base_full, commit)? {
        classify_path(&path, &protected, &excluded_paths, &excluded_prefixes)?;
    }
    Ok(())
}

/// `compute_review_content_manifest_plan_stage_commit(repo_root, commit, protected)`
/// (workflow_fingerprint.py:1654): one `{path, exists, mode, blob}` entry per protected path, in
/// `sorted()` order, each read with `git ls-tree`; a protected path absent at the commit is
/// `AbsentProtectedPathError`.
pub fn compute_review_content_manifest_plan_stage_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    protected: &OrderedSet,
) -> R<Vec<Value>> {
    let mut manifest = Vec::new();
    for path in py_sorted(&protected.order())? {
        let Value::String(text) = &path else {
            // `subprocess.run([..., rel_path])` takes only a `str`
            return Err(builtin(
                "TypeError",
                format!(
                    "expected str, bytes or os.PathLike object, not {}",
                    py_type_name(&path)
                ),
            ));
        };
        let entry = snapshot_commit(git, repo_root, commit, text)?;
        if entry.get("exists") != Some(&Value::Bool(true)) {
            return Err(wf("AbsentProtectedPathError", text.clone()));
        }
        let mut item = Map::new();
        item.insert("path".into(), path.clone());
        if let Value::Object(fields) = entry {
            item.extend(fields);
        }
        manifest.push(Value::Object(item));
    }
    Ok(manifest)
}

/// `compute_review_content_id_plan_stage_at_commit(repo_root, base, commit, work_item_type,
/// work_item_id, plan_revision, protected, excluded_paths, excluded_prefixes)`
/// (workflow_fingerprint.py:1720): the digest and the projection of the plan stage as it is at a
/// commit (any tree-ish). `base` is any JSON value (the declared `base_commit`), shown the way
/// Python formats it.
#[allow(clippy::too_many_arguments)]
pub fn compute_review_content_id_plan_stage_at_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    base: &Value,
    commit: &str,
    work_item_type: &str,
    work_item_id: &str,
    plan_revision: &Value,
    class: &PlanClassification,
) -> R<(String, Value)> {
    valid_id(work_item_id)?;
    validate_work_item_type(&Value::String(work_item_type.to_owned()))?;
    let base_full = resolve_base_value(git, repo_root, base)?;
    let manifest = (|| -> R<Vec<Value>> {
        assert_all_changed_paths_classified_commit(git, repo_root, &base_full, commit, class)?;
        compute_review_content_manifest_plan_stage_commit(git, repo_root, commit, &class.protected)
    })()
    .map_err(|e| match e {
        Error::Workflow(w) => Error::Workflow(naming_work_item(w, work_item_id, None)),
        other => other,
    })?;
    let mut projection = Map::new();
    projection.insert("stage".into(), "plan".into());
    projection.insert("work_item_type".into(), work_item_type.into());
    projection.insert("work_item_id".into(), work_item_id.into());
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
    let bytes = canonical_json(&projection).map_err(|e| {
        crate::wferr::Error::Workflow(crate::errors::WorkflowError::from_json_error(&e))
    })?;
    Ok((sha256_hex(&bytes), projection))
}

/// `compute_review_content_id_plan_stage_at_commit_for_work_item(repo_root, work_item_id, commit,
/// *, base=None)` (workflow_fingerprint.py:1787): the commit-source plan-stage `review_content_id`
/// of a work item, its metadata resolved as declared at `commit`.
pub fn compute_review_content_id_plan_stage_at_commit_for_work_item(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    commit: &str,
    base: Option<&str>,
) -> R<(String, Value)> {
    let base = base.map(|b| Value::String(b.to_owned()));
    compute_review_content_id_plan_stage_at_commit_for_work_item_base(
        git,
        repo_root,
        work_item_id,
        commit,
        base.as_ref(),
    )
}

/// The same with `base` any decoded value (`approval_review_content_id` passes the work item's
/// declared `base_commit`): `None` and JSON `null` both fall back to the metadata's own base.
pub fn compute_review_content_id_plan_stage_at_commit_for_work_item_base(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    commit: &str,
    base: Option<&Value>,
) -> R<(String, Value)> {
    let metadata = resolve_plan_stage_metadata(git, repo_root, work_item_id, Some(commit))?;
    let base_to_use = match base {
        Some(b) if !b.is_null() => b.clone(),
        _ => metadata.base_commit.clone(),
    };
    compute_review_content_id_plan_stage_at_commit(
        git,
        repo_root,
        &base_to_use,
        commit,
        &metadata.work_item_type,
        &metadata.work_item_id,
        &metadata.plan_revision,
        &PlanClassification {
            protected: metadata.protected_paths,
            excluded_paths: metadata.excluded_paths,
            excluded_prefixes: metadata.excluded_prefixes,
        },
    )
}

// ---------------------------------------------------------------------------------------------
// The implementation-stage review content
// ---------------------------------------------------------------------------------------------

/// `_untracked_paths(repo_root)` (workflow_fingerprint.py:772): `git ls-files --others
/// --exclude-standard -z`; a set (its callers sort it, and `BTreeSet` order is `sorted()`'s).
pub fn untracked_paths(git: &dyn GitRunner, repo_root: &Path) -> R<BTreeSet<String>> {
    let out = run_text(
        git,
        &["git", "ls-files", "--others", "--exclude-standard", "-z"],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(nul_set(&out))
}

/// `_changed_tracked_paths(repo_root, base_full)` (workflow_fingerprint.py:782): `git diff
/// --name-only -z <base>` (the base against the working tree), as a set.
pub fn changed_tracked_paths(
    git: &dyn GitRunner,
    repo_root: &Path,
    base_full: &str,
) -> R<BTreeSet<String>> {
    let out = run_text(
        git,
        &["git", "diff", "--name-only", "-z", base_full],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(nul_set(&out))
}

/// The paths of `changed` (already in `sorted()` order) that classify `protected` under the
/// implementation-stage rules; the first path neither side names is `UnclassifiedPathError`.
pub(crate) fn protected_among(
    changed: impl IntoIterator<Item = String>,
    class: &ImplementationClassification,
) -> R<Vec<String>> {
    let mut protected = Vec::new();
    for path in changed {
        if classify_implementation_mapping(&path, class)? == "protected" {
            protected.push(path);
        }
    }
    Ok(protected)
}

/// `classify_path_implementation_stage(path, *class)` over the four mappings as Python reads them:
/// `path in mapping` matches a `str` key only, and `any(path.startswith(prefix) for prefix in
/// prefixes)` walks the keys in order, so a non-`str` prefix reached before a match is the
/// `TypeError` of `startswith` (a loaded declaration has only `str` prefixes; a stage baseline's
/// classification is not validated).
pub(crate) fn classify_implementation_mapping(
    path: &str,
    class: &ImplementationClassification,
) -> R<&'static str> {
    fn under(path: &str, prefixes: &PyDict) -> R<bool> {
        for key in prefixes.keys() {
            match key {
                Value::String(p) if path.starts_with(p.as_str()) => return Ok(true),
                Value::String(_) => {}
                other => {
                    return Err(builtin(
                        "TypeError",
                        format!(
                            "startswith first arg must be str or a tuple of str, not {}",
                            py_type_name(&other)
                        ),
                    ))
                }
            }
        }
        Ok(false)
    }
    if class.protected_paths.str_keys().contains(&path) || under(path, &class.protected_prefixes)? {
        return Ok("protected");
    }
    if class.excluded_paths.str_keys().contains(&path) || under(path, &class.excluded_prefixes)? {
        return Ok("excluded");
    }
    Ok(classify_path_implementation_stage(
        path,
        &[],
        &[],
        &[],
        &[],
    )?)
}

/// `_implementation_stage_protected_changed_paths(repo_root, base_full, protected_paths,
/// protected_prefixes, excluded_paths, excluded_prefixes)` (workflow_fingerprint.py:1950): every
/// path changed from `base` to the working tree or untracked must classify; the sorted subset that
/// classifies `protected`. The tracked listing is read before the untracked one.
pub fn implementation_stage_protected_changed_paths(
    git: &dyn GitRunner,
    repo_root: &Path,
    base_full: &str,
    class: &ImplementationClassification,
) -> R<Vec<String>> {
    let mut changed = changed_tracked_paths(git, repo_root, base_full)?;
    changed.extend(untracked_paths(git, repo_root)?);
    protected_among(changed, class)
}

/// `compute_review_content_manifest_implementation_stage_commit(repo_root, base_full, commit,
/// protected_paths, protected_prefixes, excluded_paths, excluded_prefixes)`
/// (workflow_fingerprint.py:1999): one `{path, exists, mode, blob}` entry per protected path changed
/// from `base_full` to `commit`, in sorted order. Every changed path classifies first; an absent
/// protected path is a tombstone entry (`exists: false`), never an error.
pub fn compute_review_content_manifest_implementation_stage_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    base_full: &str,
    commit: &str,
    class: &ImplementationClassification,
) -> R<Vec<Value>> {
    let changed = changed_tracked_paths_between(git, repo_root, base_full, commit)?;
    let mut manifest = Vec::new();
    for path in protected_among(changed, class)? {
        let entry = snapshot_commit(git, repo_root, commit, &path)?;
        let mut item = Map::new();
        item.insert("path".into(), Value::String(path));
        if let Value::Object(fields) = entry {
            item.extend(fields);
        }
        manifest.push(Value::Object(item));
    }
    Ok(manifest)
}

/// `compute_review_content_id_implementation_stage_at_commit(repo_root, base, commit,
/// work_item_type, work_item_id, protected_paths, protected_prefixes, excluded_paths,
/// excluded_prefixes)` (workflow_fingerprint.py:2072): the digest and the projection of the
/// implementation stage as it is at `commit`, scoped to `base..commit`. `base` and `commit` are
/// any values git can be asked about (`f"{x}^{{commit}}"`; the messages show `repr(x)`). The
/// projection's four lists are `sorted()` of the mappings' keys, taken after the manifest (a mix of
/// key types is the `TypeError` of `<`, outside the work-item naming).
pub fn compute_review_content_id_implementation_stage_at_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    base: &Value,
    commit: &Value,
    work_item_type: &str,
    work_item_id: &str,
    class: &ImplementationClassification,
) -> R<(String, Value)> {
    valid_id(work_item_id)?;
    validate_work_item_type(&Value::String(work_item_type.to_owned()))?;
    let base_full = resolve_base_value(git, repo_root, base)?;
    let commit_full = resolve_base_value(git, repo_root, commit)?;
    let manifest = compute_review_content_manifest_implementation_stage_commit(
        git,
        repo_root,
        &base_full,
        &commit_full,
        class,
    )
    .map_err(|e| match e {
        Error::Workflow(w) => Error::Workflow(naming_work_item(w, work_item_id, None)),
        other => other,
    })?;
    let mut projection = Map::new();
    projection.insert("stage".into(), "implementation".into());
    projection.insert("work_item_type".into(), work_item_type.into());
    projection.insert("work_item_id".into(), work_item_id.into());
    projection.insert("base_commit".into(), Value::String(base_full));
    projection.insert("reviewed_implementation_head".into(), Value::Null);
    projection.insert("review_content_manifest".into(), Value::Array(manifest));
    for (name, mapping) in [
        ("protected_paths", &class.protected_paths),
        ("protected_prefixes", &class.protected_prefixes),
        ("excluded_paths", &class.excluded_paths),
        ("excluded_prefixes", &class.excluded_prefixes),
    ] {
        projection.insert(name.into(), Value::Array(py_sorted(&mapping.keys())?));
    }
    let projection = Value::Object(projection);
    let bytes = canonical_json(&projection).map_err(|e| {
        crate::wferr::Error::Workflow(crate::errors::WorkflowError::from_json_error(&e))
    })?;
    Ok((sha256_hex(&bytes), projection))
}

// ---------------------------------------------------------------------------------------------
// The local-generation check
// ---------------------------------------------------------------------------------------------

/// `current_worktree_root_and_head(repo_root)` (workflow_fingerprint.py:3838): `git rev-parse
/// --show-toplevel` and `git rev-parse HEAD`, each stripped.
pub fn current_worktree_root_and_head(
    git: &dyn GitRunner,
    repo_root: &Path,
) -> R<(String, String)> {
    let root = run_text(
        git,
        &["git", "rev-parse", "--show-toplevel"],
        repo_root,
        GitEnv::Inherit,
    )?;
    let head = run_text(
        git,
        &["git", "rev-parse", "HEAD"],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok((py_strip(&root).to_owned(), py_strip(&head).to_owned()))
}

/// `_assert_strict_metadata_field(manifest_path, content, field_name, any_line_re, wellformed_re)`
/// (workflow_fingerprint.py:3863): exactly one line states the field, and some line states it in
/// the field's grammar. `^<field>:.*$` counts the lines that start with `<field>:`;
/// `wellformed` is the field's own well-formed pattern over the text after `<field>: `.
fn assert_strict_metadata_field(
    manifest_path: &Path,
    content: &str,
    field_name: &str,
    wellformed: impl Fn(&str) -> bool,
) -> R<()> {
    let any = format!("{field_name}:");
    let found = content.split('\n').filter(|l| l.starts_with(&any)).count();
    if found != 1 {
        return Err(wf(
            "WorktreeOrHeadMismatchError",
            format!(
                "{} must record exactly one {field_name}: line under strict local-generation metadata mode; found {found}",
                path_text(manifest_path)
            ),
        ));
    }
    let label = format!("{field_name}: ");
    if !content
        .split('\n')
        .any(|l| l.strip_prefix(&label).is_some_and(&wellformed))
    {
        return Err(wf(
            "WorktreeOrHeadMismatchError",
            format!(
                "{}'s {field_name}: line is not well-formed under strict local-generation metadata mode",
                path_text(manifest_path)
            ),
        ));
    }
    Ok(())
}

/// `assert_local_generation_matches(repo_root, manifest_path, *, require_metadata=False)`
/// (workflow_fingerprint.py:3885): the manifest's recorded worktree root and `HEAD` equal the
/// current ones (a field the manifest does not state is not compared); `require_metadata` also
/// demands exactly one well-formed line for each. `manifest_path` is the `Path` as text.
pub fn assert_local_generation_matches(
    git: &dyn GitRunner,
    repo_root: &Path,
    manifest_path: &str,
    require_metadata: bool,
) -> R<()> {
    let manifest = py_normalize(Path::new(manifest_path));
    if require_metadata {
        let content = if py_is_file(&manifest) {
            read_str(&manifest)?
        } else {
            String::new()
        };
        assert_strict_metadata_field(&manifest, &content, "worktree_root", |rest| {
            rest.starts_with('/') && rest.chars().count() >= 2
        })?;
        assert_strict_metadata_field(&manifest, &content, "generation_head", |s| {
            is_hex_lower(s, 40)
        })?;
    }
    let recorded = read_manifest_generation_metadata(&manifest)?;
    let (current_root, current_head) = current_worktree_root_and_head(git, repo_root)?;
    for (field, value) in &recorded {
        match *field {
            "worktree_root" if *value != current_root => {
                return Err(wf(
                    "WorktreeOrHeadMismatchError",
                    format!(
                        "MANIFEST.md was generated in worktree {}, this is {}",
                        py_repr_str(value),
                        py_repr_str(&current_root)
                    ),
                ))
            }
            "generation_head" if *value != current_head => {
                return Err(wf(
                    "WorktreeOrHeadMismatchError",
                    format!(
                        "MANIFEST.md was generated at HEAD {}, current HEAD is {}",
                        py_repr_str(value),
                        py_repr_str(&current_head)
                    ),
                ))
            }
            _ => {}
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The functional-review consumed marker
// ---------------------------------------------------------------------------------------------

/// `assert_functional_review_not_already_consumed(repo_root, work_item_id)`
/// (workflow_fingerprint.py:2351): refuses when the marker records the blob hash of the current
/// `FUNCTIONAL_REVIEW.md` as already applied; an absent marker passes.
pub fn assert_functional_review_not_already_consumed(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<()> {
    let feedback_dir = resolve_feedback_dir(repo_root, work_item_id)?;
    let review_rel = path_text(&py_join(&feedback_dir, Path::new("FUNCTIONAL_REVIEW.md")));
    let review_path = py_join(repo_root, Path::new(&review_rel));
    let marker_rel = resolve_functional_review_consumed_marker_path(repo_root, work_item_id)?;
    let marker_path = py_join(repo_root, &marker_rel);
    let recorded = match read_text(&marker_path) {
        Ok(text) => py_strip(&text).to_owned(),
        Err(ReadTextFail::Os(f)) if f.err.raw_os_error() == Some(2) => return Ok(()),
        Err(ReadTextFail::Os(f)) => return Err(Error::Workflow(f.exception(&marker_path))),
        Err(ReadTextFail::Decode(e)) => return Err(builtin("UnicodeDecodeError", e.to_string())),
    };
    let current = hash_object(git, repo_root, &review_rel)?;
    if !recorded.is_empty() && recorded == current {
        return Err(wf(
            "FunctionalReviewAlreadyAppliedError",
            format!(
                "{marker} records this exact content of {review} (blob {current}) as already applied by a prior /apply-functional-review round -- write fresh findings to {review} before running it again, or if this file is genuinely unprocessed leftover from a stale round, remove the marker by hand after confirming that by hand",
                marker = path_text(&marker_path),
                review = path_text(&review_path)
            ),
        ));
    }
    Ok(())
}

/// `mark_functional_review_consumed(repo_root, work_item_id)` (workflow_fingerprint.py:2381):
/// records the blob hash of the current `FUNCTIONAL_REVIEW.md` in the marker, through a temp file
/// in the marker's directory and `os.replace`. A failure after the temp file exists leaves it
/// there, as Python does.
pub fn mark_functional_review_consumed(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
) -> R<()> {
    let feedback_dir = ensure_feedback_dir(repo_root, work_item_id)?;
    let review_rel = path_text(&py_join(&feedback_dir, Path::new("FUNCTIONAL_REVIEW.md")));
    let content_hash = hash_object(git, repo_root, &review_rel)?;
    let marker_rel = resolve_functional_review_consumed_marker_path(repo_root, work_item_id)?;
    let marker_path: PathBuf = py_join(repo_root, &marker_rel);
    let parent = crate::pyfmt::os::py_parent(&marker_path);
    let (tmp, mut file) = make_temp(temp, &parent, ".functional-review-consumed-", ".tmp")?;
    write_flush_fsync(&mut file, format!("{content_hash}\n").as_bytes())
        .map_err(|e| Error::Workflow(crate::pyfmt::os::oserror(&e, None, None)))?;
    drop(file);
    replace(&tmp, &marker_path)?;
    Ok(())
}
