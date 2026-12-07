//! The local plan-review recording and the plan-review bundle binding of slice 5n
//! (`D-Plan-Review-Bundle-Binding` of `workflow_state.py`): `/review-plan`'s preconditions and its
//! sole state write (`record_local_plan_review`), the retired bare phase flip, the plan-stage entry
//! check, the record the non-ready writers act on (`_plan_review_binding_for_write`) with its
//! consumed-content check (`_assert_not_consumed`), the fail-closed entry marker, the bind (the
//! sole writer of `AWAITING_LOCAL_PLAN_REVIEW`), the withdrawal and its entry guards.
//!
//! The state, the work item, the binding and the record are decoded JSON a hand edit may have
//! broken (D-011), so a wrong type is CPython's own exception at the same point. The work item id,
//! the verdict, the reviewed content id, the command and the time come from the commands and are
//! `str`; `explicit_id` is a `bool`. `_plan_review_binding_for_write` and `_assert_not_consumed`
//! are crate-visible plain functions for the publication port (`_publish_plan_revision_two_stage`
//! calls them with a `str` id and an `int` revision; the bind passes the binding's own values).

use std::borrow::Cow;
use std::path::Path;

use serde_json::{Map, Value};

use super::raise;
use super::review_bundles::{assert_plan_review_bundle_bound, ReviewIo};
use super::review_counts::{count_review_round, ledger_entry};
use super::review_stages::{
    consumed_plan_review_content_ids, not_plan_stage_message, plan_review_binding_record,
    py_plus_one, record_optional_findings, require_v2_1_plan_review,
    write_consumed_plan_review_binding, OptionalFindingContext,
};
use super::validate_item::validate_plan_review_stages;
use super::validate_leaf::{get, in_frozenset, in_tuple, is_dict_with_keys};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::plan_guard::read_plan_approval_journal;
use crate::pyfmt::ops::{py_get, py_key, py_lt, py_subscript, Hashing, PyKey};
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_str_value, py_truthy, py_type_name};
use crate::state_reader::load_json;
use crate::wferr::Error;

const NULL: Value = Value::Null;
/// The two phases `_plan_review_binding_for_write` and `ensure_plan_review_binding_marker` test
/// with a tuple (`==`, nothing hashed).
const MID_ROUND_PHASES: &[&str] = &["REVISING_PLAN", "AMENDING_PLAN"];

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// `state["work_items"][work_item_id]`.
fn item_of<'a>(state: &'a Value, work_item_id: &str) -> Result<&'a Value, WorkflowError> {
    py_subscript(py_subscript(state, "work_items")?, work_item_id)
}

/// `new_state["work_items"][work_item_id]` of a copy whose original was subscripted already.
fn item_mut<'a>(new_state: &'a mut Value, work_item_id: &str) -> &'a mut Value {
    new_state
        .get_mut("work_items")
        .and_then(|items| items.get_mut(work_item_id))
        .expect("the original was subscripted with the same keys")
}

/// `work_item[key] = value` on a work item that `.get` already read, so a dict.
fn set(work_item: &mut Value, key: &str, value: Value) {
    work_item
        .as_object_mut()
        .expect("an object: it was read with .get")
        .insert(key.to_owned(), value);
}

fn text(s: &str) -> Value {
    Value::String(s.to_owned())
}

/// `work_item["state_revision"] = work_item.get("state_revision", 1) + 1` and
/// `work_item["last_transition"] = now`.
fn bump(work_item: &mut Value, now: &str) -> Result<(), WorkflowError> {
    let revision = match py_get(work_item, "state_revision")? {
        Some(v) => v.clone(),
        None => Value::from(1),
    };
    set(work_item, "state_revision", py_plus_one(&revision)?);
    set(work_item, "last_transition", text(now));
    Ok(())
}

