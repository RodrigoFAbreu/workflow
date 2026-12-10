//! The worktree-source review-content functions of `workflow_fingerprint.py` (port step 2c-gamma):
//! the final on-disk state of a protected path (`_snapshot_worktree`), the plan-stage and
//! implementation-stage manifests and `review_content_id`s computed over the working tree, and the
//! worktree classification gate. The commit-source counterparts are in [`crate::fingerprint_git`]
//! (steps 2c-alpha and 2c-beta); everything they ported is reused here, never re-ported.
//!
//! Each function names the Python function it ports (`scripts/workflow_fingerprint.py` of Workflow
//! 2.29.17 on CPython 3.14). The file system is read the way pathlib reads it ([`crate::pyfmt::os`]:
//! `is_symlink`, `exists` and `is_file` swallow every error, `os.readlink` and `stat` raise) and git runs
//! through the 4a seam with the argv, environment, working directory and call order of the Python.
//! See `docs/FINGERPRINT_GIT.md`, "Step 2c-gamma".

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use serde_json::{Map, Value};

use crate::fingerprint::{
    canonical_json, classify_path, naming_work_item, validate_work_item_type,
};
use crate::fingerprint_git::{
    builtin, changed_tracked_paths, implementation_stage_protected_changed_paths,
    resolve_plan_stage_metadata, untracked_paths, valid_id, wf, ImplementationClassification,
    PlanClassification, R,
};
use crate::git::GitRunner;
use crate::git_fingerprint::{
    core_file_mode_enabled, hash_blob_bytes, hash_object, resolve_base_value,
};
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::py_sorted;
use crate::pyfmt::os::{py_exists, py_is_file, py_is_symlink, py_join, str_units};
use crate::pyfmt::py_type_name;
use crate::pyfmt::setorder::OrderedSet;
use crate::wferr::{os_error_for_path, Error};

/// `{"exists", "mode", "blob"}`.
fn entry(exists: bool, mode: Option<&str>, blob: Option<String>) -> Value {
    let mut m = Map::new();
    m.insert("exists".into(), Value::Bool(exists));
    m.insert(
        "mode".into(),
        mode.map_or(Value::Null, |s| Value::String(s.into())),
    );
    m.insert("blob".into(), blob.map_or(Value::Null, Value::String));
    Value::Object(m)
}

/// `{"path": path, **snapshot}`, the manifest entry.
fn manifest_entry(path: Value, snapshot: Value) -> Value {
    let mut item = Map::new();
    item.insert("path".into(), path);
    if let Value::Object(fields) = snapshot {
        item.extend(fields);
    }
    Value::Object(item)
}

/// `os.readlink(path).encode()`: `os.readlink` returns the target as a `str` decoded with
/// `surrogateescape`, and the strict UTF-8 `encode()` refuses a byte that was not UTF-8: the error
/// names the first run of such bytes by code point position.
pub(crate) fn encode_link_target(target: &[u8]) -> R<Vec<u8>> {
    let units = str_units(target);
    let escaped = |u: u32| (0xdc80..=0xdcff).contains(&u);
    let Some(start) = units.iter().position(|u| escaped(*u)) else {
        return Ok(target.to_vec());
    };
    let end = start + units[start..].iter().take_while(|u| escaped(**u)).count();
    let message = if end - start == 1 {
        format!(
            "'utf-8' codec can't encode character '\\u{:04x}' in position {start}: surrogates not allowed",
            units[start]
        )
    } else {
        format!(
            "'utf-8' codec can't encode characters in position {start}-{}: surrogates not allowed",
            end - 1
        )
    };
    Err(builtin("UnicodeEncodeError", message))
}

