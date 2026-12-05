//! A work item's registry-derived completion (slice 3c-4a): whether its own registry is
//! terminal, the authoritative load of that registry, the plan-approval coverage check it needs,
//! the children of a work item, the route text of `IncompleteOwnCheckpointsError` and
//! `resume_implementation_state`.
//!
//! The work item, the state and the persisted manifest are decoded JSON a hand edit may have
//! broken: a wrong type raises the exception CPython raises, at the same point (D-011). The
//! registry file is read from the working tree; its path is validated through the git-reaching
//! `validate_plan_stage_metadata_path`, so the functions that load it take the [`GitRunner`] seam.

use std::path::Path;

use serde_json::Value;

use super::checkpoint::select_next_checkpoint;
use super::confirmation::validate_user_only_confirmation;
use super::raise;
use super::review_stages::py_plus_one;
use super::validate_leaf::{
    describe_malformed_review_content_manifest_shape, get, in_frozenset, repr_sorted,
};
use super::validate_state::registry_path_text;
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::fingerprint_worktree::snapshot_worktree;
use crate::git::GitRunner;
use crate::git_fingerprint::validate_plan_stage_metadata_path;
use crate::pyfmt::ops::{py_get, py_items, py_subscript};
use crate::pyfmt::os::{path_text, py_join, read_text, ReadTextFail};
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_str_value, py_truthy, py_type_name};
use crate::pyjson::{loads, LoadsError};
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// `incomplete_children(state, work_item_id)` (line 11369): the ids, in insertion order, of the
/// work items naming `work_item_id` as their `parent_work_item_id` whose phase is not terminal.
pub fn incomplete_children(
    state: &Value,
    work_item_id: &str,
) -> Result<Vec<String>, WorkflowError> {
    let empty = Value::Object(serde_json::Map::new());
    let items = py_get(state, "work_items")?.unwrap_or(&empty);
    let mut out = Vec::new();
    for (child_id, child) in py_items(items)? {
        let parent = get(child, "parent_work_item_id")?;
        if py_eq(parent, &Value::from(work_item_id))
            && !in_frozenset(get(child, "phase")?, c::TERMINAL_PHASES)?
        {
            out.push(child_id.clone());
        }
    }
    Ok(out)
}

/// `registry_completion_status(work_item, registry)` (line 11382): `(is_terminal,
/// outstanding_checkpoint_id)`. Terminal when `select_next_checkpoint` answers `None`; otherwise
/// the id it selects, or the one `NoCheckpointReadyError` names. An id that is itself `None`
/// reads as terminal, as in Python.
pub fn registry_completion_status(
    work_item: &Value,
    registry: &Value,
) -> Result<(bool, Value), WorkflowError> {
    match select_next_checkpoint(work_item, registry) {
        Ok(Some(id)) if !id.is_null() => Ok((false, id)),
        Ok(_) => Ok((true, Value::Null)),
        Err(e) if e.is_a("NoCheckpointReadyError") => {
            let id = match e.attr("checkpoint_id") {
                Some(crate::errors::Attr::Json(v)) => v.clone(),
                Some(crate::errors::Attr::Str(s)) => Value::String(s.clone()),
                _ => Value::Null,
            };
            Ok((false, id))
        }
        Err(e) => Err(e),
    }
}