/// `a <= b` for decoded JSON values: `a < b or a == b` for the pairs `<` orders, with the
/// `TypeError` of a pair that cannot be ordered worded for `<=`.
fn py_le(a: &Value, b: &Value) -> Result<bool, WorkflowError> {
    match py_lt(a, b) {
        Ok(true) => Ok(true),
        Ok(false) => Ok(py_eq(a, b)),
        Err(e) => {
            let reworded = e
                .message()
                .strip_prefix("'<' not supported between instances of ")
                .map(|rest| format!("'<=' not supported between instances of {rest}"));
            Err(match reworded {
                Some(message) => builtin("TypeError", message),
                None => e,
            })
        }
    }
}

/// `x[-1]`: the last element of a list or the last character of a `str`; a dict has no key
/// `-1`, any other value is not subscriptable. `x` is truthy, so neither is empty.
fn py_last(x: &Value) -> Result<Value, WorkflowError> {
    match x {
        Value::Array(a) => Ok(a.last().cloned().expect("a truthy list")),
        Value::String(s) => Ok(text(&s.chars().last().expect("a truthy str").to_string())),
        Value::Object(_) => Err(builtin("KeyError", "-1")),
        other => Err(builtin(
            "TypeError",
            format!("'{}' object is not subscriptable", py_type_name(other)),
        )),
    }
}

// ---------------------------------------------------------------------------------------------
// /review-plan

/// `validate_local_plan_review_preconditions(work_item)` (line 16460): the item is
/// `"2.1"`/`"2.2"`-governed and at `AWAITING_LOCAL_PLAN_REVIEW`. At a non-ready phase the refusal
/// names the command that makes the item reviewable: `/apply-plan-review` at `REVISING_PLAN`
/// unless the record is `PUBLISHED`, else `/milestone-plan`.
pub fn validate_local_plan_review_preconditions(work_item: &Value) -> Result<(), WorkflowError> {
    require_v2_1_plan_review(work_item)?;
    let phase = get(work_item, "phase")?;
    if phase.as_str() == Some("AWAITING_LOCAL_PLAN_REVIEW") {
        return Ok(());
    }
    let mut next_step = String::new();
    if in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)? {
        let work_item_id = py_str_value(py_subscript(work_item, "work_item_id")?);
        let published = match get(work_item, "plan_review_binding")? {
            Value::Object(record) => record
                .get("status")
                .is_some_and(|s| s.as_str() == Some(c::PLAN_REVIEW_BINDING_PUBLISHED)),
            _ => false,
        };
        let command = if phase.as_str() == Some("REVISING_PLAN") && !published {
            "/apply-plan-review"
        } else {
            "/milestone-plan"
        };
        next_step = format!("; run {command} {work_item_id} to make the item reviewable");
    }
    Err(raise(
        "WrongPhaseForPlanReviewStageError",
        format!(
            "{}: phase is {}, not \"AWAITING_LOCAL_PLAN_REVIEW\" -- /review-plan refuses rather \
             than silently re-running (e.g. already completed this round){next_step}",
            py_str_value(py_subscript(work_item, "work_item_id")?),
            py_repr_value(phase)
        ),
    ))
}

/// The keyword arguments of `record_local_plan_review` after the state and the work item id.
pub struct LocalReview<'a> {
    pub verdict: &'a str,
    pub bundle_id: &'a Value,
    pub review_content_id: &'a str,
    pub round: &'a Value,
    pub now: &'a str,
    pub audit: Option<&'a Value>,
    pub verdict_text: Option<&'a str>,
}