/// `_snapshot_worktree(repo_root, rel_path)` (workflow_fingerprint.py:1599): the final on-disk
/// state of one path: a link is mode `120000` over the hash of its target text (never the file it
/// names), an absent path is `exists: false`, anything but a regular file is
/// `UnsupportedPathTypeError`, and a regular file is `100755` only when git honours the executable
/// bit (`core.fileMode`, asked of git first) and the owner-execute bit is set, over `git
/// hash-object -- <path>`. `rel_path` is any decoded value: `repo_root / rel_path` is a
/// `TypeError` for anything but a `str`.
pub fn snapshot_worktree(git: &dyn GitRunner, repo_root: &Path, rel_path: &Value) -> R<Value> {
    let Value::String(rel) = rel_path else {
        return Err(builtin(
            "TypeError",
            format!(
                "unsupported operand type(s) for /: 'PosixPath' and '{}'",
                py_type_name(rel_path)
            ),
        ));
    };
    let abs_path = py_join(repo_root, Path::new(rel));
    if py_is_symlink(&abs_path) {
        let target = std::fs::read_link(&abs_path)
            .map_err(|e| os_error_for_path(&e, &crate::pyfmt::os::path_text(&abs_path)))?;
        let bytes = encode_link_target(target.as_os_str().as_bytes())?;
        let blob = hash_blob_bytes(git, repo_root, &bytes)?;
        return Ok(entry(true, Some("120000"), Some(blob)));
    }
    if !py_exists(&abs_path) {
        return Ok(entry(false, None, None));
    }
    if !py_is_file(&abs_path) {
        return Err(wf("UnsupportedPathTypeError", rel.clone()));
    }
    let executable = core_file_mode_enabled(git, repo_root)? && {
        let meta = std::fs::metadata(&abs_path)
            .map_err(|e| os_error_for_path(&e, &crate::pyfmt::os::path_text(&abs_path)))?;
        meta.mode() & 0o100 != 0
    };
    let mode = if executable { "100755" } else { "100644" };
    let blob = hash_object(git, repo_root, rel)?;
    Ok(entry(true, Some(mode), Some(blob)))
}

/// `assert_all_changed_paths_classified_worktree(repo_root, base_full, protected, excluded_paths,
/// excluded_prefixes)` (workflow_fingerprint.py:1561): every path changed from `base` to the
/// working tree, or untracked and not ignored, is protected or excluded, checked in sorted order
/// (the tracked listing is read before the untracked one).
pub fn assert_all_changed_paths_classified_worktree(
    git: &dyn GitRunner,
    repo_root: &Path,
    base_full: &str,
    class: &PlanClassification,
) -> R<()> {
    let mut changed = changed_tracked_paths(git, repo_root, base_full)?;
    changed.extend(untracked_paths(git, repo_root)?);
    let protected = class.protected_strs();
    let protected: Vec<&str> = protected.iter().map(String::as_str).collect();
    let excluded_paths = class.excluded_paths.str_keys();
    let excluded_prefixes = class.excluded_prefixes.str_keys();
    for path in changed {
        classify_path(&path, &protected, &excluded_paths, &excluded_prefixes)?;
    }
    Ok(())
}

/// `compute_review_content_manifest_plan_stage_worktree(repo_root, protected)`
/// (workflow_fingerprint.py:1640): one `{path, exists, mode, blob}` entry per protected path, in
/// `sorted()` order, each read from disk; a protected path absent from the working tree is
/// `AbsentProtectedPathError`.
pub fn compute_review_content_manifest_plan_stage_worktree(
    git: &dyn GitRunner,
    repo_root: &Path,
    protected: &OrderedSet,
) -> R<Vec<Value>> {
    let mut manifest = Vec::new();
    for path in py_sorted(&protected.order())? {
        let snapshot = snapshot_worktree(git, repo_root, &path)?;
        if snapshot.get("exists") != Some(&Value::Bool(true)) {
            // `snapshot_worktree` raised for anything but a `str`
            let Value::String(text) = &path else {
                unreachable!("a non-str path raised")
            };
            return Err(wf("AbsentProtectedPathError", text.clone()));
        }
        manifest.push(manifest_entry(path, snapshot));
    }
    Ok(manifest)
}

/// The `except` of `with naming_work_item(work_item_id): ...`.
fn naming<T>(result: R<T>, work_item_id: &str) -> R<T> {
    result.map_err(|e| match e {
        Error::Workflow(w) => Error::Workflow(naming_work_item(w, work_item_id, None)),
        other => other,
    })
}

