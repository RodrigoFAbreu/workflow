//! The approval basis and the technical-approval transitions of slice 5m: the user-only guard's
//! confirmation check (`validate_user_confirmation`), the two basis decisions
//! (`resolve_approval_basis` for `/approve-review`, `resolve_policy_approval_basis` for
//! `/satisfy-gate`), the durable `BLOCK` pin (`record_technical_review_block_pin`) and the two
//! writes of `technical_approval` (`apply_technical_approval`, `mark_technical_approval_stale`).
//!
//! The confirmation text, the round status and the bundle ids are taken as decoded JSON values so
//! that every Python outcome of a wrong type is reproduced at the same point; the state, the
//! approval record and the evaluation are decoded JSON a hand edit may have broken (D-011). The
//! work item id, the pin's ids and the time come from the commands and are `str`.
//!
//! The confirmation check is a plain substring test, exactly as Python's: the id and the stage
//! are matched case-sensitively, anywhere in the text, in either order, so `milestone-80` names
//! `milestone-8` and `implementations` names `implementation`. The stricter token check of the
//! user-only actions that are not approvals is `confirmation::validate_user_only_confirmation`.

use std::borrow::Cow;

use serde_json::{Map, Value};

use super::gate_reach::is_technical_review_block_pinned;
use super::raise;
use super::review_stages::py_plus_one;
use super::validate_leaf::{get, validate_approval_record};
use crate::constants::{APPROVAL_STAGES, POLICY_SATISFIED};
use crate::errors::WorkflowError;
use crate::git_transitions_5g2::{set_item, setdefault, subscript_mut};
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::{
    py_eq, py_repr_str, py_repr_value, py_str_value, py_strip, py_truthy, py_type_name,
};
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// The basis `resolve_approval_basis` answers for an `APPROVE` bound to the current bundle.
pub const EXTERNAL_APPROVE: &str = "EXTERNAL_APPROVE";
/// The basis `resolve_approval_basis` answers for every other approvable round.
pub const USER_OVERRIDE: &str = "USER_OVERRIDE";

/// `validate_user_confirmation(text, *, work_item_id, stage)` (line 14347): the stage must be one
/// of `APPROVAL_STAGES` (`InvalidApprovalRecordError`, checked first); the text must be truthy
/// with something left after `str.strip()`, and must contain `work_item_id` and then `stage` as
/// substrings (`UserConfirmationRejectedError`, the id tested before the stage). Python's
/// outcomes for other types are kept: an unhashable stage is the `TypeError` of a `frozenset`
/// lookup, a falsy text of any type is the empty refusal, a truthy text that is not a `str` has
/// no `strip`, and a non-`str` id fails the `in <string>` test.
pub fn validate_user_confirmation(
    text: &Value,
    work_item_id: &Value,
    stage: &Value,
) -> Result<(), WorkflowError> {
    // `stage not in APPROVAL_STAGES`: a frozenset of str, so an unhashable stage raises
    py_key(stage, Hashing::SetElement)?;
    let stage_text = match stage {
        Value::String(s) if APPROVAL_STAGES.contains(&s.as_str()) => s.as_str(),
        _ => {
            return Err(raise(
                "InvalidApprovalRecordError",
                format!("unknown approval stage: {}", py_repr_value(stage)),
            ))
        }
    };
    let empty = || {
        raise(
            "UserConfirmationRejectedError",
            format!(
                "user_confirmation is empty -- must name work_item_id {} and stage {} explicitly",
                py_repr_value(work_item_id),
                py_repr_value(stage)
            ),
        )
    };
    // `not text or not text.strip()`
    if !py_truthy(text) {
        return Err(empty());
    }
    let text_str = match text {
        Value::String(t) => t.as_str(),
        other => {
            return Err(WorkflowError::builtin(
                "AttributeError",
                format!("'{}' object has no attribute 'strip'", py_type_name(other)),
            ))
        }
    };
    if py_strip(text_str).is_empty() {
        return Err(empty());
    }
    // `work_item_id not in text`
    let id = match work_item_id {
        Value::String(s) => s.as_str(),
        other => {
            return Err(WorkflowError::builtin(
                "TypeError",
                format!(
                    "'in <string>' requires string as left operand, not {}",
                    py_type_name(other)
                ),
            ))
        }
    };
    if !text_str.contains(id) {
        return Err(raise(
            "UserConfirmationRejectedError",
            format!(
                "user_confirmation does not name work_item_id {}: {}",
                py_repr_str(id),
                py_repr_str(text_str)
            ),
        ));
    }
    if !text_str.contains(stage_text) {
        return Err(raise(
            "UserConfirmationRejectedError",
            format!(
                "user_confirmation does not name stage {}: {}",
                py_repr_str(stage_text),
                py_repr_str(text_str)
            ),
        ));
    }
    Ok(())
}