/// `record_local_plan_review(state, work_item_id, *, verdict, bundle_id, review_content_id,
/// round, now, audit=None, verdict_text=None)` (line 16860): `/review-plan`'s sole state write.
/// `APPROVE` starts a fresh ledger for `review_content_id` and moves to
/// `AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW`; `REVISE` moves to `REVISING_PLAN` and writes the
/// `CONSUMED` record from `review_content_id` and the mirror; `BLOCK` validates and answers the
/// input itself (`Cow::Borrowed`, Python's `return state`).
pub fn record_local_plan_review<'s>(
    state: &'s Value,
    work_item_id: &str,
    r: &LocalReview,
) -> Result<Cow<'s, Value>, WorkflowError> {
    if !c::PLAN_REVIEW_VERDICTS.contains(&r.verdict) {
        return Err(raise(
            "UnknownPlanReviewVerdictError",
            format!("unknown plan-review verdict: {}", py_repr_str(r.verdict)),
        ));
    }
    // `new_state = copy.deepcopy(state)`, then `new_state["work_items"][work_item_id]`
    let original = item_of(state, work_item_id)?;
    validate_local_plan_review_preconditions(original)?;
    let mut new_state = state.clone();
    let work_item = item_mut(&mut new_state, work_item_id);
    match r.verdict {
        "APPROVE" => {
            let mut stages = Map::new();
            stages.insert("review_content_id".to_owned(), text(r.review_content_id));
            stages.insert(
                c::LOCAL_MODEL_PLAN_REVIEW.to_owned(),
                ledger_entry(r.bundle_id, r.round, r.now, r.audit)?,
            );
            stages.insert(c::MANUAL_EXTERNAL_PLAN_REVIEW.to_owned(), Value::Null);
            set(work_item, "plan_review_stages", Value::Object(stages));
            set(
                work_item,
                "phase",
                text("AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW"),
            );
        }
        "REVISE" => {
            set(work_item, "phase", text("REVISING_PLAN"));
            let revision = get(work_item, "plan_revision")?.clone();
            write_consumed_plan_review_binding(
                work_item,
                &text(r.review_content_id),
                &revision,
                r.now,
            )?;
        }
        _ => return Ok(Cow::Borrowed(state)),
    }
    count_review_round(work_item, "plan", "local")?;
    record_optional_findings(
        work_item,
        r.verdict_text,
        &OptionalFindingContext {
            verdict: r.verdict,
            stage: "plan",
            role: c::LOCAL_MODEL_PLAN_REVIEW,
            round: r.round,
            review_content_id: r.review_content_id,
            now: r.now,
        },
    )?;
    bump(work_item, r.now)?;
    validate_plan_review_stages(work_item)?;
    Ok(Cow::Owned(new_state))
}

/// `transition_to_awaiting_local_plan_review(state, work_item_id, now)` (line 17044): retired
/// since workflow-2.6.0; always `PlanReviewWriterRetiredError`, writing nothing.
pub fn transition_to_awaiting_local_plan_review(
    _state: &Value,
    work_item_id: &str,
    _now: &Value,
) -> Result<Value, WorkflowError> {
    Err(raise(
        "PlanReviewWriterRetiredError",
        format!(
            "transition_to_awaiting_local_plan_review({}) is retired (workflow-2.6.0, \
             D-Plan-Review-Bundle-Binding): verify the published bundle with \
             verify_plan_review_bundle and write the phase with bind_plan_review_bundle",
            py_repr_str(work_item_id)
        ),
    ))
}

/// `_plan_review_remedy_rerun(command, work_item_id)` (line 17109).
pub fn plan_review_remedy_rerun(command: &str, work_item_id: &str) -> String {
    format!(
        "re-run {command} {work_item_id} with the explicit work-item id: its entry resumes at \
         PUBLISHED_UNBOUND (row 9), regenerates if no bundle verifies for the published content, \
         then binds -- never re-advancing the revision"
    )
}

/// `assert_plan_review_entry_phase(work_item, work_item_id, *, command)` (line 17148): for a
/// `TWO_STAGE_PLAN_REVIEW_VERSIONS` item the phase must be ready or non-ready, else
/// `PlanReviewPhaseNotPlanStageError` for the action `run <command>`.
pub fn assert_plan_review_entry_phase(
    work_item: &Value,
    work_item_id: &str,
    command: &str,
) -> Result<(), WorkflowError> {
    let version = get(work_item, "governing_workflow_version")?;
    if !in_frozenset(version, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)? {
        return Ok(());
    }
    let phase = get(work_item, "phase")?;
    if in_frozenset(phase, c::PLAN_REVIEW_READY_PHASES)?
        || in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)?
    {
        return Ok(());
    }
    Err(raise(
        "PlanReviewPhaseNotPlanStageError",
        not_plan_stage_message(work_item_id, phase, &format!("run {command}"))?,
    ))
}