/// `_assert_registry_covered_by_current_plan_approval(repo_root, work_item, registry_path)`
/// (line 11531): the registry the completion status is about to trust is the one the current
/// plan approval covers. The work item needs a `CURRENT` plan approval with a well-shaped
/// `review_content_manifest` naming `registry_path`, and every manifest path must be in the
/// working tree exactly as approved; anything else is `StalePlanApprovalRegistryReadError`.
pub fn assert_registry_covered_by_current_plan_approval(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
    registry_path: &Value,
) -> R<()> {
    let stale = |m: String| Error::workflow("StalePlanApprovalRegistryReadError", m);
    let work_item_id = py_subscript(work_item, "work_item_id")?;
    let id_repr = py_repr_value(work_item_id);
    let plan_approval = get(work_item, "plan_approval")?;
    if plan_approval.is_null() || get(plan_approval, "status")?.as_str() != Some("CURRENT") {
        return Err(stale(format!(
            "work_items[{id_repr}] has no CURRENT plan_approval -- registry-derived completion \
             cannot be trusted"
        )));
    }
    let raw = get(plan_approval, "review_content_manifest")?;
    if let Some(shape_error) = describe_malformed_review_content_manifest_shape(raw) {
        return Err(stale(format!(
            "work_items[{id_repr}].plan_approval.review_content_manifest is malformed, cannot be \
             trusted for registry-derived completion: {shape_error}"
        )));
    }
    let manifest: &[Value] = raw.as_array().map_or(&[], Vec::as_slice);
    let mut named = false;
    for entry in manifest {
        if py_eq(get(entry, "path")?, registry_path) {
            named = true;
            break;
        }
    }
    if !named {
        return Err(stale(format!(
            "work_items[{id_repr}].registry_path {} is not named in the current \
             plan_approval.review_content_manifest -- cannot prove the read registry bytes are \
             plan-approved",
            py_repr_value(registry_path)
        )));
    }
    for entry in manifest {
        let path = get(entry, "path")?;
        let live_snapshot = snapshot_worktree(git, repo_root, path)?;
        let mut approved = serde_json::Map::new();
        for field in ["exists", "mode", "blob"] {
            approved.insert(field.to_owned(), get(entry, field)?.clone());
        }
        let approved_snapshot = Value::Object(approved);
        if !py_eq(&live_snapshot, &approved_snapshot) {
            return Err(stale(format!(
                "work_items[{id_repr}]'s plan-stage protected path {} live state {} does not \
                 match the current plan_approval's recorded manifest entry {} -- \
                 registry-derived completion cannot be trusted while any plan-stage protected \
                 document carries unapproved content, even when {} itself is unchanged",
                py_repr_value(path),
                py_repr_value(&live_snapshot),
                py_repr_value(&approved_snapshot),
                py_repr_value(registry_path)
            )));
        }
    }
    Ok(())
}

/// `_load_authoritative_registry_or_none(repo_root, work_item, *,
/// require_plan_approval_coverage=True)` (line 11454): the work item's own registry, read from
/// the working tree, `None` for a registry-less item. A path that fails the safe-path check, a
/// file that is missing, unreadable, not JSON or not an object, or one declaring another
/// `work_item_id` is `RegistryCoverageError`; with `require_plan_approval_coverage` the registry
/// must also be the one the current plan approval covers.
pub fn load_authoritative_registry_or_none(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
    require_plan_approval_coverage: bool,
) -> R<Option<Value>> {
    let work_item_id = py_subscript(work_item, "work_item_id")?;
    let registry_path = get(work_item, "registry_path")?;
    if registry_path.is_null() {
        return Ok(None);
    }
    let coverage = |m: String| Error::workflow("RegistryCoverageError", m);
    let id_repr = py_repr_value(work_item_id);
    let path_repr = py_repr_value(registry_path);
    let rel = registry_path_text(registry_path)?;
    if let Err(exc) = validate_plan_stage_metadata_path(git, repo_root, "registry_path", rel, None)
    {
        if matches!(&exc, Error::Workflow(w) if w.is_a("InvalidPlanStageMetadataPathError")) {
            return Err(coverage(format!(
                "work_items[{id_repr}].registry_path {path_repr} failed safe-path resolution: {}",
                exc.message()
            )));
        }
        return Err(exc);
    }
    let full = py_join(repo_root, Path::new(rel));
    let text = match read_text(&full) {
        Ok(t) => t,
        Err(ReadTextFail::Os(_)) => {
            return Err(coverage(format!(
                "work_items[{id_repr}].registry_path {path_repr} does not exist or is \
                 unreadable at {}",
                path_text(&full)
            )))
        }
        Err(ReadTextFail::Decode(e)) => {
            return Err(Error::builtin("UnicodeDecodeError", e.to_string()))
        }
    };
    let data = match loads(&text) {
        Ok(v) => v,
        Err(LoadsError::Decode(m)) => {
            return Err(coverage(format!(
                "work_items[{id_repr}].registry_path {path_repr} is not valid JSON: {m}"
            )))
        }
        Err(other) => return Err(Error::from(other)),
    };
    if !data.is_object() {
        return Err(coverage(format!(
            "work_items[{id_repr}].registry_path {path_repr} does not contain a JSON object \
             (found {})",
            py_type_name(&data)
        )));
    }
    let registry_work_item_id = get(&data, "work_item_id")?;
    if !py_eq(registry_work_item_id, work_item_id) {
        return Err(coverage(format!(
            "work_items[{id_repr}].registry_path {path_repr} declares work_item_id {}, expected \
             {id_repr}",
            py_repr_value(registry_work_item_id)
        )));
    }
    if require_plan_approval_coverage {
        assert_registry_covered_by_current_plan_approval(git, repo_root, work_item, registry_path)?;
    }
    Ok(Some(data))
}