/// The keyword arguments of `resolve_approval_basis`; `pinned_block` defaults to `False`.
pub struct ApprovalBasisInputs<'a> {
    pub latest_round_status: &'a Value,
    pub feedback_bundle_id: &'a Value,
    pub current_bundle_id: &'a Value,
    pub user_confirmation: &'a Value,
    pub work_item_id: &'a Value,
    pub stage: &'a Value,
    pub pinned_block: &'a Value,
}

/// `resolve_approval_basis(*, latest_round_status, feedback_bundle_id, current_bundle_id,
/// user_confirmation, work_item_id, stage, pinned_block=False)` (line 14417). In this order: a
/// truthy `pinned_block`, then a round status equal to `"BLOCK"`, is `BlockCannotApproveError`
/// (before the confirmation is read); then the confirmation (`user_confirmation or ""`) is
/// validated for every basis; then `EXTERNAL_APPROVE` when the status equals `"APPROVE"`, the
/// feedback bundle id is not `None` and it equals (`==`) the current bundle id, and
/// `USER_OVERRIDE` otherwise.
pub fn resolve_approval_basis(i: &ApprovalBasisInputs) -> Result<&'static str, WorkflowError> {
    let head = || format!("{}/{}", py_str_value(i.work_item_id), py_str_value(i.stage));
    if py_truthy(i.pinned_block) {
        return Err(raise(
            "BlockCannotApproveError",
            format!(
                "{}: a durable BLOCK-verdict pin exists for the current bundle ({}) -- neither \
                 EXTERNAL_APPROVE nor USER_OVERRIDE is reachable, regardless of what \
                 REVIEW_FEEDBACK.md currently says",
                head(),
                py_repr_value(i.current_bundle_id)
            ),
        ));
    }
    if i.latest_round_status.as_str() == Some("BLOCK") {
        return Err(raise(
            "BlockCannotApproveError",
            format!(
                "{}: latest reviewed round status is BLOCK -- neither EXTERNAL_APPROVE nor \
                 USER_OVERRIDE is reachable",
                head()
            ),
        ));
    }
    let empty = Value::String(String::new());
    let confirmation = if py_truthy(i.user_confirmation) {
        i.user_confirmation
    } else {
        &empty
    };
    validate_user_confirmation(confirmation, i.work_item_id, i.stage)?;
    if i.latest_round_status.as_str() == Some("APPROVE")
        && !i.feedback_bundle_id.is_null()
        && py_eq(i.feedback_bundle_id, i.current_bundle_id)
    {
        return Ok(EXTERNAL_APPROVE);
    }
    Ok(USER_OVERRIDE)
}