// ---------------------------------------------------------------------------------------------
// the record the non-ready writers act on

/// `_plan_review_binding_for_write(work_item, work_item_id)` (line 17228): the shape-checked
/// record, `null` for Python's `None` (no record at a phase other than `REVISING_PLAN` and
/// `AMENDING_PLAN`). No record at one of those two is `LegacyPlanReviewBindingUnknownError`; a
/// `BOUND` record is `PlanReviewBindingInconsistentError`.
pub(crate) fn plan_review_binding_for_write(
    work_item: &Value,
    work_item_id: &str,
) -> Result<Value, WorkflowError> {
    let record = plan_review_binding_record(work_item, work_item_id)?;
    let phase = get(work_item, "phase")?;
    if record.is_null() {
        if in_tuple(phase, MID_ROUND_PHASES) {
            return Err(raise(
                "LegacyPlanReviewBindingUnknownError",
                format!(
                    "{} is at {} with no plan_review_binding record (an item that entered this \
                     round before workflow-2.6.0): nothing durable says which content it already \
                     reviewed. Re-run /apply-plan-review {work_item_id} or /milestone-plan \
                     {work_item_id}: its entry writes the fail-closed marker \
                     (ensure_plan_review_binding_marker), after which one revision advance binds",
                    py_repr_str(work_item_id),
                    py_repr_value(phase)
                ),
            ));
        }
        return Ok(Value::Null);
    }
    if py_subscript(&record, "status")?.as_str() == Some(c::PLAN_REVIEW_BINDING_BOUND) {
        return Err(raise(
            "PlanReviewBindingInconsistentError",
            format!(
                "{} is at non-ready phase {} but its plan_review_binding is BOUND -- every exit \
                 from a ready phase writes CONSUMED, so this record was not written by \
                 workflow-2.6.0 (row 6); refusing rather than guessing",
                py_repr_str(work_item_id),
                py_repr_value(phase)
            ),
        ));
    }
    Ok(record)
}

/// `_assert_not_consumed(work_item, record, work_item_id, review_content_id, plan_revision)`
/// (line 17293): `review_content_id` must not be in the item's consumed history
/// (`review_content_id in _consumed_plan_review_content_ids(work_item)`, list membership: only an
/// equal `str` is in it), and for a legacy marker in `record` (`null` is Python's `None`)
/// `plan_revision` must exceed the marker's (`plan_revision <= consumed["plan_revision"]`
/// refuses). Both refusals are `ConsumedPlanReviewContentError`.
pub(crate) fn assert_not_consumed(
    work_item: &Value,
    record: &Value,
    work_item_id: &str,
    review_content_id: &Value,
    plan_revision: &Value,
) -> Result<(), WorkflowError> {
    let history = consumed_plan_review_content_ids(work_item)?;
    if let Value::String(id) = review_content_id {
        if history.iter().any(|h| h == id) {
            return Err(raise(
                "ConsumedPlanReviewContentError",
                format!(
                    "{}: review_content_id {} is content already taken out of review ({} or \
                     plan_review_binding.consumed) -- withdrawn, revised or amended content never \
                     re-binds, not even restored byte for byte; edit the plan, then regenerate",
                    py_repr_str(work_item_id),
                    py_repr_str(id),
                    c::CONSUMED_PLAN_REVIEW_CONTENT_IDS_KEY
                ),
            ));
        }
    }
    let consumed = if record.is_null() {
        &NULL
    } else {
        py_get(record, "consumed")?.unwrap_or(&NULL)
    };
    if consumed.is_null() {
        return Ok(());
    }
    if !py_truthy(py_subscript(consumed, "legacy")?) {
        return Ok(());
    }
    let marker = py_subscript(consumed, "plan_revision")?;
    if py_le(plan_revision, marker)? {
        return Err(raise(
            "ConsumedPlanReviewContentError",
            format!(
                "{}: the fail-closed legacy marker records no review_content_id, so plan_revision \
                 {} must exceed the marker's {} -- advance the revision once (an edit plus the \
                 registry regeneration), then regenerate",
                py_repr_str(work_item_id),
                py_str_value(plan_revision),
                py_str_value(marker)
            ),
        ));
    }
    Ok(())
}

