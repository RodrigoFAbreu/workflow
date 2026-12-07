//! The review-stage ledgers' writers and their guards (slice 3c-3): the two-stage plan-review and
//! implementation-review preconditions, `record_manual_plan_review` and
//! `record_manual_implementation_review` with their Optional-finding merge, the
//! `plan_review_binding` record and its consumed-content history, and the plan-stage phase
//! allow-list.
//!
//! Every function takes the decoded JSON values Python takes (a hand-edited state, D-011), so a
//! wrong type is CPython's own exception. No function here reads a file or runs git.

use serde_json::{Map, Value};

use super::raise;
use super::review_counts::{count_review_round, ledger_entry};
use super::validate_item::{
    validate_consumed_plan_review_content_ids, validate_implementation_review_stages,
    validate_plan_review_binding, validate_plan_review_stages,
};
use super::validate_leaf::{
    get, in_frozenset, normalize_implementation_review_stages, normalize_plan_review_stage_key,
    normalize_plan_review_stages, repr_sorted,
};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::feedback::parse_optional_findings;
use crate::pyfmt::conv::PyInt;
use crate::pyfmt::ops::{py_get, py_subscript};
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_str_value, py_truthy, py_type_name};

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// `x + 1` for a decoded JSON value `x`.
pub(crate) fn py_plus_one(x: &Value) -> Result<Value, WorkflowError> {
    match x {
        Value::Number(_) | Value::Bool(_) => Ok(PyInt::from_value(x)
            .expect("a number or a bool is an int")
            .plus_one()
            .to_value()),
        Value::String(_) => Err(builtin(
            "TypeError",
            "can only concatenate str (not \"int\") to str",
        )),
        Value::Array(_) => Err(builtin(
            "TypeError",
            "can only concatenate list (not \"int\") to list",
        )),
        other => Err(builtin(
            "TypeError",
            format!(
                "unsupported operand type(s) for +: '{}' and 'int'",
                py_type_name(other)
            ),
        )),
    }
}

/// `work_item['work_item_id']` formatted into an f-string.
pub(super) fn item_id_text(work_item: &Value) -> Result<String, WorkflowError> {
    Ok(py_str_value(py_subscript(work_item, "work_item_id")?))
}

// ---------------------------------------------------------------------------------------------
// the version guards

/// `_require_v2_1_plan_review(work_item)` (line 16405): the item is governed by one of the
/// `TWO_STAGE_PLAN_REVIEW_VERSIONS`.
pub fn require_v2_1_plan_review(work_item: &Value) -> Result<(), WorkflowError> {
    let version = get(work_item, "governing_workflow_version")?;
    if !in_frozenset(version, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)? {
        let id = item_id_text(work_item)?;
        return Err(raise(
            "WrongGoverningVersionForPlanReviewStageError",
            format!(
                "{id}: governing_workflow_version is {}, not one of {} -- the two-stage \
                 plan-review protocol applies to \"2.1\"/\"2.2\" work items alike",
                py_repr_value(version),
                repr_sorted(c::TWO_STAGE_PLAN_REVIEW_VERSIONS)
            ),
        ));
    }
    Ok(())
}