/// `resolve_policy_approval_basis(state, work_item_id, stage, evaluation)` (line 14485): the
/// stage names its gate (`plan_approval`, `technical_approval`; any other stage is
/// `InvalidApprovalRecordError`, an unhashable one the `TypeError` of a dict lookup); the work
/// item is subscripted; for the implementation stage the first pin whose `bundle_id` equals the
/// evaluation's is `BlockCannotApproveError` (the pins are read lazily: a malformed pin after a
/// match is never read); an evaluation of another gate, or one that is not `automatic` and
/// truthy-`satisfiable`, is `GateNotSatisfiableError`, whose message lists every unmet
/// requirement (the list is built eagerly, so a malformed later requirement raises).
pub fn resolve_policy_approval_basis(
    state: &Value,
    work_item_id: &str,
    stage: &Value,
    evaluation: &Value,
) -> Result<&'static str, WorkflowError> {
    // `{"plan": ..., "implementation": ...}.get(stage)`
    let gate_id = match py_key(stage, Hashing::DictKey)? {
        PyKey::Str(s) if s == "plan" => "plan_approval",
        PyKey::Str(s) if s == "implementation" => "technical_approval",
        _ => {
            return Err(raise(
                "InvalidApprovalRecordError",
                format!(
                    "unknown approval stage for a policy approval: {}",
                    py_repr_value(stage)
                ),
            ))
        }
    };
    let stage_text = stage.as_str().expect("a known stage is a str");
    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;
    if stage_text == "implementation" {
        let pins = get(work_item, "technical_review_block_pins")?;
        if py_truthy(pins) {
            for pin in py_iter(pins)? {
                let pinned = get(&pin, "bundle_id")?;
                if py_eq(pinned, get(evaluation, "bundle_id")?) {
                    return Err(raise(
                        "BlockCannotApproveError",
                        format!(
                            "{work_item_id}/{stage_text}: a durable BLOCK-verdict pin exists for \
                             the current bundle ({}) -- a policy approval is not reachable",
                            py_repr_value(pinned)
                        ),
                    ));
                }
            }
        }
    }
    let gate = get(evaluation, "gate")?;
    if gate.as_str() != Some(gate_id) {
        return Err(raise(
            "GateNotSatisfiableError",
            format!(
                "{work_item_id}/{stage_text}: the evaluation is for {}, not {}",
                py_repr_value(gate),
                py_repr_str(gate_id)
            ),
        ));
    }
    let mode = get(evaluation, "mode")?;
    if mode.as_str() != Some("automatic") || !py_truthy(get(evaluation, "satisfiable")?) {
        let requirements = py_get(evaluation, "requirements")?
            .cloned()
            .unwrap_or(Value::Array(Vec::new()));
        let mut unmet = Vec::new();
        for r in py_iter(&requirements)? {
            if !py_truthy(get(&r, "met")?) {
                let id = py_str_value(py_subscript(&r, "id")?);
                let detail = py_str_value(py_subscript(&r, "detail")?);
                unmet.push(Value::String(format!("{id}: {detail}")));
            }
        }
        return Err(raise(
            "GateNotSatisfiableError",
            format!(
                "{work_item_id}/{stage_text}: the {gate_id} gate is not satisfiable by policy \
                 (mode {}); unmet: {}. Nothing was written",
                py_repr_value(mode),
                py_repr_value(&Value::Array(unmet))
            ),
        ));
    }
    Ok(POLICY_SATISFIED)
}

/// `state["work_items"][work_item_id]`, mutable.
fn item_mut<'a>(state: &'a mut Value, work_item_id: &str) -> R<&'a mut Value> {
    let items = subscript_mut(state, "work_items")?;
    subscript_mut(items, work_item_id)
}

/// `work_item["state_revision"] = work_item.get("state_revision", 1) + 1` and
/// `work_item["last_transition"] = now` on a work item already known to be a dict.
fn bump(work_item: &mut Value, now: &str) -> R<()> {
    let revision = py_get(work_item, "state_revision")?
        .cloned()
        .unwrap_or(Value::from(1));
    set_item(work_item, "state_revision", py_plus_one(&revision)?)?;
    set_item(work_item, "last_transition", Value::from(now))
}

/// `x.append(item)` of a value that must be a list.
fn append(x: &mut Value, item: Value) -> R<()> {
    match x {
        Value::Array(a) => {
            a.push(item);
            Ok(())
        }
        other => Err(WorkflowError::builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'append'", py_type_name(other)),
        )
        .into()),
    }
}

/// `record_technical_review_block_pin(state, work_item_id, *, bundle_id, review_content_id,
/// now)` (line 14668): appends `{bundle_id, review_content_id, recorded_at}` to the work item's
/// `technical_review_block_pins` (`setdefault`: an existing value that is not a list has no
/// `append`) on a copy of the state, and steps the revision. A pin already present for the exact
/// `bundle_id` answers the input itself (`Cow::Borrowed`), which callers compare by identity.
pub fn record_technical_review_block_pin<'s>(
    state: &'s Value,
    work_item_id: &str,
    bundle_id: &str,
    review_content_id: &str,
    now: &str,
) -> R<Cow<'s, Value>> {
    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;
    if is_technical_review_block_pinned(work_item, &Value::from(bundle_id))? {
        return Ok(Cow::Borrowed(state));
    }
    let mut new_state = state.clone();
    let work_item = item_mut(&mut new_state, work_item_id)?;
    let mut pin = Map::new();
    pin.insert("bundle_id".into(), Value::from(bundle_id));
    pin.insert("review_content_id".into(), Value::from(review_content_id));
    pin.insert("recorded_at".into(), Value::from(now));
    let pins = setdefault(
        work_item,
        "technical_review_block_pins",
        Value::Array(Vec::new()),
    )?;
    append(pins, Value::Object(pin))?;
    bump(work_item, now)?;
    Ok(Cow::Owned(new_state))
}