/// `_plan_amendment_is_open(work_item)` (line 17343): `amendment_history`'s last entry (`[-1]`
/// of the truthy value) has a `resolved_at_plan_revision` that is absent or `null`.
pub fn plan_amendment_is_open(work_item: &Value) -> Result<bool, WorkflowError> {
    let history = get(work_item, "amendment_history")?;
    if !py_truthy(history) {
        return Ok(false);
    }
    Ok(get(&py_last(history)?, "resolved_at_plan_revision")?.is_null())
}

/// `ensure_plan_review_binding_marker(state, work_item_id, now)` (line 17350): at
/// `REVISING_PLAN`/`AMENDING_PLAN` with no record, writes the `CONSUMED` record: from the open
/// amendment's `superseded_plan_approval.approved_review_content_id` (a `str`) and
/// `superseded_plan_revision` (an `int`, `bool` included) at `AMENDING_PLAN`, else the legacy
/// marker at the mirror. Every other case answers the input itself (`Cow::Borrowed`).
pub fn ensure_plan_review_binding_marker<'s>(
    state: &'s Value,
    work_item_id: &str,
    now: &str,
) -> Result<Cow<'s, Value>, WorkflowError> {
    let work_item = item_of(state, work_item_id)?;
    if !in_frozenset(
        get(work_item, "governing_workflow_version")?,
        c::TWO_STAGE_PLAN_REVIEW_VERSIONS,
    )? {
        return Ok(Cow::Borrowed(state));
    }
    if !in_tuple(get(work_item, "phase")?, MID_ROUND_PHASES) {
        return Ok(Cow::Borrowed(state));
    }
    if !plan_review_binding_record(work_item, work_item_id)?.is_null() {
        return Ok(Cow::Borrowed(state));
    }
    let mut review_content_id = Value::Null;
    let mut plan_revision = get(work_item, "plan_revision")?.clone();
    if get(work_item, "phase")?.as_str() == Some("AMENDING_PLAN")
        && plan_amendment_is_open(work_item)?
    {
        let entry = py_last(py_subscript(work_item, "amendment_history")?)?;
        let empty = Value::Object(Map::new());
        let superseded = get(&entry, "superseded_plan_approval")?;
        let superseded = if py_truthy(superseded) {
            superseded
        } else {
            &empty
        };
        let approved_id = get(superseded, "approved_review_content_id")?;
        let superseded_revision = get(&entry, "superseded_plan_revision")?;
        // `isinstance(x, int)` (a `bool` included) is a JSON number here only because the state
        // reader refuses a float (DIV-FLOAT): every number that reaches this point is an int.
        if approved_id.is_string()
            && matches!(superseded_revision, Value::Number(_) | Value::Bool(_))
        {
            review_content_id = approved_id.clone();
            plan_revision = superseded_revision.clone();
        }
    }
    let mut new_state = state.clone();
    let new_work_item = item_mut(&mut new_state, work_item_id);
    write_consumed_plan_review_binding(new_work_item, &review_content_id, &plan_revision, now)?;
    bump(new_work_item, now)?;
    Ok(Cow::Owned(new_state))
}

// ---------------------------------------------------------------------------------------------
// the bind and the withdrawal