/// `compute_review_content_id_plan_stage(repo_root, base, work_item_type, work_item_id,
/// plan_revision, protected, excluded_paths, excluded_prefixes)` (workflow_fingerprint.py:1669):
/// the digest and the projection of the plan stage as it is on disk. `base` is any decoded value
/// (`f"{base}^{{commit}}"`; the messages show `repr(base)`).
#[allow(clippy::too_many_arguments)]
pub fn compute_review_content_id_plan_stage(
    git: &dyn GitRunner,
    repo_root: &Path,
    base: &Value,
    work_item_type: &str,
    work_item_id: &str,
    plan_revision: &Value,
    class: &PlanClassification,
) -> R<(String, Value)> {
    valid_id(work_item_id)?;
    validate_work_item_type(&Value::String(work_item_type.to_owned()))?;
    let base_full = resolve_base_value(git, repo_root, base)?;
    let manifest = naming(
        (|| -> R<Vec<Value>> {
            assert_all_changed_paths_classified_worktree(git, repo_root, &base_full, class)?;
            compute_review_content_manifest_plan_stage_worktree(git, repo_root, &class.protected)
        })(),
        work_item_id,
    )?;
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

/// `compute_review_content_id_plan_stage_for_work_item(repo_root, work_item_id, *, base=None)`
/// (workflow_fingerprint.py:1768): the working-tree plan-stage `review_content_id` of a work item,
/// its metadata resolved once from the working tree; `base`, when given, replaces the declared
/// `base_commit`.
pub fn compute_review_content_id_plan_stage_for_work_item(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    base: Option<&str>,
) -> R<(String, Value)> {
    let metadata = resolve_plan_stage_metadata(git, repo_root, work_item_id, None)?;
    let base_to_use = match base {
        Some(b) => Value::String(b.to_owned()),
        None => metadata.base_commit.clone(),
    };
    compute_review_content_id_plan_stage(
        git,
        repo_root,
        &base_to_use,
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

/// `compute_review_content_manifest_implementation_stage_worktree(repo_root, base_full,
/// protected_paths, protected_prefixes, excluded_paths, excluded_prefixes)`
/// (workflow_fingerprint.py:1977): one entry per changed or untracked path that classifies
/// `protected`, in sorted order, read from disk. A deletion is a tombstone entry, never an error.
pub fn compute_review_content_manifest_implementation_stage_worktree(
    git: &dyn GitRunner,
    repo_root: &Path,
    base_full: &str,
    class: &ImplementationClassification,
) -> R<Vec<Value>> {
    let protected = implementation_stage_protected_changed_paths(git, repo_root, base_full, class)?;
    let mut manifest = Vec::new();
    for path in protected {
        let snapshot = snapshot_worktree(git, repo_root, &Value::String(path.clone()))?;
        manifest.push(manifest_entry(Value::String(path), snapshot));
    }
    Ok(manifest)
}

/// `compute_review_content_id_implementation_stage(repo_root, base, work_item_type, work_item_id,
/// protected_paths, protected_prefixes, excluded_paths, excluded_prefixes)`
/// (workflow_fingerprint.py:2021): the digest and the projection of the implementation stage as it
/// is on disk, scoped to what changed since `base`. The projection's four lists are `sorted()` of
/// the mappings' keys, taken after the manifest, outside the work-item naming.
pub fn compute_review_content_id_implementation_stage(
    git: &dyn GitRunner,
    repo_root: &Path,
    base: &Value,
    work_item_type: &str,
    work_item_id: &str,
    class: &ImplementationClassification,
) -> R<(String, Value)> {
    valid_id(work_item_id)?;
    validate_work_item_type(&Value::String(work_item_type.to_owned()))?;
    let base_full = resolve_base_value(git, repo_root, base)?;
    let manifest = naming(
        compute_review_content_manifest_implementation_stage_worktree(
            git, repo_root, &base_full, class,
        ),
        work_item_id,
    )?;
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
