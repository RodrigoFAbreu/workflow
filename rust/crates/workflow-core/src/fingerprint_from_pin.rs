//! The pin-sourced plan-stage `review_content_id` of `workflow_fingerprint.py`: `_snapshot_pin`,
//! `compute_review_content_manifest_plan_stage_from_pin` and
//! `compute_review_content_id_plan_stage_from_pin`. Slice FG2 cases them (plan row 6, "the
//! `*_from_pin` trio"); slice FG1's writer needs the last one for the pinned branch of
//! `write_manifest_with_verified_identifiers` ([`crate::fingerprint_finalize`]). The one copy is
//! here; the work item type and id are `Value`s, because the direct cases pass any decoded value.
//!
//! Each function names the Python function it ports (`scripts/workflow_fingerprint.py` of Workflow
//! 2.29.22 on CPython 3.14). The pin is read the way pathlib reads it ([`crate::pyfmt::os`]:
//! `is_file` follows a link and swallows every error, `stat` and `read_bytes` raise) and git runs
//! through the 4a seam.

use std::os::unix::fs::MetadataExt;
use std::path::Path;

use serde_json::{Map, Value};

use crate::fingerprint::{
    canonical_json, owner_executable, validate_work_item_id, validate_work_item_type,
};
use crate::fingerprint_git::{builtin, PlanClassification, R};
use crate::git::GitRunner;
use crate::git_fingerprint::{core_file_mode_enabled, resolve_base_value};
use crate::pure_state::verifier::git_blob_sha1;
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::py_sorted;
use crate::pyfmt::os::{path_text, py_is_file, py_join, read_bytes};
use crate::pyfmt::py_str_value;
use crate::pyfmt::py_type_name;
use crate::pyfmt::setorder::OrderedSet;
use crate::wferr::{os_error_for_path, Error};

/// `_snapshot_pin(repo_root, pin_dir, rel_path)` (workflow_fingerprint.py:2661): the entry of one
/// pinned file, `{"exists": false, ...}` when `pin_dir / rel_path` is not a regular file (a link
/// to one counts). `core.fileMode` is asked of git before the `stat`, for every file.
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
    let mut entry = Map::new();
    if !py_is_file(&abs_path) {
        entry.insert("exists".into(), Value::Bool(false));
        entry.insert("mode".into(), Value::Null);
        entry.insert("blob".into(), Value::Null);
        return Ok(Value::Object(entry));
    }
    let executable = core_file_mode_enabled(git, repo_root)? && {
        let meta = std::fs::metadata(&abs_path)
            .map_err(|e| os_error_for_path(&e, &path_text(&abs_path)))?;
        owner_executable(i64::from(meta.mode()))
    };
    let mode = if executable { "100755" } else { "100644" };
    let data = read_bytes(&abs_path).map_err(|f| Error::Workflow(f.exception(&abs_path)))?;
    entry.insert("exists".into(), Value::Bool(true));
    entry.insert("mode".into(), Value::String(mode.into()));
    entry.insert("blob".into(), Value::String(git_blob_sha1(&data)));
    Ok(Value::Object(entry))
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
    class: &PlanClassification,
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
        .map_err(|e| Error::Workflow(crate::errors::WorkflowError::from_json_error(&e)))?;
    Ok((sha256_hex(&bytes), projection))
}