/// `bind_plan_review_bundle(state, work_item_id, *, binding, now)` (line 17393): the sole writer
/// of `AWAITING_LOCAL_PLAN_REVIEW`. In order: the version; `binding` must be a dict with exactly
/// the keys `review_content_id`, `bundle_id`, `plan_revision` (`TypeError`); at a ready phase
/// only an `AWAITING_LOCAL_PLAN_REVIEW` item `BOUND` to an equal `review_content_id` answers the
/// input itself, every other is `PlanReviewAlreadyReadyError`; a phase outside the plan stage is
/// `PlanReviewPhaseNotPlanStageError`; then `_plan_review_binding_for_write` (no record is
/// `PlanReviewNotPublishedError`), `_assert_not_consumed`, and the record must be `PUBLISHED`
/// with `published == {review_content_id, plan_revision}` of the binding and the mirror `==` the
/// binding's `plan_revision` (`PlanReviewNotPublishedError`).
pub fn bind_plan_review_bundle<'s>(
    state: &'s Value,
    work_item_id: &str,
    binding: &Value,
    now: &str,
) -> Result<Cow<'s, Value>, WorkflowError> {
    let work_item = item_of(state, work_item_id)?;
    require_v2_1_plan_review(work_item)?;
    if !is_dict_with_keys(binding, c::_PLAN_REVIEW_BINDING_BOUND_KEYS) {
        return Err(builtin(
            "TypeError",
            format!(
                "bind_plan_review_bundle: malformed binding {}",
                py_repr_value(binding)
            ),
        ));
    }
    let binding_id = &binding["review_content_id"];
    let binding_revision = &binding["plan_revision"];
    let phase = get(work_item, "phase")?;
    if in_frozenset(phase, c::PLAN_REVIEW_READY_PHASES)? {
        let record = plan_review_binding_record(work_item, work_item_id)?;
        if phase.as_str() == Some("AWAITING_LOCAL_PLAN_REVIEW")
            && !record.is_null()
            && record["status"].as_str() == Some(c::PLAN_REVIEW_BINDING_BOUND)
            && py_eq(&record["bound"]["review_content_id"], binding_id)
        {
            return Ok(Cow::Borrowed(state));
        }
        return Err(raise(
            "PlanReviewAlreadyReadyError",
            format!(
                "{} is already at ready phase {} -- a bind never moves an item back to local \
                 review; nothing was written",
                py_repr_str(work_item_id),
                py_repr_value(phase)
            ),
        ));
    }
    if !in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)? {
        return Err(raise(
            "PlanReviewPhaseNotPlanStageError",
            not_plan_stage_message(work_item_id, phase, "bind a plan-review bundle")?,
        ));
    }
    let record = plan_review_binding_for_write(work_item, work_item_id)?;
    if record.is_null() {
        return Err(raise(
            "PlanReviewNotPublishedError",
            format!(
                "{} has no PUBLISHED plan_review_binding record -- publish the completed content \
                 (publish_plan_revision) before binding a bundle of it",
                py_repr_str(work_item_id)
            ),
        ));
    }
    assert_not_consumed(
        work_item,
        &record,
        work_item_id,
        binding_id,
        binding_revision,
    )?;
    let mut expected = Map::new();
    expected.insert("review_content_id".to_owned(), binding_id.clone());
    expected.insert("plan_revision".to_owned(), binding_revision.clone());
    let mirror = get(work_item, "plan_revision")?;
    if record["status"].as_str() != Some(c::PLAN_REVIEW_BINDING_PUBLISHED)
        || !py_eq(&record["published"], &Value::Object(expected))
        || !py_eq(mirror, binding_revision)
    {
        return Err(raise(
            "PlanReviewNotPublishedError",
            format!(
                "{}: the bundle's content (review_content_id {}, plan_revision {}) is not the \
                 published content (record {}, published {}, mirror {}) -- content the author \
                 never declared complete cannot enter review",
                py_repr_str(work_item_id),
                py_repr_value(binding_id),
                py_str_value(binding_revision),
                py_str_value(&record["status"]),
                py_repr_value(&record["published"]),
                py_repr_value(mirror)
            ),
        ));
    }
    let mut new_state = state.clone();
    let new_work_item = item_mut(&mut new_state, work_item_id);
    set(new_work_item, "phase", text("AWAITING_LOCAL_PLAN_REVIEW"));
    set(
        new_work_item,
        "current_bundle_id",
        binding["bundle_id"].clone(),
    );
    let mut bound = Map::new();
    bound.insert("status".to_owned(), text(c::PLAN_REVIEW_BINDING_BOUND));
    bound.insert("at".to_owned(), text(now));
    bound.insert("consumed".to_owned(), record["consumed"].clone());
    bound.insert("published".to_owned(), record["published"].clone());
    bound.insert("bound".to_owned(), binding.clone());
    set(new_work_item, "plan_review_binding", Value::Object(bound));
    bump(new_work_item, now)?;
    Ok(Cow::Owned(new_state))
}