/// `resolve_own_registry_completion_status(repo_root, work_item)` (line 11413): the work item's
/// own registry resolved, loaded and covered by the plan approval, then
/// [`registry_completion_status`]; `(true, None)` for a registry-less item.
pub fn resolve_own_registry_completion_status(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
) -> R<(bool, Value)> {
    match load_authoritative_registry_or_none(git, repo_root, work_item, true)? {
        None => Ok((true, Value::Null)),
        Some(registry) => Ok(registry_completion_status(work_item, &registry)?),
    }
}

/// `_incomplete_own_checkpoints_route(work_item)` (line 13689): the phase- and version-aware way
/// forward `IncompleteOwnCheckpointsError` names.
pub fn incomplete_own_checkpoints_route(work_item: &Value) -> Result<String, WorkflowError> {
    let finding = "for a functional-review finding, use /apply-functional-review -- its bounded \
                   branch for a same-scope fix, or its broad branch, which creates a remediation \
                   child work item, for new or wider scope";
    let phase = get(work_item, "phase")?;
    let version = get(work_item, "governing_workflow_version")?;
    if phase.as_str() == Some("IMPLEMENTING") {
        return Ok(format!(
            "Finish it with /milestone-implement if it is still part of this milestone; {finding}"
        ));
    }
    if version.as_str() == Some("1") {
        return Ok(format!(
            "No command completes a checkpoint of a governing-\"1\" item, and the item cannot be \
             accepted until its registry is terminal (a residual of v2.6.0-003); {finding}"
        ));
    }
    Ok(format!(
        "No command completes a checkpoint from {}, so /milestone-implement cannot finish it. A \
         2.1/2.2 item with a CURRENT plan approval can be returned to IMPLEMENTING with the \
         user-only /resume-implementation; {finding}",
        py_str_value(phase)
    ))
}

