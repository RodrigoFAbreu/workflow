//! `_validate_work_item` and the per-item shape checks it runs (slice 3b): the two review-stage
//! ledgers, the BLOCK pins, the plan-review binding and its consumed-id history, the two state
//! level gate-policy fields. Reference: `workflow_state.py` of Workflow 2.29.17.

use serde_json::{Map, Value};

use super::raise;
use super::validate_gate::GatePolicyChecks;
use super::validate_leaf::{
    get, hex_match_dollar, in_frozenset, is_dict_with_keys, is_plain_int, keys_are,
    normalize_implementation_review_stages, normalize_plan_review_stages, repr_sorted,
    validate_approval_record, validate_ledger_entry_audit, validate_work_item_kind,
};
use super::validate_ledgers::{
    acceptance_satisfaction_errors, optional_findings_errors, reopenings_errors,
};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::fingerprint::{validate_work_item_id, validate_work_item_type};
use crate::fingerprint_constants::FEEDBACK_LAYOUT_VALUES;
use crate::fingerprint_manifest::is_hex_lower;
use crate::pyfmt::ops::{py_contains_str, py_get, py_items, py_subscript, PySet};
use crate::pyfmt::{py_eq, py_repr_list, py_repr_value, py_str_value};

/// `work_item['work_item_id']` (the `KeyError` of a record without one).
fn item_id(work_item: &Value) -> Result<&Value, WorkflowError> {
    py_subscript(work_item, "work_item_id")
}

// ---------------------------------------------------------------------------------------------
// the two review-stage ledgers

