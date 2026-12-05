//! `apply_plan_approval` (slice 3c-4a): `/approve-review plan`'s state-write step, with the
//! plan-amendment reconciliation it folds in (`D-Plan-Amendment-4`).
//!
//! The state, the work item, its `amendment_history` and the registries are decoded JSON a hand
//! edit may have broken: a wrong type raises the exception CPython raises, at the same point
//! (D-011). The function never changes its input; it answers a modified copy.

use serde_json::{Map, Value};

use super::anchors::{assert_post_registry_well_formed, validate_post_anchor_coverage};
use super::raise;
use super::reconcile::reconcile_checkpoints_after_amendment;
use super::registry::validate_registry_topological_order;
use super::review_stages::py_plus_one;
use super::validate_leaf::{get, in_frozenset, validate_approval_record};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_get, py_subscript};
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_truthy, py_type_name};

/// `amendment_history[-1]` of a truthy value: the last element of a list, the last character of a
/// string, `KeyError: -1` for a dict, `TypeError` for a number.
fn last_of(history: &Value) -> Result<Value, WorkflowError> {
    match history {
        Value::Array(items) => Ok(items.last().expect("truthy").clone()),
        Value::String(text) => Ok(Value::String(
            text.chars().last().expect("truthy").to_string(),
        )),
        Value::Object(_) => Err(WorkflowError::builtin("KeyError", "-1")),
        other => Err(WorkflowError::builtin(
            "TypeError",
            format!("'{}' object is not subscriptable", py_type_name(other)),
        )),
    }
}