/// `withdraw_plan_review(state, work_item_id, now)` (line 17479): from a ready phase to
/// `AMENDING_PLAN` (an open amendment) or `REVISING_PLAN`, writing `CONSUMED` from a `BOUND`
/// record's `bound` when `isinstance(bound.get("review_content_id"), str)` (the record is read
/// with `isinstance` and `.get`), else the legacy marker at the mirror. A non-ready phase is
/// `PlanReviewNotReadyError`.
pub fn withdraw_plan_review(
    state: &Value,
    work_item_id: &str,
    now: &str,
) -> Result<Value, WorkflowError> {
    let work_item = item_of(state, work_item_id)?;
    require_v2_1_plan_review(work_item)?;
    let phase = get(work_item, "phase")?;
    if !in_frozenset(phase, c::PLAN_REVIEW_READY_PHASES)? {
        return Err(raise(
            "PlanReviewNotReadyError",
            format!(
                "{} is at {}, not a ready plan-review phase -- nothing is under review to withdraw",
                py_repr_str(work_item_id),
                py_repr_value(phase)
            ),
        ));
    }
    let bound = match get(work_item, "plan_review_binding")? {
        Value::Object(record)
            if record
                .get("status")
                .is_some_and(|s| s.as_str() == Some(c::PLAN_REVIEW_BINDING_BOUND)) =>
        {
            record.get("bound").unwrap_or(&NULL)
        }
        _ => &NULL,
    };
    let open = plan_amendment_is_open(work_item)?;
    let mut new_state = state.clone();
    let new_work_item = item_mut(&mut new_state, work_item_id);
    let phase = if open {
        "AMENDING_PLAN"
    } else {
        "REVISING_PLAN"
    };
    set(new_work_item, "phase", text(phase));
    match bound {
        Value::Object(b) if b.get("review_content_id").is_some_and(Value::is_string) => {
            let id = b["review_content_id"].clone();
            let revision = py_subscript(bound, "plan_revision")?.clone();
            write_consumed_plan_review_binding(new_work_item, &id, &revision, now)?;
        }
        _ => {
            let revision = get(new_work_item, "plan_revision")?.clone();
            write_consumed_plan_review_binding(new_work_item, &Value::Null, &revision, now)?;
        }
    }
    bump(new_work_item, now)?;
    Ok(new_state)
}

/// `assert_plan_review_withdrawal_allowed(repo_root, work_item_id, *, explicit_id)` (line
/// 17530): a withdrawal needs the id given explicitly
/// (`PlanReviewWithdrawalNeedsExplicitIdError`), and an open plan-approval journal naming this
/// item (`journal.get("work_item_id") == work_item_id`) is `PlanApprovalInProgressError`; an
/// unreadable journal is `PlanApprovalJournalUnavailableError`.
pub fn assert_plan_review_withdrawal_allowed(
    repo_root: &Path,
    work_item_id: &str,
    explicit_id: bool,
) -> Result<(), WorkflowError> {
    if !explicit_id {
        return Err(raise(
            "PlanReviewWithdrawalNeedsExplicitIdError",
            format!(
                "{} is under plan review; /milestone-plan was not given its id explicitly, and a \
                 withdrawal consumes the bound content and discards both recorded stages -- run \
                 /milestone-plan {work_item_id} to withdraw deliberately. Nothing was written",
                py_repr_str(work_item_id)
            ),
        ));
    }
    let journal = read_plan_approval_journal(repo_root, Path::new(c::PLAN_APPROVAL_JOURNAL_PATH))?;
    if let Some(journal) = journal {
        if py_get(&journal, "work_item_id")?.and_then(Value::as_str) == Some(work_item_id) {
            return Err(raise(
                "PlanApprovalInProgressError",
                format!(
                    "an open plan-approval journal names {} -- resume or take it over through \
                     /approve-review plan {work_item_id}; nothing was withdrawn",
                    py_repr_str(work_item_id)
                ),
            ));
        }
    }
    Ok(())
}