/// `apply_technical_approval(state, work_item_id, record, now)` (line 14843): validates the
/// record for the implementation stage first, then sets `technical_approval` and the phase
/// `AWAITING_FUNCTIONAL_REVIEW` on a copy of the state and steps the revision.
pub fn apply_technical_approval(
    state: &Value,
    work_item_id: &str,
    record: &Value,
    now: &str,
) -> R<Value> {
    validate_approval_record(record, &Value::from("implementation"))?;
    let mut new_state = state.clone();
    let work_item = item_mut(&mut new_state, work_item_id)?;
    set_item(work_item, "technical_approval", record.clone())?;
    set_item(
        work_item,
        "phase",
        Value::from("AWAITING_FUNCTIONAL_REVIEW"),
    )?;
    bump(work_item, now)?;
    Ok(new_state)
}

/// `mark_technical_approval_stale(state, work_item_id, now)` (line 15111): a work item with no
/// `technical_approval` (absent or `null`) is `InvalidApprovalRecordError`; otherwise the record's
/// `status` becomes `STALE` (in place, or appended as its last key) on a copy of the state, every
/// other field kept, and the revision steps. A record that is not a dict does not support the
/// item assignment.
pub fn mark_technical_approval_stale(state: &Value, work_item_id: &str, now: &str) -> R<Value> {
    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;
    if get(work_item, "technical_approval")?.is_null() {
        return Err(raise(
            "InvalidApprovalRecordError",
            format!(
                "{} has no technical_approval record to stale -- the bounded-fix branch only \
                 applies after a prior technical approval",
                py_repr_str(work_item_id)
            ),
        )
        .into());
    }
    let mut new_state = state.clone();
    let work_item = item_mut(&mut new_state, work_item_id)?;
    let record = subscript_mut(work_item, "technical_approval")?;
    set_item(record, "status", Value::from("STALE"))?;
    bump(work_item, now)?;
    Ok(new_state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn confirm(text: Value, id: Value, stage: Value) -> Result<(), String> {
        validate_user_confirmation(&text, &id, &stage).map_err(|e| e.frame_text())
    }

    #[test]
    fn a_confirmation_names_the_id_and_the_stage_as_substrings() {
        assert!(confirm(
            json!("approve w implementation"),
            json!("w"),
            json!("implementation")
        )
        .is_ok());
        // either order, no word boundary, the id inside another id
        assert!(confirm(
            json!("implementationmilestone-80"),
            json!("milestone-8"),
            json!("implementation")
        )
        .is_ok());
        assert!(confirm(json!("plans for m"), json!("m"), json!("plan")).is_ok());
        // the stage word must be the exact case
        let err = confirm(json!("w Plan"), json!("w"), json!("plan")).unwrap_err();
        assert_eq!(
            err,
            "UserConfirmationRejectedError: user_confirmation does not name stage 'plan': 'w Plan'"
        );
        let err = confirm(json!("W plan"), json!("w"), json!("plan")).unwrap_err();
        assert_eq!(
            err,
            "UserConfirmationRejectedError: user_confirmation does not name work_item_id 'w': 'W plan'"
        );
    }

    #[test]
    fn the_stage_is_checked_before_the_text() {
        let err = confirm(json!(""), json!("w"), json!("approval")).unwrap_err();
        assert_eq!(
            err,
            "InvalidApprovalRecordError: unknown approval stage: 'approval'"
        );
        let err = confirm(json!(""), json!("w"), json!(["plan"])).unwrap_err();
        assert!(
            err.starts_with("TypeError: cannot use 'list' as a set element"),
            "{err}"
        );
    }

    #[test]
    fn empty_and_wrong_typed_texts() {
        let want = "UserConfirmationRejectedError: user_confirmation is empty -- must name \
                    work_item_id 'w' and stage 'plan' explicitly";
        for text in [
            json!(null),
            json!(""),
            json!(" \u{1c}\u{a0}\n"),
            json!(0),
            json!([]),
            json!({}),
        ] {
            assert_eq!(confirm(text, json!("w"), json!("plan")).unwrap_err(), want);
        }
        assert_eq!(
            confirm(json!(7), json!("w"), json!("plan")).unwrap_err(),
            "AttributeError: 'int' object has no attribute 'strip'"
        );
        assert_eq!(
            confirm(json!("w plan"), json!(null), json!("plan")).unwrap_err(),
            "TypeError: 'in <string>' requires string as left operand, not NoneType"
        );
    }

    fn basis(
        status: Value,
        fb: Value,
        cur: Value,
        uc: Value,
        pinned: Value,
    ) -> Result<&'static str, String> {
        resolve_approval_basis(&ApprovalBasisInputs {
            latest_round_status: &status,
            feedback_bundle_id: &fb,
            current_bundle_id: &cur,
            user_confirmation: &uc,
            work_item_id: &json!("w"),
            stage: &json!("implementation"),
            pinned_block: &pinned,
        })
        .map_err(|e| e.frame_text())
    }

    #[test]
    fn basis_order_and_outcomes() {
        let ok = json!("w implementation");
        assert_eq!(
            basis(
                json!("APPROVE"),
                json!("b"),
                json!("b"),
                ok.clone(),
                json!(false)
            ),
            Ok(EXTERNAL_APPROVE)
        );
        assert_eq!(
            basis(
                json!("APPROVE"),
                json!("a"),
                json!("b"),
                ok.clone(),
                json!(false)
            ),
            Ok(USER_OVERRIDE)
        );
        assert_eq!(
            basis(
                json!("APPROVE"),
                json!(null),
                json!(null),
                ok.clone(),
                json!(false)
            ),
            Ok(USER_OVERRIDE)
        );
        assert_eq!(
            basis(
                json!("APPROVE"),
                json!(1),
                json!(true),
                ok.clone(),
                json!(false)
            ),
            Ok(EXTERNAL_APPROVE)
        );
        assert_eq!(
            basis(
                json!("REVISE"),
                json!("b"),
                json!("b"),
                ok.clone(),
                json!(false)
            ),
            Ok(USER_OVERRIDE)
        );
        // a pin wins over a BLOCK status and over a missing confirmation
        let err = basis(
            json!("BLOCK"),
            json!("b"),
            json!("b"),
            json!(null),
            json!(1),
        )
        .unwrap_err();
        assert!(
            err.contains("a durable BLOCK-verdict pin exists for the current bundle ('b')"),
            "{err}"
        );
        let err = basis(
            json!("BLOCK"),
            json!("b"),
            json!("b"),
            json!(null),
            json!(0),
        )
        .unwrap_err();
        assert!(
            err.contains("latest reviewed round status is BLOCK"),
            "{err}"
        );
        let err = basis(
            json!("APPROVE"),
            json!("b"),
            json!("b"),
            json!(false),
            json!(false),
        )
        .unwrap_err();
        assert!(
            err.starts_with("UserConfirmationRejectedError: user_confirmation is empty"),
            "{err}"
        );
    }

    #[test]
    fn a_repeat_pin_answers_the_input_itself() {
        let state =
            json!({"work_items": {"w": {"technical_review_block_pins": [{"bundle_id": "b"}]}}});
        let out = record_technical_review_block_pin(&state, "w", "b", "r", "t").unwrap();
        assert!(matches!(out, Cow::Borrowed(_)));
        let out = record_technical_review_block_pin(&state, "w", "c", "r", "t").unwrap();
        assert_eq!(out.as_ref()["work_items"]["w"]["state_revision"], json!(2));
        assert_eq!(
            out.as_ref()["work_items"]["w"]["technical_review_block_pins"][1]["bundle_id"],
            json!("c")
        );
    }

    #[test]
    fn stale_keeps_every_other_field() {
        let state = json!({"work_items": {"w": {"technical_approval": {"status": "CURRENT", "basis": "x"}, "state_revision": 4}}});
        let out = mark_technical_approval_stale(&state, "w", "t").unwrap();
        assert_eq!(
            out["work_items"]["w"]["technical_approval"],
            json!({"status": "STALE", "basis": "x"})
        );
        assert_eq!(out["work_items"]["w"]["state_revision"], json!(5));
        let state = json!({"work_items": {"w": {"technical_approval": null}}});
        let err = mark_technical_approval_stale(&state, "w", "t").unwrap_err();
        assert!(err
            .message()
            .contains("has no technical_approval record to stale"));
    }
}