/// `resume_implementation_state(state, repo_root, work_item_id, now, user_confirmation)` (line
/// 19113): the pure check-and-write of `/resume-implementation`. Refuses, in this order: a bad
/// confirmation, an unknown item or a phase other than `AWAITING_FUNCTIONAL_REVIEW`
/// (`ResumeImplementationWrongPhaseError`), a version other than `2.1`/`2.2`
/// (`ResumeImplementationUnsupportedVersionError`), a registry that is not the approved one or a
/// terminal one (`ResumeImplementationRegistryTerminalError`), and a missing
/// `technical_approval` (`ResumeWithoutTechnicalApprovalError`). Writes `IMPLEMENTING`, the
/// record's `STALE` status, the revision and the transition time, and nothing else.
pub fn resume_implementation_state(
    git: &dyn GitRunner,
    state: &Value,
    repo_root: &Path,
    work_item_id: &str,
    now: &str,
    user_confirmation: &Value,
) -> R<Value> {
    validate_user_only_confirmation(
        user_confirmation,
        &Value::from(work_item_id),
        &Value::from("resumption"),
    )?;
    let items = get(state, "work_items")?;
    let empty = Value::Object(serde_json::Map::new());
    let items = if py_truthy(items) { items } else { &empty };
    let work_item = py_get(items, work_item_id)?.unwrap_or(&Value::Null);
    if !work_item.is_object() {
        return Err(raise(
            "ResumeImplementationWrongPhaseError",
            format!("{} names no work item", py_repr_str(work_item_id)),
        )
        .into());
    }
    let phase = get(work_item, "phase")?;
    if phase.as_str() != Some("AWAITING_FUNCTIONAL_REVIEW") {
        return Err(raise(
            "ResumeImplementationWrongPhaseError",
            format!(
                "{} is at phase {}, not AWAITING_FUNCTIONAL_REVIEW -- a resume only leaves the \
                 functional gate",
                py_repr_str(work_item_id),
                py_repr_value(phase)
            ),
        )
        .into());
    }
    let version = get(work_item, "governing_workflow_version")?;
    if !in_frozenset(version, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)? {
        return Err(raise(
            "ResumeImplementationUnsupportedVersionError",
            format!(
                "{} is governed by {}; a resume is defined for {} only",
                py_repr_str(work_item_id),
                py_repr_value(version),
                repr_sorted(c::TWO_STAGE_PLAN_REVIEW_VERSIONS)
            ),
        )
        .into());
    }
    let (terminal, outstanding) =
        resolve_own_registry_completion_status(git, repo_root, work_item)?;
    if terminal {
        return Err(raise(
            "ResumeImplementationRegistryTerminalError",
            format!(
                "{} has no outstanding checkpoint -- there is nothing to resume",
                py_repr_str(work_item_id)
            ),
        )
        .into());
    }
    if !get(work_item, "technical_approval")?.is_object() {
        return Err(raise(
            "ResumeWithoutTechnicalApprovalError",
            format!(
                "{} has no technical_approval record to mark STALE (checkpoint {} is \
                 outstanding)",
                py_repr_str(work_item_id),
                py_str_value(&outstanding)
            ),
        )
        .into());
    }
    let mut new_state = state.clone();
    let new_item = new_state
        .get_mut("work_items")
        .and_then(|items| items.get_mut(work_item_id))
        .and_then(Value::as_object_mut)
        .expect("the item was read from this state");
    let revision = new_item
        .get("state_revision")
        .cloned()
        .unwrap_or_else(|| Value::from(1));
    new_item.insert("phase".to_owned(), Value::from("IMPLEMENTING"));
    if let Some(Value::Object(record)) = new_item.get_mut("technical_approval") {
        record.insert("status".to_owned(), Value::from("STALE"));
    }
    new_item.insert("state_revision".to_owned(), py_plus_one(&revision)?);
    new_item.insert("last_transition".to_owned(), Value::from(now));
    Ok(new_state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::FakeGit;
    use serde_json::json;

    fn msg<T>(r: R<T>) -> String {
        r.err()
            .map(|e| format!("{}: {}", e.class_name(), e.message()))
            .unwrap_or_default()
    }

    #[test]
    fn children_in_insertion_order_without_the_terminal_ones() {
        let state = json!({"work_items": {
            "z": {"parent_work_item_id": "p", "phase": "X"},
            "a": {"parent_work_item_id": "p", "phase": "MILESTONE_COMPLETE"},
            "m": {"parent_work_item_id": "p"},
            "o": {"parent_work_item_id": "q", "phase": []}}});
        assert_eq!(incomplete_children(&state, "p").unwrap(), ["z", "m"]);
    }

    #[test]
    fn a_none_id_reads_as_terminal() {
        let wi = json!({});
        let reg = json!({"checkpoints": [{"id": null}]});
        assert_eq!(
            registry_completion_status(&wi, &reg).unwrap(),
            (true, Value::Null)
        );
        let reg = json!({"checkpoints": [{"id": 5}]});
        assert_eq!(
            registry_completion_status(&wi, &reg).unwrap(),
            (false, json!(5))
        );
        let reg = json!({"checkpoints": [{"id": "a", "depends_on": ["b"]}]});
        assert_eq!(
            registry_completion_status(&wi, &reg).unwrap(),
            (false, json!("a"))
        );
    }

    #[test]
    fn the_route_names_the_phase_and_the_version() {
        let route = |wi: Value| incomplete_own_checkpoints_route(&wi).unwrap();
        assert!(route(json!({"phase": "IMPLEMENTING"}))
            .starts_with("Finish it with /milestone-implement"));
        assert!(
            route(json!({"phase": "X", "governing_workflow_version": "1"}))
                .starts_with("No command completes a checkpoint of a governing-\"1\" item")
        );
        assert!(
            route(json!({"phase": "X"})).starts_with("No command completes a checkpoint from X, ")
        );
        assert!(route(json!({})).starts_with("No command completes a checkpoint from None, "));
    }

    #[test]
    fn a_registry_less_item_is_terminal_without_a_git_call() {
        let git = FakeGit::new();
        let wi = json!({"work_item_id": "wi", "registry_path": null});
        let out = resolve_own_registry_completion_status(&git, Path::new("."), &wi).unwrap();
        assert_eq!(out, (true, Value::Null));
        assert!(git.calls().is_empty());
    }

    #[test]
    fn only_a_path_refusal_is_a_coverage_error() {
        use crate::git::RunFailure;
        let dir = crate::testdir::TestDir::new("3c4a-load");
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("docs/registry.json"), "{}").unwrap();
        let git = FakeGit::new();
        git.push(Err(RunFailure::Spawn(crate::git::SpawnError {
            errno: 2,
            filename_repr: "'git'".to_owned(),
        })));
        let wi = json!({"work_item_id": "wi", "registry_path": "docs/registry.json"});
        let e = load_authoritative_registry_or_none(&git, &dir, &wi, false).unwrap_err();
        assert_ne!(e.class_name(), "RegistryCoverageError");
        let wi = json!({"work_item_id": "wi", "registry_path": "docs/none.json"});
        let e = load_authoritative_registry_or_none(&git, &dir, &wi, false).unwrap_err();
        assert_eq!(e.class_name(), "RegistryCoverageError");
    }

    #[test]
    fn resume_refuses_in_python_order() {
        let git = FakeGit::new();
        let run = |state: Value, conf: &str| {
            msg(resume_implementation_state(
                &git,
                &state,
                Path::new("."),
                "wi",
                "now",
                &json!(conf),
            ))
        };
        let item = |phase: &str, version: &str| {
            json!({"work_items": {"wi": {"work_item_id": "wi", "phase": phase, "governing_workflow_version": version,
                                          "registry_path": null}}})
        };
        assert!(run(item("X", "2.2"), "").starts_with("UserConfirmationRejectedError: "));
        assert_eq!(
            run(json!({}), "resumption wi"),
            "ResumeImplementationWrongPhaseError: 'wi' names no work item"
        );
        assert_eq!(
            run(item("X", "2.2"), "resumption wi"),
            "ResumeImplementationWrongPhaseError: 'wi' is at phase 'X', not \
             AWAITING_FUNCTIONAL_REVIEW -- a resume only leaves the functional gate"
        );
        assert_eq!(
            run(item("AWAITING_FUNCTIONAL_REVIEW", "1"), "resumption wi"),
            "ResumeImplementationUnsupportedVersionError: 'wi' is governed by '1'; a resume is \
             defined for ['2.1', '2.2'] only"
        );
        assert_eq!(
            run(item("AWAITING_FUNCTIONAL_REVIEW", "2.2"), "resumption wi"),
            "ResumeImplementationRegistryTerminalError: 'wi' has no outstanding checkpoint -- \
             there is nothing to resume"
        );
    }
}