/// `_require_implementation_review_stage_version(work_item)` (line 18118): the item is governed
/// by `"2.2"` (an equality, not a membership test).
pub fn require_implementation_review_stage_version(work_item: &Value) -> Result<(), WorkflowError> {
    let version = get(work_item, "governing_workflow_version")?;
    if version.as_str() != Some("2.2") {
        let id = item_id_text(work_item)?;
        return Err(raise(
            "WrongGoverningVersionForImplementationReviewStageError",
            format!(
                "{id}: governing_workflow_version is {}, not \"2.2\" -- the two-stage \
                 implementation-review protocol applies only to \"2.2\" work items",
                py_repr_value(version)
            ),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// the ledgers' entries

fn normalized_stages(work_item: &Value, key: &str, plan: bool) -> Result<Value, WorkflowError> {
    let raw = get(work_item, key)?;
    let empty = Value::Object(Map::new());
    let stages = if py_truthy(raw) { raw } else { &empty };
    if plan {
        normalize_plan_review_stages(stages)
    } else {
        normalize_implementation_review_stages(stages)
    }
}

fn entry_of(stages: &Value, role: &str) -> Value {
    stages.get(role).cloned().unwrap_or(Value::Null)
}

/// `_stage_ledger_entries(work_item, stage)` (line 21411): the local and the manual ledger
/// entries of the stage (`None`, here `null`, for an absent one). Any `stage` but `"plan"` is the
/// implementation stage.
pub fn stage_ledger_entries(
    work_item: &Value,
    stage: &str,
) -> Result<(Value, Value), WorkflowError> {
    if stage == "plan" {
        let stages = normalized_stages(work_item, "plan_review_stages", true)?;
        Ok((
            entry_of(&stages, c::LOCAL_MODEL_PLAN_REVIEW),
            entry_of(&stages, c::MANUAL_EXTERNAL_PLAN_REVIEW),
        ))
    } else {
        let stages = normalized_stages(work_item, "implementation_review_stages", false)?;
        Ok((
            entry_of(&stages, c::LOCAL_MODEL_IMPLEMENTATION_REVIEW),
            entry_of(&stages, c::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW),
        ))
    }
}

/// `_local_approval_round(work_item, stage)` (line 18534): the `round` of the stage's local
/// ledger entry; an absent ledger, entry or key is Python's `KeyError` or `TypeError`.
pub fn local_approval_round(work_item: &Value, stage: &str) -> Result<Value, WorkflowError> {
    let (key, role, plan) = if stage == "plan" {
        ("plan_review_stages", c::LOCAL_MODEL_PLAN_REVIEW, true)
    } else {
        (
            "implementation_review_stages",
            c::LOCAL_MODEL_IMPLEMENTATION_REVIEW,
            false,
        )
    };
    let raw = py_subscript(work_item, key)?;
    let stages = if plan {
        normalize_plan_review_stages(raw)?
    } else {
        normalize_implementation_review_stages(raw)?
    };
    let entry = py_subscript(&stages, role)?;
    Ok(py_subscript(entry, "round")?.clone())
}

// ---------------------------------------------------------------------------------------------
// the advisory and the plan-stage messages

/// `check_manual_stage_bundle_id_advisory(feedback_bundle_id, current_bundle_id)` (line 16934):
/// a warning naming both values on a mismatch, `None` when they match.
pub fn check_manual_stage_bundle_id_advisory(
    feedback_bundle_id: &Value,
    current_bundle_id: &Value,
) -> Option<String> {
    if py_eq(feedback_bundle_id, current_bundle_id) {
        return None;
    }
    Some(format!(
        "bundle_id mismatch (advisory only, does not block ingestion): feedback bundle_id={}, \
         current recomputed bundle_id={}",
        py_repr_value(feedback_bundle_id),
        py_repr_value(current_bundle_id)
    ))
}

/// `_plan_review_bundle_id_advisory(current_bundle_id, bundle_id)` (line 17753): a `bundle_id`
/// differing from `current_bundle_id` is advisory only; a null pointer has nothing to compare.
pub fn plan_review_bundle_id_advisory(
    current_bundle_id: &Value,
    bundle_id: &Value,
) -> Option<String> {
    if current_bundle_id.is_null() {
        return None;
    }
    check_manual_stage_bundle_id_advisory(bundle_id, current_bundle_id)
}

/// `_plan_review_remedy_withdraw(work_item_id)` (line 17067).
pub fn plan_review_remedy_withdraw(work_item_id: &str) -> String {
    format!(
        "withdraw with /milestone-plan {work_item_id} (it consumes this content and discards both \
         recorded stages)"
    )
}

/// `_not_plan_stage_message(work_item_id, phase, action)` (line 17079): an unhashable `phase` is
/// `TypeError` at the allow-list test.
pub fn not_plan_stage_message(
    work_item_id: &str,
    phase: &Value,
    action: &str,
) -> Result<String, WorkflowError> {
    let message = format!(
        "{} is at phase {}, outside the plan stage (PLANNING/REVISING_PLAN/AMENDING_PLAN, or a \
         ready plan-review phase) -- refusing to {action}",
        py_repr_str(work_item_id),
        py_repr_value(phase)
    );
    if in_frozenset(phase, c::_AMENDMENT_REQUEST_ALLOWED_PHASES)? {
        return Ok(format!(
            "{message}; the route back to planning is /request-plan-amendment {work_item_id}"
        ));
    }
    Ok(format!(
        "{message}; this release sanctions no plan re-entry from this phase"
    ))
}

/// `assert_plan_stage_non_ready_phase(work_item, work_item_id, *, action)` (line 17089): for a
/// `TWO_STAGE_PLAN_REVIEW_VERSIONS` item, `action` runs only at `PLANNING`, `REVISING_PLAN` or
/// `AMENDING_PLAN`; a ready phase is `PlanReviewInProgressError`, any other phase
/// `PlanReviewPhaseNotPlanStageError`.
pub fn assert_plan_stage_non_ready_phase(
    work_item: &Value,
    work_item_id: &str,
    action: &str,
) -> Result<(), WorkflowError> {
    let version = get(work_item, "governing_workflow_version")?;
    if !in_frozenset(version, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)? {
        return Ok(());
    }
    let phase = get(work_item, "phase")?;
    if in_frozenset(phase, c::PLAN_REVIEW_NON_READY_PHASES)? {
        return Ok(());
    }
    if in_frozenset(phase, c::PLAN_REVIEW_READY_PHASES)? {
        return Err(raise(
            "PlanReviewInProgressError",
            format!(
                "{} is under plan review at {} -- refusing to {action} in place; the sanctioned \
                 exit is to {}",
                py_repr_str(work_item_id),
                py_repr_value(phase),
                plan_review_remedy_withdraw(work_item_id)
            ),
        ));
    }
    Err(raise(
        "PlanReviewPhaseNotPlanStageError",
        not_plan_stage_message(work_item_id, phase, action)?,
    ))
}

// ---------------------------------------------------------------------------------------------
// the plan_review_binding record and the consumed history

/// `_plan_review_binding_record(work_item, work_item_id)` (line 17184): the item's
/// `plan_review_binding`, shape-checked, `null` when there is none.
pub fn plan_review_binding_record(
    work_item: &Value,
    work_item_id: &str,
) -> Result<Value, WorkflowError> {
    validate_plan_review_binding(&Value::String(work_item_id.to_owned()), work_item)?;
    Ok(get(work_item, "plan_review_binding")?.clone())
}

/// `_consumed_plan_review_content_ids(work_item)` (line 17239): the union of the durable list and
/// the slot's non-null `consumed.review_content_id`, sorted.
pub fn consumed_plan_review_content_ids(work_item: &Value) -> Result<Vec<String>, WorkflowError> {
    validate_consumed_plan_review_content_ids(get(work_item, "work_item_id")?, work_item)?;
    let mut history: Vec<String> = match get(work_item, c::CONSUMED_PLAN_REVIEW_CONTENT_IDS_KEY)? {
        Value::Array(ids) => ids
            .iter()
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    let record = get(work_item, "plan_review_binding")?;
    if let Value::Object(record) = record {
        if let Some(Value::Object(consumed)) = record.get("consumed") {
            if let Some(Value::String(id)) = consumed.get("review_content_id") {
                history.push(id.clone());
            }
        }
    }
    history.sort();
    history.dedup();
    Ok(history)
}

/// `_write_consumed_plan_review_binding(work_item, *, review_content_id, plan_revision, now)`
/// (line 17276): the in-place `CONSUMED` write every transition that takes content out of review
/// uses. A null id writes the fail-closed legacy marker; the id is the raw, hand-editable value
/// a caller read (`request_plan_amendment` passes `plan_approval.get("approved_review_content_id")`),
/// so an `int` is kept and written, a list or dict is `TypeError` (unhashable). Mixed `str` and
/// `int` ids sort in CPython's set order for the `TypeError` of the pair (`DIV-HASH-SEED-ORDER`). Also the sole writer of
/// `consumed_plan_review_content_ids`: the id the slot held and the new one are added to the
/// durable history first, and an empty history leaves the key absent.
pub fn write_consumed_plan_review_binding(
    work_item: &mut Value,
    review_content_id: &Value,
    plan_revision: &Value,
    now: &str,
) -> Result<(), WorkflowError> {
    let mut set = crate::pyfmt::ops::PySet::new();
    for id in consumed_plan_review_content_ids(work_item)? {
        set.add(&Value::String(id))?;
    }
    if !review_content_id.is_null() {
        // `history.add(id)`: an unhashable id is `TypeError`; an `int` is kept as it is
        set.add(review_content_id)?;
    }
    let history = if set.is_empty() {
        Vec::new()
    } else {
        crate::pyfmt::ops::py_sorted(set.items())?
    };
    let map = work_item
        .as_object_mut()
        .expect("the history read above needs an object");
    if !history.is_empty() {
        map.insert(
            c::CONSUMED_PLAN_REVIEW_CONTENT_IDS_KEY.to_owned(),
            Value::Array(history),
        );
    }
    let mut consumed = Map::new();
    consumed.insert("review_content_id".to_owned(), review_content_id.clone());
    consumed.insert("plan_revision".to_owned(), plan_revision.clone());
    consumed.insert(
        "legacy".to_owned(),
        Value::Bool(review_content_id.is_null()),
    );
    let mut record = Map::new();
    record.insert(
        "status".to_owned(),
        Value::String(c::PLAN_REVIEW_BINDING_CONSUMED.to_owned()),
    );
    record.insert("at".to_owned(), Value::String(now.to_owned()));
    record.insert("consumed".to_owned(), Value::Object(consumed));
    record.insert("published".to_owned(), Value::Null);
    record.insert("bound".to_owned(), Value::Null);
    map.insert("plan_review_binding".to_owned(), Value::Object(record));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// the Optional-finding merge

const FINDING_IDENTITY: [&str; 5] = ["stage", "role", "round", "review_content_id", "verdict"];

/// What `ledger.setdefault(key, default)` is for a value that must be a dict.
fn setdefault_object<'a>(
    x: &'a mut Value,
    key: &str,
    default: Value,
) -> Result<&'a mut Value, WorkflowError> {
    match x {
        Value::Object(o) => Ok(o.entry(key.to_owned()).or_insert(default)),
        other => Err(builtin(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'setdefault'",
                py_type_name(other)
            ),
        )),
    }
}

/// `any(all(r.get(k) == ref.get(k) for k in identity) for r in raised)`: the identical reference
/// test of one finding's `raised` list; `raised` is iterated as Python does.
fn reference_present(
    raised: &Value,
    reference: &Map<String, Value>,
) -> Result<bool, WorkflowError> {
    let items = crate::pyfmt::ops::py_iter(raised)?;
    for r in &items {
        let mut all = true;
        for key in FINDING_IDENTITY {
            let theirs = py_get(r, key)?;
            let ours = reference.get(key);
            let same = match (theirs, ours) {
                (None, None) => true,
                (Some(a), Some(b)) => py_eq(a, b),
                (Some(a), None) => py_eq(a, &Value::Null),
                (None, Some(b)) => py_eq(&Value::Null, b),
            };
            if !same {
                all = false;
                break;
            }
        }
        if all {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `merge_optional_findings(work_item, findings, ref)` (line 16505): merges a verdict's Optional
/// findings into `work_item["optional_findings"]` in place. A finding already recorded gains one
/// reference unless an identical `(stage, role, round, review_content_id, verdict)` reference is
/// present; an empty list writes nothing, not even the key.
pub fn merge_optional_findings(
    work_item: &mut Value,
    findings: &[crate::feedback::OptionalFinding],
    reference: &Map<String, Value>,
) -> Result<(), WorkflowError> {
    if findings.is_empty() {
        return Ok(());
    }
    let item = setdefault_object(work_item, "optional_findings", Value::Object(Map::new()))?;
    for finding in findings {
        let mut default = Map::new();
        default.insert("digest".to_owned(), Value::String(finding.digest.clone()));
        default.insert("text".to_owned(), Value::String(finding.text.clone()));
        default.insert("raised".to_owned(), Value::Array(Vec::new()));
        let entry = setdefault_object(item, &finding.key, Value::Object(default))?;
        let raised = py_subscript(entry, "raised")?;
        if reference_present(raised, reference)? {
            continue;
        }
        match entry.get_mut("raised") {
            Some(Value::Array(list)) => list.push(Value::Object(reference.clone())),
            Some(other) => {
                return Err(builtin(
                    "AttributeError",
                    format!("'{}' object has no attribute 'append'", py_type_name(other)),
                ))
            }
            None => unreachable!("read above"),
        }
    }
    Ok(())
}

/// The arguments of `_record_optional_findings` after the work item.
pub struct OptionalFindingContext<'a> {
    pub verdict: &'a str,
    pub stage: &'a str,
    pub role: &'a str,
    pub round: &'a Value,
    pub review_content_id: &'a str,
    pub now: &'a str,
}

/// `_record_optional_findings(work_item, verdict_text, *, verdict, stage, role, round,
/// review_content_id, now)` (line 16522): only an `APPROVE` or `REVISE` verdict with a text.
pub fn record_optional_findings(
    work_item: &mut Value,
    verdict_text: Option<&str>,
    ctx: &OptionalFindingContext,
) -> Result<(), WorkflowError> {
    let Some(text) = verdict_text else {
        return Ok(());
    };
    if !c::OPTIONAL_FINDING_VERDICTS.contains(&ctx.verdict) {
        return Ok(());
    }
    let mut reference = Map::new();
    for (key, value) in [
        ("stage", Value::String(ctx.stage.to_owned())),
        ("role", Value::String(ctx.role.to_owned())),
        ("round", ctx.round.clone()),
        (
            "review_content_id",
            Value::String(ctx.review_content_id.to_owned()),
        ),
        ("verdict", Value::String(ctx.verdict.to_owned())),
        ("at", Value::String(ctx.now.to_owned())),
    ] {
        reference.insert(key.to_owned(), value);
    }
    merge_optional_findings(work_item, &parse_optional_findings(text), &reference)
}

// ---------------------------------------------------------------------------------------------
// the manual stage's preconditions and writers

/// The phase check shared by both manual preconditions.
fn require_phase(work_item: &Value, phase: &str, class: &str) -> Result<(), WorkflowError> {
    if !py_eq(get(work_item, "phase")?, &Value::String(phase.to_owned())) {
        return Err(raise(
            class,
            format!(
                "{}: phase is {}, not \"{phase}\"",
                item_id_text(work_item)?,
                py_repr_value(get(work_item, "phase")?)
            ),
        ));
    }
    Ok(())
}

fn require_current_content(
    feedback_review_content_id: &str,
    current_review_content_id: &str,
) -> Result<(), WorkflowError> {
    if feedback_review_content_id != current_review_content_id {
        return Err(raise(
            "StaleReviewContentIdError",
            format!(
                "feedback review_content_id {} does not match the current recomputed value {} -- \
                 this is a hard block, unlike the manual stage's advisory bundle_id check",
                py_repr_str(feedback_review_content_id),
                py_repr_str(current_review_content_id)
            ),
        ));
    }
    Ok(())
}

/// The ledger tests shared by both manual preconditions: a current local `APPROVE` for the same
/// content, and no manual entry yet.
fn require_ledger(
    work_item: &Value,
    stages: &Value,
    local_role: &str,
    manual_role: &str,
    current_review_content_id: &str,
    missing_class: &str,
    duplicate_class: &str,
) -> Result<(), WorkflowError> {
    let local = stages.get(local_role).unwrap_or(&Value::Null);
    let content_matches = stages
        .get("review_content_id")
        .is_some_and(|v| py_eq(v, &Value::String(current_review_content_id.to_owned())));
    let approved = if !content_matches || local.is_null() {
        false
    } else {
        py_eq(get(local, "verdict")?, &Value::String("APPROVE".to_owned()))
    };
    if !approved {
        return Err(raise(
            missing_class,
            format!(
                "{}: no current {local_role} APPROVE recorded for review_content_id {}",
                item_id_text(work_item)?,
                py_repr_str(current_review_content_id)
            ),
        ));
    }
    if !stages.get(manual_role).unwrap_or(&Value::Null).is_null() {
        return Err(raise(
            duplicate_class,
            format!(
                "{}: {manual_role} is already recorded against review_content_id {}",
                item_id_text(work_item)?,
                py_repr_str(current_review_content_id)
            ),
        ));
    }
    Ok(())
}

/// `validate_manual_plan_review_preconditions(work_item, *, current_review_content_id,
/// feedback_role, feedback_review_content_id)` (line 16877): the item is `"2.1"`/`"2.2"`-governed
/// and at `AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW`; the feedback's role is the canonical (or legacy)
/// manual role; its `review_content_id` is the current one; a current local `APPROVE` is recorded
/// for it; and no manual stage is recorded yet.
pub fn validate_manual_plan_review_preconditions(
    work_item: &Value,
    current_review_content_id: &str,
    feedback_role: &str,
    feedback_review_content_id: &str,
) -> Result<(), WorkflowError> {
    require_v2_1_plan_review(work_item)?;
    require_phase(
        work_item,
        "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
        "WrongPhaseForPlanReviewStageError",
    )?;
    let role = normalize_plan_review_stage_key(&Value::String(feedback_role.to_owned()));
    if role.as_str() != Some(c::MANUAL_EXTERNAL_PLAN_REVIEW) {
        return Err(raise(
            "WrongReviewerRoleError",
            format!(
                "REVIEW_FEEDBACK.md declares Reviewer role: {}, expected \"{}\" (or legacy \
                 \"manual_external_plan_review\")",
                py_repr_str(feedback_role),
                c::MANUAL_EXTERNAL_PLAN_REVIEW
            ),
        ));
    }
    require_current_content(feedback_review_content_id, current_review_content_id)?;
    let stages = normalized_stages(work_item, "plan_review_stages", true)?;
    require_ledger(
        work_item,
        &stages,
        c::LOCAL_MODEL_PLAN_REVIEW,
        c::MANUAL_EXTERNAL_PLAN_REVIEW,
        current_review_content_id,
        "MissingLocalApprovalForManualStageError",
        "DuplicateManualStageIngestionError",
    )
}

/// `validate_manual_implementation_review_preconditions(...)` (line 18208): the implementation
/// stage's counterpart; the feedback's role must be exactly the canonical manual role.
pub fn validate_manual_implementation_review_preconditions(
    work_item: &Value,
    current_review_content_id: &str,
    feedback_role: &str,
    feedback_review_content_id: &str,
) -> Result<(), WorkflowError> {
    require_implementation_review_stage_version(work_item)?;
    require_phase(
        work_item,
        "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
        "WrongPhaseForImplementationReviewStageError",
    )?;
    if feedback_role != c::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW {
        return Err(raise(
            "WrongReviewerRoleError",
            format!(
                "REVIEW_FEEDBACK.md declares Reviewer role: {}, expected \"{}\"",
                py_repr_str(feedback_role),
                c::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW
            ),
        ));
    }
    require_current_content(feedback_review_content_id, current_review_content_id)?;
    let stages = normalized_stages(work_item, "implementation_review_stages", false)?;
    require_ledger(
        work_item,
        &stages,
        c::LOCAL_MODEL_IMPLEMENTATION_REVIEW,
        c::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW,
        current_review_content_id,
        "MissingLocalApprovalForManualImplementationStageError",
        "DuplicateManualImplementationStageIngestionError",
    )
}

/// The arguments the two manual writers share after the state and the work item id.
pub struct ManualReview<'a> {
    pub verdict: &'a str,
    pub bundle_id: &'a Value,
    pub round: &'a Value,
    pub now: &'a str,
    pub current_review_content_id: &'a str,
    pub feedback_role: &'a str,
    pub feedback_review_content_id: &'a str,
    pub audit: Option<&'a Value>,
    pub verdict_text: Option<&'a str>,
}

/// `new_state["work_items"][work_item_id]`, checked before it is written to.
fn check_item(new_state: &Value, work_item_id: &str) -> Result<(), WorkflowError> {
    py_subscript(py_subscript(new_state, "work_items")?, work_item_id)?;
    Ok(())
}

fn item_mut<'a>(new_state: &'a mut Value, work_item_id: &str) -> &'a mut Value {
    new_state
        .get_mut("work_items")
        .and_then(|items| items.get_mut(work_item_id))
        .expect("checked by check_item")
}

fn set(work_item: &mut Value, key: &str, value: Value) {
    work_item
        .as_object_mut()
        .expect("an object: it was read with .get")
        .insert(key.to_owned(), value);
}

/// The tail both manual writers run once the phase is written.
fn finish_manual(
    work_item: &mut Value,
    stage: &str,
    role: &str,
    r: &ManualReview,
    optional_role: &str,
) -> Result<(), WorkflowError> {
    count_review_round(work_item, stage, "external")?;
    record_optional_findings(
        work_item,
        r.verdict_text,
        &OptionalFindingContext {
            verdict: r.verdict,
            stage,
            role: optional_role,
            round: r.round,
            review_content_id: r.current_review_content_id,
            now: r.now,
        },
    )?;
    let _ = role;
    let revision = match py_get(work_item, "state_revision")? {
        Some(v) => v.clone(),
        None => Value::from(1),
    };
    set(work_item, "state_revision", py_plus_one(&revision)?);
    set(
        work_item,
        "last_transition",
        Value::String(r.now.to_owned()),
    );
    Ok(())
}

/// `record_manual_plan_review(state, work_item_id, *, verdict, bundle_id, round, now,
/// current_review_content_id, feedback_role, feedback_review_content_id, audit=None,
/// verdict_text=None)` (line 16953): `/record-manual-plan-review`'s sole state write set.
/// `APPROVE` records the manual stage (the feedback's own `bundle_id` verbatim) and moves to
/// `AWAITING_PLAN_APPROVAL`; `REVISE` writes the `CONSUMED` binding and moves to
/// `REVISING_PLAN`; `BLOCK` writes nothing and returns the state unchanged.
pub fn record_manual_plan_review(
    state: &Value,
    work_item_id: &str,
    r: &ManualReview,
) -> Result<Value, WorkflowError> {
    if !c::PLAN_REVIEW_VERDICTS.contains(&r.verdict) {
        return Err(raise(
            "UnknownPlanReviewVerdictError",
            format!("unknown plan-review verdict: {}", py_repr_str(r.verdict)),
        ));
    }
    let mut new_state = state.clone();
    check_item(&new_state, work_item_id)?;
    validate_manual_plan_review_preconditions(
        item_mut(&mut new_state, work_item_id),
        r.current_review_content_id,
        r.feedback_role,
        r.feedback_review_content_id,
    )?;
    let work_item = item_mut(&mut new_state, work_item_id);
    match r.verdict {
        "APPROVE" => {
            let entry = ledger_entry(r.bundle_id, r.round, r.now, r.audit)?;
            let stages = work_item
                .get_mut("plan_review_stages")
                .and_then(Value::as_object_mut)
                .expect("a recorded local approval needs the ledger");
            stages.insert(c::MANUAL_EXTERNAL_PLAN_REVIEW.to_owned(), entry);
            set(
                work_item,
                "phase",
                Value::String("AWAITING_PLAN_APPROVAL".to_owned()),
            );
        }
        "REVISE" => {
            set(
                work_item,
                "phase",
                Value::String("REVISING_PLAN".to_owned()),
            );
            let revision = get(work_item, "plan_revision")?.clone();
            write_consumed_plan_review_binding(
                work_item,
                &Value::String(r.current_review_content_id.to_owned()),
                &revision,
                r.now,
            )?;
        }
        _ => return Ok(state.clone()),
    }
    finish_manual(
        work_item,
        "plan",
        c::MANUAL_EXTERNAL_PLAN_REVIEW,
        r,
        c::MANUAL_EXTERNAL_PLAN_REVIEW,
    )?;
    validate_plan_review_stages(work_item)?;
    Ok(new_state)
}

/// `record_manual_implementation_review(...)` (line 18269): the implementation stage's
/// counterpart. `APPROVE` records the manual stage and moves to
/// `AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW`; `REVISE` moves to `APPLYING_REVIEW_FEEDBACK`;
/// `BLOCK` writes nothing.
pub fn record_manual_implementation_review(
    state: &Value,
    work_item_id: &str,
    r: &ManualReview,
) -> Result<Value, WorkflowError> {
    if !c::IMPLEMENTATION_REVIEW_VERDICTS.contains(&r.verdict) {
        return Err(raise(
            "UnknownImplementationReviewVerdictError",
            format!(
                "unknown implementation-review verdict: {}",
                py_repr_str(r.verdict)
            ),
        ));
    }
    let mut new_state = state.clone();
    check_item(&new_state, work_item_id)?;
    validate_manual_implementation_review_preconditions(
        item_mut(&mut new_state, work_item_id),
        r.current_review_content_id,
        r.feedback_role,
        r.feedback_review_content_id,
    )?;
    let work_item = item_mut(&mut new_state, work_item_id);
    match r.verdict {
        "APPROVE" => {
            let entry = ledger_entry(r.bundle_id, r.round, r.now, r.audit)?;
            let stages = work_item
                .get_mut("implementation_review_stages")
                .and_then(Value::as_object_mut)
                .expect("a recorded local approval needs the ledger");
            stages.insert(c::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW.to_owned(), entry);
            set(
                work_item,
                "phase",
                Value::String("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW".to_owned()),
            );
        }
        "REVISE" => set(
            work_item,
            "phase",
            Value::String("APPLYING_REVIEW_FEEDBACK".to_owned()),
        ),
        _ => return Ok(state.clone()),
    }
    finish_manual(
        work_item,
        "implementation",
        c::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW,
        r,
        c::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW,
    )?;
    validate_implementation_review_stages(work_item)?;
    Ok(new_state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn keys(v: &Value) -> Vec<&str> {
        v.as_object().unwrap().keys().map(String::as_str).collect()
    }

    fn item() -> Value {
        json!({
            "work_item_id": "wi-1", "governing_workflow_version": "2.2",
            "phase": "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "plan_revision": 2, "state_revision": 5,
            "plan_review_stages": {"review_content_id": CID,
                "LOCAL_MODEL_PLAN_REVIEW": {"bundle_id": "b", "verdict": "APPROVE", "round": 1,
                    "completed_at": "t"},
                "MANUAL_EXTERNAL_PLAN_REVIEW": null},
            "review_round_counts": {"plan": {"local": 1, "external": 0}, "implementation": null}
        })
    }

    fn review<'a>(verdict: &'a str, text: Option<&'a str>) -> ManualReview<'a> {
        ManualReview {
            verdict,
            bundle_id: &Value::Null,
            round: &Value::Null,
            now: "now",
            current_review_content_id: CID,
            feedback_role: "MANUAL_EXTERNAL_PLAN_REVIEW",
            feedback_review_content_id: CID,
            audit: None,
            verdict_text: text,
        }
    }

    #[test]
    fn approve_replaces_the_manual_slot_in_place_and_appends_new_keys() {
        let state = json!({"work_items": {"wi-1": item()}});
        let new = record_manual_plan_review(&state, "wi-1", &review("APPROVE", None)).unwrap();
        let wi = &new["work_items"]["wi-1"];
        assert_eq!(wi["phase"], "AWAITING_PLAN_APPROVAL");
        assert_eq!(
            keys(&wi["plan_review_stages"]),
            [
                "review_content_id",
                "LOCAL_MODEL_PLAN_REVIEW",
                "MANUAL_EXTERNAL_PLAN_REVIEW"
            ]
        );
        assert_eq!(
            keys(wi)[..6],
            [
                "work_item_id",
                "governing_workflow_version",
                "phase",
                "plan_revision",
                "state_revision",
                "plan_review_stages"
            ]
        );
        assert_eq!(*keys(wi).last().unwrap(), "last_transition");
        assert_eq!(wi["state_revision"], 6);
        assert_eq!(wi["review_round_counts"]["plan"]["external"], 1);
        // the input is untouched
        assert_eq!(state["work_items"]["wi-1"], item());
    }

    #[test]
    fn revise_appends_the_history_and_the_binding_after_the_existing_keys() {
        let state = json!({"work_items": {"wi-1": item()}});
        let new = record_manual_plan_review(&state, "wi-1", &review("REVISE", None)).unwrap();
        let wi = &new["work_items"]["wi-1"];
        let k = keys(wi);
        let at = |name: &str| k.iter().position(|x| *x == name).unwrap();
        assert!(at("consumed_plan_review_content_ids") < at("plan_review_binding"));
        assert!(at("review_round_counts") < at("consumed_plan_review_content_ids"));
        assert_eq!(wi["consumed_plan_review_content_ids"], json!([CID]));
        assert_eq!(wi["plan_review_binding"]["consumed"]["plan_revision"], 2);
        assert_eq!(
            keys(&wi["plan_review_binding"]),
            ["status", "at", "consumed", "published", "bound"]
        );
    }

    #[test]
    fn block_returns_the_state_unchanged() {
        let state = json!({"work_items": {"wi-1": item()}});
        let new = record_manual_plan_review(&state, "wi-1", &review("BLOCK", Some("x"))).unwrap();
        assert_eq!(new, state);
    }

    #[test]
    fn the_optional_findings_ledger_is_appended_once_per_identical_reference() {
        let text = "Status: APPROVE\n\n## Optional findings\n\n- Tidy x.\n";
        let state = json!({"work_items": {"wi-1": item()}});
        let once =
            record_manual_plan_review(&state, "wi-1", &review("APPROVE", Some(text))).unwrap();
        let ledger = &once["work_items"]["wi-1"]["optional_findings"];
        let entry = ledger.as_object().unwrap().values().next().unwrap();
        assert_eq!(entry["raised"].as_array().unwrap().len(), 1);
        assert_eq!(keys(entry), ["digest", "text", "raised"]);
        assert_eq!(
            keys(&entry["raised"][0]),
            [
                "stage",
                "role",
                "round",
                "review_content_id",
                "verdict",
                "at"
            ]
        );
    }

    #[test]
    fn the_consumed_history_is_the_sorted_union_of_the_list_and_the_slot() {
        let wi = json!({"work_item_id": "w", "consumed_plan_review_content_ids": [CID],
            "plan_review_binding": {"consumed": {"review_content_id": "0".repeat(64)}}});
        let ids = consumed_plan_review_content_ids(&wi).unwrap();
        assert_eq!(ids, vec!["0".repeat(64), CID.to_owned()]);
    }

    #[test]
    fn an_absent_state_revision_is_appended_before_last_transition() {
        let mut it = item();
        it.as_object_mut().unwrap().remove("state_revision");
        let state = json!({"work_items": {"wi-1": it}});
        let new = record_manual_plan_review(&state, "wi-1", &review("APPROVE", None)).unwrap();
        let k = keys(&new["work_items"]["wi-1"]);
        assert_eq!(k[k.len() - 2..], ["state_revision", "last_transition"]);
        assert_eq!(new["work_items"]["wi-1"]["state_revision"], 2);
    }

    #[test]
    fn the_manual_slot_keeps_its_position_when_it_is_not_the_last_key() {
        let mut it = item();
        it["plan_review_stages"] = json!({
            "MANUAL_EXTERNAL_PLAN_REVIEW": null,
            "review_content_id": CID,
            "LOCAL_MODEL_PLAN_REVIEW": {"bundle_id": "b", "verdict": "APPROVE", "round": 1,
                "completed_at": "t"}
        });
        let state = json!({"work_items": {"wi-1": it}});
        let new = record_manual_plan_review(&state, "wi-1", &review("APPROVE", None)).unwrap();
        assert_eq!(
            keys(&new["work_items"]["wi-1"]["plan_review_stages"]),
            [
                "MANUAL_EXTERNAL_PLAN_REVIEW",
                "review_content_id",
                "LOCAL_MODEL_PLAN_REVIEW"
            ]
        );
    }

    #[test]
    fn the_publication_status_lists_row_status_remedy_before_the_extras() {
        use super::super::review_bundles::{
            plan_review_publication_status, ReviewContentSource, ReviewIo,
        };
        /// A source no row of this test reaches.
        struct Unused;
        impl ReviewContentSource for Unused {
            fn plan_stage_worktree_id(
                &self,
                _repo_root: &std::path::Path,
                _work_item_id: &str,
            ) -> Result<String, crate::wferr::Error> {
                unreachable!("the row needs no content id")
            }
            fn implementation_stage_id(
                &self,
                _repo_root: &std::path::Path,
                _base_commit: &Value,
                _work_item_type: &Value,
                _work_item_id: &str,
                _artifacts_path: &str,
            ) -> Result<String, crate::wferr::Error> {
                unreachable!("the row needs no content id")
            }
        }
        let mut it = item();
        it["phase"] = json!("IMPLEMENTING");
        let state = json!({"work_items": {"wi-1": it}});
        let io = ReviewIo {
            content: &Unused,
            temp: &crate::temp::SystemTempRoot,
        };
        let status =
            plan_review_publication_status(std::path::Path::new("."), &state, "wi-1", &io).unwrap();
        let k: Vec<&str> = status.fields.keys().map(String::as_str).collect();
        assert_eq!(k, ["work_item_id", "phase", "row", "status", "remedy"]);
    }
}