/// `x[key]` for a key that is not a `str`, as Python indexes the decoded `work_items`: a dict
/// holds only `str` keys (an unhashable key is `TypeError`, a hashable one `KeyError`), a list and
/// a `str` take an `int` (`bool` included, negative from the end), anything else is not
/// subscriptable. A JSON number is taken as Python's `int` (`isinstance(key, int)`), which holds
/// because the reader refuses a float (DIV-FLOAT).
fn subscript_non_str(x: &Value, key: &Value) -> Result<Value, WorkflowError> {
    let index = |len: usize, what: &str| -> Result<usize, WorkflowError> {
        let Some(k) = key.as_i64().or_else(|| key.as_bool().map(i64::from)) else {
            return Err(builtin(
                "IndexError",
                "cannot fit 'int' into an index-sized integer",
            ));
        };
        let i = if k < 0 { k + len as i64 } else { k };
        if i < 0 || i >= len as i64 {
            return Err(builtin("IndexError", format!("{what} index out of range")));
        }
        Ok(i as usize)
    };
    match x {
        Value::Object(_) => match py_key(key, Hashing::DictKey)? {
            PyKey::Str(_) => unreachable!("a str key is not handed here"),
            _ => Err(builtin("KeyError", py_repr_value(key))),
        },
        Value::Array(a) if matches!(key, Value::Number(_) | Value::Bool(_)) => {
            Ok(a[index(a.len(), "list")?].clone())
        }
        Value::Array(_) => Err(builtin(
            "TypeError",
            format!(
                "list indices must be integers or slices, not {}",
                py_type_name(key)
            ),
        )),
        Value::String(s) if matches!(key, Value::Number(_) | Value::Bool(_)) => {
            let chars: Vec<char> = s.chars().collect();
            Ok(text(&chars[index(chars.len(), "string")?].to_string()))
        }
        Value::String(_) => Err(builtin(
            "TypeError",
            format!(
                "string indices must be integers, not '{}'",
                py_type_name(key)
            ),
        )),
        other => Err(builtin(
            "TypeError",
            format!("'{}' object is not subscriptable", py_type_name(other)),
        )),
    }
}

/// `validate_local_plan_review_preconditions_bound(repo_root, work_item)` (line 17835): the
/// version and phase check, then `assert_plan_review_bundle_bound(repo_root,
/// work_item["work_item_id"])` against the worktree's state file, whose advisory it answers.
/// A `work_item_id` that is not a `str` is looked up in that file's `work_items` as Python does;
/// should the lookup find a work item (a `work_items` that is not a dict, indexed by an `int`)
/// at a ready phase, the check is refused (`DIV-NONSTR-WORK-ITEM-ID`).
pub fn validate_local_plan_review_preconditions_bound(
    repo_root: &Path,
    work_item: &Value,
    io: &ReviewIo,
) -> Result<Option<String>, Error> {
    validate_local_plan_review_preconditions(work_item)?;
    let id = py_subscript(work_item, "work_item_id")?;
    if let Value::String(id) = id {
        return assert_plan_review_bundle_bound(repo_root, id, None, io);
    }
    let state = load_json(&crate::pyfmt::os::py_join(
        repo_root,
        Path::new(c::DEFAULT_STATE_PATH),
    ))?
    .unwrap_or(Value::Null);
    let found = subscript_non_str(py_subscript(&state, "work_items")?, id)?;
    let phase = get(&found, "phase")?;
    if !in_frozenset(phase, c::PLAN_REVIEW_READY_PHASES)? {
        return Err(raise(
            "PlanReviewNotReadyError",
            format!(
                "{} is at {}, not a ready plan-review phase -- no bound bundle to read",
                py_repr_value(id),
                py_repr_value(phase)
            ),
        )
        .into());
    }
    Err(builtin(
        "NotImplementedError",
        format!(
            "a work item id that is not a str ({}) indexing a work_items that is not a dict is \
             not supported (DIV-NONSTR-WORK-ITEM-ID)",
            py_repr_value(id)
        ),
    )
    .into())
}