/// `apply_plan_approval(state, work_item_id, record, now, *, pre_registry=None,
/// pre_plan_text=None, post_registry=None, post_plan_text=None)` (line 14704): sets
/// `plan_approval` and moves the work item to `IMPLEMENTING`. A two-stage item is approvable only
/// at `AWAITING_PLAN_APPROVAL` (`PlanApprovalPhaseError`). A work item with an open amendment (the
/// last `amendment_history` entry has no `resolved_at_plan_revision`) needs all four
/// reconciliation inputs; its checkpoints are then reconciled and the entry is resolved with the
/// outcome and the approved content id. A re-run reconciliation (a pre-side input against an
/// already resolved amendment) is `AmendmentAlreadyResolvedError`.
#[allow(clippy::too_many_arguments)]
pub fn apply_plan_approval(
    state: &Value,
    work_item_id: &str,
    record: &Value,
    now: &str,
    pre_registry: Option<&Value>,
    pre_plan_text: Option<&str>,
    post_registry: Option<&Value>,
    post_plan_text: Option<&str>,
) -> Result<Value, WorkflowError> {
    validate_approval_record(record, &Value::from("plan"))?;
    let mut new_state = state.clone();
    py_subscript(py_subscript(&new_state, "work_items")?, work_item_id)?;
    let work_item = new_state
        .get_mut("work_items")
        .and_then(|items| items.get_mut(work_item_id))
        .expect("the subscripts above found it");
    let id_repr = py_repr_str(work_item_id);
    let version = get(work_item, "governing_workflow_version")?;
    if in_frozenset(version, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)?
        && get(work_item, "phase")?.as_str() != Some("AWAITING_PLAN_APPROVAL")
    {
        return Err(raise(
            "PlanApprovalPhaseError",
            format!(
                "{id_repr} is at {}, not AWAITING_PLAN_APPROVAL -- a two-stage plan approval is \
                 applied only after the manual external stage's own APPROVE for the current \
                 content; nothing was written",
                py_repr_value(get(work_item, "phase")?)
            ),
        ));
    }
    let history = get(work_item, "amendment_history")?;
    let amendment_history = if py_truthy(history) {
        history.clone()
    } else {
        Value::Array(Vec::new())
    };
    let pre_side_supplied = pre_registry.is_some() || pre_plan_text.is_some();
    if py_truthy(&amendment_history) {
        let last = last_of(&amendment_history)?;
        let resolved = get(&last, "resolved_at_plan_revision")?;
        if !resolved.is_null() && pre_side_supplied {
            return Err(raise(
                "AmendmentAlreadyResolvedError",
                format!(
                    "{work_item_id}'s last amendment_history entry is already resolved at \
                     plan_revision {} -- refusing a re-run reconciliation",
                    py_repr_value(resolved)
                ),
            ));
        }
    }
    let has_open_amendment = py_truthy(&amendment_history)
        && get(&last_of(&amendment_history)?, "resolved_at_plan_revision")?.is_null();
    if has_open_amendment {
        let missing: Vec<String> = [
            ("pre_registry", pre_registry.is_none()),
            ("pre_plan_text", pre_plan_text.is_none()),
            ("post_registry", post_registry.is_none()),
            ("post_plan_text", post_plan_text.is_none()),
        ]
        .iter()
        .filter(|(_, absent)| *absent)
        .map(|(name, _)| py_repr_str(name))
        .collect();
        if !missing.is_empty() {
            return Err(raise(
                "AmendmentReconciliationInputsMissingError",
                format!(
                    "{work_item_id} has an open amendment -- reconciliation requires all of \
                     pre_registry/pre_plan_text/post_registry/post_plan_text; missing: [{}]",
                    missing.join(", ")
                ),
            ));
        }
        let (pre_registry, post_registry) =
            (pre_registry.expect("given"), post_registry.expect("given"));
        let (pre_plan_text, post_plan_text) = (
            pre_plan_text.expect("given"),
            post_plan_text.expect("given"),
        );
        assert_post_registry_well_formed(work_item_id, post_registry)?;
        validate_post_anchor_coverage(post_plan_text, post_registry)?;
        validate_registry_topological_order(post_registry)?;
        let empty = Value::Object(Map::new());
        let checkpoints = py_get(work_item, "checkpoints")?.unwrap_or(&empty);
        let reconciliation = reconcile_checkpoints_after_amendment(
            pre_registry,
            post_registry,
            pre_plan_text,
            post_plan_text,
            checkpoints,
        )?;
        let dropped = reconciliation["dropped"].as_array().expect("a list");
        let map = work_item
            .as_object_mut()
            .expect("a dict: it was read with .get");
        map.insert(
            "checkpoints".to_owned(),
            reconciliation["checkpoints"].clone(),
        );
        for field in ["current_checkpoint_id", "last_completed_checkpoint_id"] {
            let current = map.get(field).unwrap_or(&Value::Null);
            if dropped.iter().any(|d| py_eq(current, d)) {
                map.insert(field.to_owned(), Value::Null);
            }
        }
        let mut resolved_entry = last_of(&amendment_history)?;
        let entry = resolved_entry
            .as_object_mut()
            .expect("a dict: it was read with .get");
        entry.insert(
            "resolved_at_plan_revision".to_owned(),
            map.get("plan_revision").cloned().unwrap_or(Value::Null),
        );
        entry.insert(
            "reconciliation_outcome".to_owned(),
            reconciliation["outcome"].clone(),
        );
        entry.insert(
            "resolved_review_content_id".to_owned(),
            py_subscript(record, "approved_review_content_id")?.clone(),
        );
        let mut rebuilt = amendment_history.as_array().expect("a list").clone();
        rebuilt.pop();
        rebuilt.push(resolved_entry);
        map.insert("amendment_history".to_owned(), Value::Array(rebuilt));
    }
    let revision = py_get(work_item, "state_revision")?
        .cloned()
        .unwrap_or_else(|| Value::from(1));
    let map = work_item
        .as_object_mut()
        .expect("a dict: it was read with .get");
    map.insert("plan_approval".to_owned(), record.clone());
    map.insert("phase".to_owned(), Value::from("IMPLEMENTING"));
    map.insert("state_revision".to_owned(), py_plus_one(&revision)?);
    map.insert("last_transition".to_owned(), Value::from(now));
    Ok(new_state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record() -> Value {
        json!({"status": "CURRENT", "basis": "EXTERNAL_APPROVE", "reviewed_content_commit": null,
               "reviewed_bundle_id": "b", "approved_review_content_id": "c",
               "review_content_manifest": [], "user_confirmation": "ok"})
    }

    fn state(item: Value) -> Value {
        json!({"work_items": {"wi": item}})
    }

    fn apply(item: Value, extra: Option<(&Value, &str, &Value, &str)>) -> Result<Value, String> {
        let (pre, pre_text, post, post_text) = match extra {
            Some((a, b, c, d)) => (Some(a), Some(b), Some(c), Some(d)),
            None => (None, None, None, None),
        };
        apply_plan_approval(
            &state(item),
            "wi",
            &record(),
            "now",
            pre,
            pre_text,
            post,
            post_text,
        )
        .map_err(|e| e.frame_text())
    }

    #[test]
    fn a_plain_approval_writes_four_fields_in_place() {
        let item = json!({"work_item_id": "wi", "phase": "AWAITING_PLAN_APPROVAL",
                          "governing_workflow_version": "2.2", "state_revision": 4, "z": 1});
        let out = apply(item, None).unwrap();
        let wi = &out["work_items"]["wi"];
        assert_eq!(wi["phase"], "IMPLEMENTING");
        assert_eq!(wi["state_revision"], 5);
        assert_eq!(wi["last_transition"], "now");
        let keys: Vec<&str> = wi.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "work_item_id",
                "phase",
                "governing_workflow_version",
                "state_revision",
                "z",
                "plan_approval",
                "last_transition"
            ]
        );
    }

    #[test]
    fn a_two_stage_item_is_approvable_only_at_the_approval_phase() {
        let item = json!({"phase": "IMPLEMENTING", "governing_workflow_version": "2.1"});
        assert!(apply(item, None).unwrap_err().starts_with(
            "PlanApprovalPhaseError: 'wi' is at 'IMPLEMENTING', not AWAITING_PLAN_APPROVAL"
        ));
    }

    #[test]
    fn a_resolved_amendment_refuses_a_pre_side_input_only() {
        let history = json!([{"resolved_at_plan_revision": 2}]);
        let item = json!({"governing_workflow_version": "1", "amendment_history": history});
        let reg = json!({"checkpoints": []});
        let refused = apply(item.clone(), Some((&reg, "", &Value::Null, "")));
        assert_eq!(
            refused.unwrap_err(),
            "AmendmentAlreadyResolvedError: wi's last amendment_history entry is already \
             resolved at plan_revision 2 -- refusing a re-run reconciliation"
        );
        assert!(apply(item, None).is_ok());
    }

    #[test]
    fn an_open_amendment_needs_all_four_inputs_and_reconciles() {
        let item = json!({"governing_workflow_version": "1", "plan_revision": 3,
                          "amendment_history": [{"seq": 1, "resolved_at_plan_revision": null}],
                          "checkpoints": {"CP1": {"status": "COMPLETE"}, "CP2": {"status": "COMPLETE"}},
                          "current_checkpoint_id": "CP2"});
        assert_eq!(
            apply(item.clone(), None).unwrap_err(),
            "AmendmentReconciliationInputsMissingError: wi has an open amendment -- \
             reconciliation requires all of pre_registry/pre_plan_text/post_registry/\
             post_plan_text; missing: ['pre_registry', 'pre_plan_text', 'post_registry', \
             'post_plan_text']"
        );
        let pre = json!({"checkpoints": [{"id": "CP1"}, {"id": "CP2"}]});
        let post = json!({"checkpoints": [{"id": "CP1"}]});
        let out = apply(
            item,
            Some((
                &pre,
                "<!-- CP1 -->a<!-- /CP1 -->",
                &post,
                "<!-- CP1 -->a<!-- /CP1 -->",
            )),
        )
        .unwrap();
        let wi = &out["work_items"]["wi"];
        assert_eq!(wi["checkpoints"], json!({"CP1": {"status": "COMPLETE"}}));
        assert_eq!(wi["current_checkpoint_id"], Value::Null);
        assert_eq!(
            wi["amendment_history"],
            json!([{"seq": 1, "resolved_at_plan_revision": 3,
                    "reconciliation_outcome": {"CP1": "retained", "CP2": "dropped"},
                    "resolved_review_content_id": "c"}])
        );
    }

    #[test]
    fn a_history_that_is_not_a_list_fails_where_python_does() {
        let err = |history: Value| {
            apply(
                json!({"governing_workflow_version": "1", "amendment_history": history}),
                None,
            )
            .unwrap_err()
        };
        assert_eq!(err(json!({"a": 1})), "KeyError: -1");
        assert_eq!(
            err(json!("abc")),
            "AttributeError: 'str' object has no attribute 'get'"
        );
        assert_eq!(
            err(json!(5)),
            "TypeError: 'int' object is not subscriptable"
        );
    }
}