/// The shared tail of `_validate_plan_review_stages` and `_validate_implementation_review_stages`:
/// the manual stage needs the local one, and each recorded stage is audited and an `APPROVE`.
fn check_stages(
    work_item: &Value,
    stages: &Map<String, Value>,
    local_name: &str,
    manual_name: &str,
    manual_without_local: &str,
    verdict_class_tail: &str,
) -> Result<(), WorkflowError> {
    let local = stages
        .get(local_name)
        .unwrap_or(&super::validate_leaf::NULL);
    let manual = stages
        .get(manual_name)
        .unwrap_or(&super::validate_leaf::NULL);
    if !manual.is_null() && local.is_null() {
        return Err(raise(
            manual_without_local,
            format!(
                "{}: {manual_name} is recorded while {local_name} is absent",
                py_str_value(item_id(work_item)?)
            ),
        ));
    }
    for (stage_name, stage) in [(local_name, local), (manual_name, manual)] {
        let label = format!("{}.{stage_name}", py_str_value(item_id(work_item)?));
        validate_ledger_entry_audit(&Value::String(label), stage)?;
        if !stage.is_null() {
            let verdict = get(stage, "verdict")?;
            if verdict.as_str() != Some("APPROVE") {
                return Err(raise(
                    "StageVerdictNotApproveError",
                    format!(
                        "{}.{stage_name}.verdict is {}, expected \"APPROVE\" -- only a completed \
                         APPROVE is ever recorded at either stage{verdict_class_tail}",
                        py_str_value(item_id(work_item)?),
                        py_repr_value(verdict)
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// `_validate_plan_review_stages(work_item)`.
pub fn validate_plan_review_stages(work_item: &Value) -> Result<(), WorkflowError> {
    let stages = get(work_item, "plan_review_stages")?;
    if stages.is_null() {
        return Ok(());
    }
    let version = get(work_item, "governing_workflow_version")?;
    if !in_frozenset(version, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)? {
        return Err(raise(
            "PlanReviewStagesInvalidForVersionError",
            format!(
                "{}: plan_review_stages is non-null but governing_workflow_version is {}, \
                 not one of {}",
                py_str_value(item_id(work_item)?),
                py_repr_value(version),
                repr_sorted(c::TWO_STAGE_PLAN_REVIEW_VERSIONS)
            ),
        ));
    }
    let Value::Object(normalized) = normalize_plan_review_stages(stages)? else {
        unreachable!("normalisation yields a dict")
    };
    check_stages(
        work_item,
        &normalized,
        c::LOCAL_MODEL_PLAN_REVIEW,
        c::MANUAL_EXTERNAL_PLAN_REVIEW,
        "ManualStageWithoutLocalStageError",
        " (GPT-R14-010)",
    )
}

/// `_validate_implementation_review_stages(work_item)`.
pub fn validate_implementation_review_stages(work_item: &Value) -> Result<(), WorkflowError> {
    let stages = get(work_item, "implementation_review_stages")?;
    if stages.is_null() {
        return Ok(());
    }
    let version = get(work_item, "governing_workflow_version")?;
    if version.as_str() != Some("2.2") {
        return Err(raise(
            "ImplementationReviewStagesInvalidForVersionError",
            format!(
                "{}: implementation_review_stages is non-null but governing_workflow_version is \
                 {}, not \"2.2\"",
                py_str_value(item_id(work_item)?),
                py_repr_value(version)
            ),
        ));
    }
    let Value::Object(normalized) = normalize_implementation_review_stages(stages)? else {
        unreachable!("normalisation yields a dict")
    };
    check_stages(
        work_item,
        &normalized,
        c::LOCAL_MODEL_IMPLEMENTATION_REVIEW,
        c::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW,
        "ManualImplementationStageWithoutLocalStageError",
        "",
    )
}

// ---------------------------------------------------------------------------------------------
// technical_review_block_pins

/// `_validate_technical_review_block_pins(work_item)`.
pub fn validate_technical_review_block_pins(work_item: &Value) -> Result<(), WorkflowError> {
    let pins = get(work_item, "technical_review_block_pins")?;
    if pins.is_null() {
        return Ok(());
    }
    let Value::Array(pins) = pins else {
        return Err(raise(
            "CorruptJsonError",
            format!(
                "work_items[{}].technical_review_block_pins must be a list",
                py_repr_value(item_id(work_item)?)
            ),
        ));
    };
    let mut seen = PySet::new();
    for pin in pins {
        if !is_dict_with_keys(pin, &["bundle_id", "review_content_id", "recorded_at"]) {
            return Err(raise(
                "CorruptJsonError",
                format!(
                    "work_items[{}].technical_review_block_pins entry has unexpected shape: {}",
                    py_repr_value(item_id(work_item)?),
                    py_repr_value(pin)
                ),
            ));
        }
        let bundle_id = &pin["bundle_id"];
        if seen.contains(bundle_id)? {
            return Err(raise(
                "DuplicateTechnicalReviewBlockPinError",
                format!(
                    "work_items[{}].technical_review_block_pins has more than one entry for \
                     bundle_id {} -- pins are keyed by bundle_id alone",
                    py_repr_value(item_id(work_item)?),
                    py_repr_value(bundle_id)
                ),
            ));
        }
        seen.add(bundle_id)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// plan_review_binding and its consumed-id history

/// `_validate_plan_review_binding(work_item_id, work_item)`.
pub fn validate_plan_review_binding(
    work_item_id: &Value,
    work_item: &Value,
) -> Result<(), WorkflowError> {
    if !py_contains_str(work_item, "plan_review_binding")? {
        return Ok(());
    }
    let record = py_subscript(work_item, "plan_review_binding")?;
    let place = format!(
        "work_items[{}].plan_review_binding",
        py_repr_value(work_item_id)
    );
    let bad = |detail: &str| {
        raise(
            "InvalidPlanReviewBindingError",
            format!("{place} {detail}: {}", py_repr_value(record)),
        )
    };
    let revision_ok = |v: &Value| {
        is_plain_int(v) && !crate::pyfmt::py_int(v).is_some_and(|(neg, d)| neg || d == "0")
    };
    let id_ok = |v: &Value| v.as_str().is_some_and(|s| hex_match_dollar(s, 64));

    let Value::Object(rec) = record else {
        return Err(bad(&format!(
            "must be an object with exactly the keys {}",
            repr_sorted(c::PLAN_REVIEW_BINDING_KEYS)
        )));
    };
    if !keys_are(rec, c::PLAN_REVIEW_BINDING_KEYS) {
        return Err(bad(&format!(
            "must be an object with exactly the keys {}",
            repr_sorted(c::PLAN_REVIEW_BINDING_KEYS)
        )));
    }
    let status = &rec["status"];
    let Some(status) = status
        .as_str()
        .filter(|s| c::PLAN_REVIEW_BINDING_STATUSES.contains(s))
    else {
        return Err(bad(&format!(
            "has unknown status {}",
            py_repr_value(status)
        )));
    };
    if !rec["at"].as_str().is_some_and(|s| !s.is_empty()) {
        return Err(bad("has a missing or non-string 'at'"));
    }
    let (consumed, published, bound) = (&rec["consumed"], &rec["published"], &rec["bound"]);
    if !consumed.is_null() {
        if !is_dict_with_keys(consumed, c::_PLAN_REVIEW_BINDING_CONSUMED_KEYS) {
            return Err(bad("has a malformed 'consumed'"));
        }
        if !consumed["legacy"].is_boolean() || !revision_ok(&consumed["plan_revision"]) {
            return Err(bad("has a malformed 'consumed'"));
        }
        let legacy = consumed["legacy"] == Value::Bool(true);
        if legacy != consumed["review_content_id"].is_null() {
            return Err(bad(
                "has a 'consumed' whose legacy flag disagrees with its id",
            ));
        }
        if !consumed["review_content_id"].is_null() && !id_ok(&consumed["review_content_id"]) {
            return Err(bad("has a malformed 'consumed.review_content_id'"));
        }
    }
    if !published.is_null() {
        if !is_dict_with_keys(published, c::_PLAN_REVIEW_BINDING_PUBLISHED_KEYS) {
            return Err(bad("has a malformed 'published'"));
        }
        if !id_ok(&published["review_content_id"]) || !revision_ok(&published["plan_revision"]) {
            return Err(bad("has a malformed 'published'"));
        }
    }
    if !bound.is_null() {
        if !is_dict_with_keys(bound, c::_PLAN_REVIEW_BINDING_BOUND_KEYS) {
            return Err(bad("has a malformed 'bound'"));
        }
        if !id_ok(&bound["review_content_id"])
            || !id_ok(&bound["bundle_id"])
            || !revision_ok(&bound["plan_revision"])
        {
            return Err(bad("has a malformed 'bound'"));
        }
    }
    if status == c::PLAN_REVIEW_BINDING_CONSUMED
        && (consumed.is_null() || !published.is_null() || !bound.is_null())
    {
        return Err(bad(
            "is CONSUMED but does not carry exactly a 'consumed' fact",
        ));
    }
    if status == c::PLAN_REVIEW_BINDING_PUBLISHED && (published.is_null() || !bound.is_null()) {
        return Err(bad(
            "is PUBLISHED but does not carry a 'published' fact without a 'bound' one",
        ));
    }
    if status == c::PLAN_REVIEW_BINDING_BOUND && bound.is_null() {
        return Err(bad("is BOUND but carries no 'bound' fact"));
    }
    Ok(())
}

/// `_validate_consumed_plan_review_content_ids(work_item_id, work_item)`.
pub fn validate_consumed_plan_review_content_ids(
    work_item_id: &Value,
    work_item: &Value,
) -> Result<(), WorkflowError> {
    let key = c::CONSUMED_PLAN_REVIEW_CONTENT_IDS_KEY;
    if !py_contains_str(work_item, key)? {
        return Ok(());
    }
    let value = py_subscript(work_item, key)?;
    let well_formed = match value {
        Value::Array(entries) => {
            let ids: Option<Vec<&str>> = entries
                .iter()
                .map(|e| e.as_str().filter(|s| is_hex_lower(s, 64)))
                .collect();
            // `value != sorted(set(value))`: strictly increasing
            ids.is_some_and(|ids| ids.windows(2).all(|w| w[0] < w[1]))
        }
        _ => false,
    };
    if !well_formed {
        return Err(raise(
            "InvalidPlanReviewBindingError",
            format!(
                "work_items[{}].{key} must be a sorted, duplicate-free list of 64-hex \
                 review_content_ids: {}",
                py_repr_value(work_item_id),
                py_repr_value(value)
            ),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// the state-level gate-policy fields

/// `_validate_gate_policy_state_fields(state)`: the two optional top-level records, shape only.
pub fn validate_gate_policy_state_fields(
    state: &Value,
    gate: &dyn GatePolicyChecks,
) -> Result<(), WorkflowError> {
    if py_contains_str(state, c::GATE_POLICY_ADOPTION_KEY)? {
        let errors =
            gate.adoption_record_errors(py_subscript(state, c::GATE_POLICY_ADOPTION_KEY)?)?;
        if !errors.is_empty() {
            return Err(raise("InvalidGatePolicyStateError", errors.join("; ")));
        }
    }
    if py_contains_str(state, c::GATE_POLICY_FLOOR_KEY)? {
        let errors = gate.floor_record_errors(py_subscript(state, c::GATE_POLICY_FLOOR_KEY)?)?;
        if !errors.is_empty() {
            return Err(raise("InvalidGatePolicyStateError", errors.join("; ")));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// _validate_work_item

/// `_validate_work_item(work_item_id, work_item)`.
pub fn validate_work_item(
    work_item_id: &Value,
    work_item: &Value,
    gate: &dyn GatePolicyChecks,
) -> Result<(), WorkflowError> {
    let id_repr = || py_repr_value(work_item_id);
    let stored_id = get(work_item, "work_item_id")?;
    if !py_eq(stored_id, work_item_id) {
        return Err(raise(
            "WorkItemIdKeyMismatchError",
            format!(
                "work_items[{}].work_item_id == {}",
                id_repr(),
                py_repr_value(stored_id)
            ),
        ));
    }
    validate_work_item_id(work_item_id)?;
    validate_work_item_type(py_subscript(work_item, "work_item_type")?)?;
    let kind = get(work_item, "work_item_kind")?;
    if !kind.is_null() {
        validate_work_item_kind(kind)?;
    }
    let phase = get(work_item, "phase")?;
    if !in_frozenset(phase, c::KNOWN_PHASES)? {
        return Err(raise(
            "UnknownPhaseError",
            format!(
                "work_items[{}].phase == {}",
                id_repr(),
                py_repr_value(phase)
            ),
        ));
    }
    if py_contains_str(work_item, "feedback_layout")? {
        let layout = py_subscript(work_item, "feedback_layout")?;
        let known = layout
            .as_str()
            .is_some_and(|s| FEEDBACK_LAYOUT_VALUES.contains(&s));
        if !known {
            return Err(raise(
                "UnknownFeedbackLayoutError",
                format!(
                    "work_items[{}].feedback_layout == {}",
                    id_repr(),
                    py_repr_value(layout)
                ),
            ));
        }
    }

    // `work_item.get("checkpoints", {}).items()`
    let empty = Value::Object(Map::new());
    let checkpoints = py_get(work_item, "checkpoints")?.unwrap_or(&empty);
    let mut in_progress: Vec<String> = Vec::new();
    for (checkpoint_id, entry) in py_items(checkpoints)? {
        let status = get(entry, "status")?;
        if !in_frozenset(status, c::CHECKPOINT_STATUSES)? {
            return Err(raise(
                "UnknownCheckpointStatusError",
                format!(
                    "checkpoints[{}].status == {}",
                    crate::pyfmt::py_repr_str(checkpoint_id),
                    py_repr_value(status)
                ),
            ));
        }
        if status.as_str() == Some("IN_PROGRESS") {
            in_progress.push(checkpoint_id.clone());
        }
    }
    if in_progress.len() > 1 {
        return Err(raise(
            "MultipleInProgressCheckpointsError",
            format!(
                "work_items[{}] has multiple IN_PROGRESS checkpoints: {}",
                id_repr(),
                py_repr_list(&in_progress)
            ),
        ));
    }

    validate_plan_review_stages(work_item)?;
    validate_implementation_review_stages(work_item)?;
    validate_technical_review_block_pins(work_item)?;
    validate_plan_review_binding(work_item_id, work_item)?;
    validate_consumed_plan_review_content_ids(work_item_id, work_item)?;

    let plan_approval = get(work_item, "plan_approval")?;
    if !plan_approval.is_null() {
        validate_approval_record(plan_approval, &Value::String("plan".to_string()))?;
    }
    let technical_approval = get(work_item, "technical_approval")?;
    if !technical_approval.is_null() {
        validate_approval_record(
            technical_approval,
            &Value::String("implementation".to_string()),
        )?;
    }

    if py_contains_str(work_item, "gate_evidence")? {
        let problems = gate.gate_evidence_errors(py_subscript(work_item, "gate_evidence")?)?;
        if !problems.is_empty() {
            return Err(raise(
                "InvalidGateEvidenceError",
                format!("work_items[{}]: {}", id_repr(), problems.join("; ")),
            ));
        }
    }
    let satisfaction = get(work_item, "acceptance_satisfaction")?;
    if !satisfaction.is_null() {
        let problems = acceptance_satisfaction_errors(satisfaction);
        if !problems.is_empty() {
            return Err(raise(
                "InvalidAcceptanceSatisfactionError",
                format!("work_items[{}]: {}", id_repr(), problems.join("; ")),
            ));
        }
    }
    if py_contains_str(work_item, "optional_findings")? {
        let problems = optional_findings_errors(py_subscript(work_item, "optional_findings")?);
        if !problems.is_empty() {
            return Err(raise(
                "InvalidOptionalFindingsError",
                format!("work_items[{}]: {}", id_repr(), problems.join("; ")),
            ));
        }
    }
    if py_contains_str(work_item, "reopenings")? {
        let problems = reopenings_errors(
            py_subscript(work_item, "reopenings")?,
            get(work_item, "gate_evidence")?,
        )?;
        if !problems.is_empty() {
            return Err(raise(
                "InvalidReopeningsError",
                format!("work_items[{}]: {}", id_repr(), problems.join("; ")),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate_policy::GatePolicy;
    use serde_json::json;

    fn text<T>(r: Result<T, WorkflowError>) -> String {
        match r {
            Ok(_) => "ok".to_string(),
            Err(e) => e.frame_text(),
        }
    }

    fn item() -> Value {
        json!({"work_item_id": "wi-1", "work_item_type": "process", "phase": "IMPLEMENTING",
               "governing_workflow_version": "2.2",
               "checkpoints": {"CP1": {"status": "COMPLETE"}, "CP2": {"status": "IN_PROGRESS"}}})
    }

    /// A gate-policy stand-in that reports one problem per record.
    struct Reports;
    impl GatePolicyChecks for Reports {
        fn gate_evidence_errors(&self, _: &Value) -> Result<Vec<String>, WorkflowError> {
            Ok(vec!["e1".into(), "e2".into()])
        }
        fn adoption_record_errors(&self, _: &Value) -> Result<Vec<String>, WorkflowError> {
            Ok(vec!["a1".into()])
        }
        fn floor_record_errors(&self, _: &Value) -> Result<Vec<String>, WorkflowError> {
            Ok(vec!["f1".into(), "f2".into()])
        }
    }

    #[test]
    fn a_valid_item_passes_and_the_checks_run_in_order() {
        assert!(validate_work_item(
            &json!("wi-1"),
            &item(),
            &GatePolicy::new(&crate::git::FakeGit::new())
        )
        .is_ok());
        let mut w = item();
        w["phase"] = json!("NOPE");
        w["plan_review_stages"] = json!(5);
        assert_eq!(
            text(validate_work_item(
                &json!("wi-1"),
                &w,
                &GatePolicy::new(&crate::git::FakeGit::new())
            )),
            "UnknownPhaseError: work_items['wi-1'].phase == 'NOPE'"
        );
        w["phase"] = json!("PLANNING");
        assert_eq!(
            text(validate_work_item(
                &json!("wi-1"),
                &w,
                &GatePolicy::new(&crate::git::FakeGit::new())
            )),
            "AttributeError: 'int' object has no attribute 'items'"
        );
    }

    #[test]
    fn the_gate_policy_checks_are_reached_only_by_their_keys() {
        let mut w = item();
        w["gate_evidence"] = json!({});
        assert_eq!(
            text(validate_work_item(&json!("wi-1"), &w, &Reports)),
            "InvalidGateEvidenceError: work_items['wi-1']: e1; e2"
        );
        assert!(validate_work_item(
            &json!("wi-1"),
            &w,
            &GatePolicy::new(&crate::git::FakeGit::new())
        )
        .is_ok());
        let s = json!({"gate_policy_floor": {}});
        assert_eq!(
            text(validate_gate_policy_state_fields(&s, &Reports)),
            "InvalidGatePolicyStateError: f1; f2"
        );
        assert!(validate_gate_policy_state_fields(
            &json!({}),
            &GatePolicy::new(&crate::git::FakeGit::new())
        )
        .is_ok());
    }

    #[test]
    fn the_stage_ledgers_need_the_local_stage_and_an_approve() {
        let mut w = item();
        let e = json!({"verdict": "APPROVE"});
        w["plan_review_stages"] = json!({"MANUAL_EXTERNAL_PLAN_REVIEW": e});
        assert_eq!(
            text(validate_plan_review_stages(&w)),
            "ManualStageWithoutLocalStageError: wi-1: MANUAL_EXTERNAL_PLAN_REVIEW is recorded \
             while LOCAL_MODEL_PLAN_REVIEW is absent"
        );
        w["plan_review_stages"] = json!({"local_model_plan_review": {"verdict": "REVISE"}});
        assert_eq!(
            text(validate_plan_review_stages(&w)),
            "StageVerdictNotApproveError: wi-1.LOCAL_MODEL_PLAN_REVIEW.verdict is 'REVISE', \
             expected \"APPROVE\" -- only a completed APPROVE is ever recorded at either stage \
             (GPT-R14-010)"
        );
        w["implementation_review_stages"] = json!({"LOCAL_MODEL_IMPLEMENTATION_REVIEW": e});
        assert!(validate_implementation_review_stages(&w).is_ok());
        w["governing_workflow_version"] = json!("2.1");
        assert!(text(validate_implementation_review_stages(&w)).ends_with("is '2.1', not \"2.2\""));
    }

    #[test]
    fn block_pins_key_on_the_bundle_id_with_true_equal_one() {
        let pin = |b: Value| json!({"bundle_id": b, "review_content_id": "r", "recorded_at": "t"});
        let mut w = item();
        w["technical_review_block_pins"] = json!([pin(json!(1)), pin(json!(true))]);
        assert_eq!(
            text(validate_technical_review_block_pins(&w)),
            "DuplicateTechnicalReviewBlockPinError: work_items['wi-1'].technical_review_block_pins \
             has more than one entry for bundle_id True -- pins are keyed by bundle_id alone"
        );
        w["technical_review_block_pins"] = json!([pin(json!([1]))]);
        assert_eq!(
            text(validate_technical_review_block_pins(&w)),
            "TypeError: cannot use 'list' as a set element (unhashable type: 'list')"
        );
    }

    #[test]
    fn the_binding_status_decides_which_facts_are_required() {
        let id = "a".repeat(64);
        let published = json!({"status": "PUBLISHED", "at": "t", "consumed": null,
            "published": {"review_content_id": id, "plan_revision": 1}, "bound": null});
        let w = json!({ "plan_review_binding": published });
        assert!(validate_plan_review_binding(&json!("wi-1"), &w).is_ok());
        let mut bad = published.clone();
        bad["published"] = Value::Null;
        let w = json!({ "plan_review_binding": bad });
        assert!(text(validate_plan_review_binding(&json!("wi-1"), &w))
            .contains("is PUBLISHED but does not carry a 'published' fact without a 'bound' one"));
        let mut newline = published;
        newline["published"]["review_content_id"] = json!(format!("{id}\n"));
        let w = json!({ "plan_review_binding": newline });
        assert!(validate_plan_review_binding(&json!("wi-1"), &w).is_ok());
    }

    #[test]
    fn consumed_ids_are_sorted_distinct_full_matches() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let ok = json!({"consumed_plan_review_content_ids": [a, b]});
        assert!(validate_consumed_plan_review_content_ids(&json!("w"), &ok).is_ok());
        for bad in [
            json!([b, a]),
            json!([a, a]),
            json!([format!("{a}\n")]),
            json!("x"),
        ] {
            let w = json!({"consumed_plan_review_content_ids": bad});
            assert!(
                text(validate_consumed_plan_review_content_ids(&json!("w"), &w))
                    .starts_with("InvalidPlanReviewBindingError: work_items['w'].")
            );
        }
    }
}
