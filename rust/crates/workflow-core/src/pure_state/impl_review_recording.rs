//! The implementation-review recording and the provenance recovery of slice 5o: the bundle
//! generation's phase and head write (`record_bundle_generation`), the entry into
//! `APPLYING_REVIEW_FEEDBACK` (`enter_applying_review_feedback`), the recovery command's
//! confirmation check and state write (`validate_implementation_provenance_recovery_confirmation`,
//! `apply_implementation_provenance_recovery`), and the local implementation-review stage's
//! precondition and writer (`validate_local_implementation_review_preconditions`,
//! `record_local_implementation_review`).
//!
//! The state and the work item are decoded JSON a hand edit may have broken (D-011), so a wrong
//! type is CPython's own exception at the same point. The bundle-generation stage and outcome,
//! the verdict, the head, the bundle id, the round and the audit are taken as decoded values too,
//! as are the three arguments of the confirmation check; the work item id, the review content id,
//! the verdict text and the time come from the commands and are `str`.

use std::borrow::Cow;

use serde_json::{Map, Value};

use super::approval_basis::{bump, item_mut};
use super::bundle_generation::{
    bundle_generation_recovered_role_legal_committed_phases, bundle_generation_target_phase,
};
use super::raise;
use super::reconcile::no_attribute;
use super::review_counts::{count_review_round, ledger_entry};
use super::review_stages::{
    item_id_text, py_plus_one, record_optional_findings,
    require_implementation_review_stage_version, OptionalFindingContext,
};
use super::validate_item::validate_implementation_review_stages;
use super::validate_leaf::{get, in_frozenset, in_tuple, repr_sorted};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::git_transitions_5g2::set_item;
use crate::pyconst::Lit;
use crate::pyfmt::ops::py_in;
use crate::pyfmt::{py_repr_str, py_repr_value, py_strip, py_truthy};
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// The stages `record_bundle_generation` writes at.
const BUNDLE_GENERATION_STAGES: &[&str] = &["implementation", "post-fix"];
/// The two outcomes of `record_bundle_generation`.
const BUNDLE_GENERATION_OUTCOMES: &[&str] = &["ordinary", "same_content"];

/// `BUNDLE_GENERATION_LEGAL_SOURCE_PHASES_BY_STAGE[stage]` for a stage of the table.
fn legal_source_phases(stage: &str) -> Vec<&'static str> {
    let Lit::Map(entries) = c::BUNDLE_GENERATION_LEGAL_SOURCE_PHASES_BY_STAGE else {
        unreachable!("the table is a dict")
    };
    entries
        .iter()
        .find_map(|(k, v)| match (k, v) {
            (Lit::Str(k), Lit::Seq(phases)) if *k == stage => Some(
                phases
                    .iter()
                    .map(|p| match p {
                        Lit::Str(p) => *p,
                        _ => unreachable!("the phases are str"),
                    })
                    .collect(),
            ),
            _ => None,
        })
        .expect("the stage was checked against the table's keys")
}

/// `record_bundle_generation(state, work_item_id, *, stage, head, now, outcome="ordinary")`
/// (line 15241). The stage and the outcome are checked first (by equality: any other value,
/// of any type, is refused with its repr); then, on a copy of the state, the work item's phase
/// must be a legal source phase of the stage (`IMPLEMENTING` too for an `"implementation"`
/// stage of a `"1"` item at `IMPLEMENTING`; an unhashable phase is the `TypeError` of the
/// `frozenset` test), and at `AWAITING_FUNCTIONAL_REVIEW` the `technical_approval` (a falsy one
/// is an empty dict) must have the status `"STALE"`. The phase becomes the target phase of the
/// stage and version; an `"ordinary"` outcome records `head` and steps
/// `implementation_revision` (a falsy one counts as 0); the revision steps.
pub fn record_bundle_generation(
    state: &Value,
    work_item_id: &str,
    stage: &Value,
    head: &Value,
    now: &str,
    outcome: &Value,
) -> R<Value> {
    if !in_tuple(stage, BUNDLE_GENERATION_STAGES) {
        return Err(raise(
            "InvalidBundleGenerationStageError",
            format!(
                "reviewed_implementation_head is written only at the \"implementation\"/\
                 \"post-fix\" bundle-generation stage, got {}",
                py_repr_value(stage)
            ),
        )
        .into());
    }
    if !in_tuple(outcome, BUNDLE_GENERATION_OUTCOMES) {
        return Err(raise(
            "InvalidBundleGenerationOutcomeError",
            format!(
                "record_bundle_generation's outcome must be 'ordinary' or 'same_content' \
                 (D-Commit-Provenance's own two outcomes), got {}",
                py_repr_value(outcome)
            ),
        )
        .into());
    }
    let stage_text = stage.as_str().expect("a member of the stage tuple");
    let mut new_state = state.clone();
    let work_item = item_mut(&mut new_state, work_item_id)?;
    let current_phase = get(work_item, "phase")?.clone();
    let mut legal = legal_source_phases(stage_text);
    if stage_text == "implementation"
        && current_phase.as_str() == Some("IMPLEMENTING")
        && get(work_item, "governing_workflow_version")?.as_str() == Some("1")
    {
        legal.push("IMPLEMENTING");
    }
    if !in_frozenset(&current_phase, &legal)? {
        return Err(raise(
            "IllegalBundleGenerationSourcePhaseError",
            format!(
                "record_bundle_generation invoked from phase {} for stage {}, but the only legal \
                 source phase(s) for this stage are {}",
                py_repr_value(&current_phase),
                py_repr_str(stage_text),
                repr_sorted(&legal)
            ),
        )
        .into());
    }
    if current_phase.as_str() == Some("AWAITING_FUNCTIONAL_REVIEW") {
        // `(work_item.get("technical_approval") or {}).get("status")`
        let record = get(work_item, "technical_approval")?;
        let status = if py_truthy(record) {
            get(record, "status")?.clone()
        } else {
            Value::Null
        };
        if status.as_str() != Some("STALE") {
            return Err(raise(
                "BundleGenerationRequiresStaleTechnicalApprovalError",
                format!(
                    "record_bundle_generation invoked from phase 'AWAITING_FUNCTIONAL_REVIEW' \
                     requires technical_approval.status == 'STALE' (the functional-review \
                     bounded-fix marker) -- got {}",
                    py_repr_value(&status)
                ),
            )
            .into());
        }
    }
    let target =
        bundle_generation_target_phase(stage, get(work_item, "governing_workflow_version")?)?;
    set_item(work_item, "phase", Value::from(target))?;
    if outcome.as_str() == Some("ordinary") {
        set_item(work_item, "reviewed_implementation_head", head.clone())?;
        let revision = get(work_item, "implementation_revision")?;
        let revision = if py_truthy(revision) {
            revision.clone()
        } else {
            Value::from(0)
        };
        set_item(
            work_item,
            "implementation_revision",
            py_plus_one(&revision)?,
        )?;
    }
    bump(work_item, now)?;
    Ok(new_state)
}

/// `enter_applying_review_feedback(state, work_item_id, now)` (line 15347): on a copy of the
/// state, a work item at `AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW` moves to
/// `APPLYING_REVIEW_FEEDBACK` and its revision steps; any other phase (compared by equality) is
/// `IllegalApplyingReviewFeedbackEntryPhaseError`.
pub fn enter_applying_review_feedback(state: &Value, work_item_id: &str, now: &str) -> R<Value> {
    let mut new_state = state.clone();
    let work_item = item_mut(&mut new_state, work_item_id)?;
    let current_phase = get(work_item, "phase")?;
    if current_phase.as_str() != Some("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW") {
        return Err(raise(
            "IllegalApplyingReviewFeedbackEntryPhaseError",
            format!(
                "enter_applying_review_feedback invoked from phase {}, but the only legal source \
                 phase is 'AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW'",
                py_repr_value(current_phase)
            ),
        )
        .into());
    }
    set_item(work_item, "phase", Value::from("APPLYING_REVIEW_FEEDBACK"))?;
    bump(work_item, now)?;
    Ok(new_state)
}

/// `validate_implementation_provenance_recovery_confirmation(text, *, work_item_id,
/// superseded_commit)` (line 16287): the text must be truthy with something left after
/// `str.strip()`, and must contain `work_item_id` and then `superseded_commit` as substrings
/// (`UserConfirmationRejectedError`, the id tested before the commit). A falsy text of any type
/// is the empty refusal, a truthy text that is not a `str` has no `strip`, and a non-`str` id or
/// commit fails the `in <string>` test.
pub fn validate_implementation_provenance_recovery_confirmation(
    text: &Value,
    work_item_id: &Value,
    superseded_commit: &Value,
) -> Result<(), WorkflowError> {
    let empty = || {
        raise(
            "UserConfirmationRejectedError",
            format!(
                "user_confirmation is empty -- must name work_item_id {} and the exact superseded \
                 commit {} explicitly",
                py_repr_value(work_item_id),
                py_repr_value(superseded_commit)
            ),
        )
    };
    // `not text or not text.strip()`
    if !py_truthy(text) {
        return Err(empty());
    }
    let Value::String(text_str) = text else {
        return Err(no_attribute(text, "strip"));
    };
    if py_strip(text_str).is_empty() {
        return Err(empty());
    }
    if !py_in(work_item_id, text)? {
        return Err(raise(
            "UserConfirmationRejectedError",
            format!(
                "user_confirmation does not name work_item_id {}: {}",
                py_repr_value(work_item_id),
                py_repr_str(text_str)
            ),
        ));
    }
    if !py_in(superseded_commit, text)? {
        return Err(raise(
            "UserConfirmationRejectedError",
            format!(
                "user_confirmation does not name the exact superseded commit {}: {}",
                py_repr_value(superseded_commit),
                py_repr_str(text_str)
            ),
        ));
    }
    Ok(())
}

/// `apply_implementation_provenance_recovery(state, work_item_id, now)` (line 16316): on a copy
/// of the state, a work item at one of the recovered role's legal committed phases (by its
/// governing version; an unhashable phase is the `TypeError` of the `frozenset` test) keeps its
/// phase and steps its revision; any other phase is
/// `IllegalImplementationProvenanceRecoverySourcePhaseError`.
pub fn apply_implementation_provenance_recovery(
    state: &Value,
    work_item_id: &str,
    now: &str,
) -> R<Value> {
    let mut new_state = state.clone();
    let work_item = item_mut(&mut new_state, work_item_id)?;
    let phase = get(work_item, "phase")?;
    let legal = bundle_generation_recovered_role_legal_committed_phases(get(
        work_item,
        "governing_workflow_version",
    )?);
    if !in_frozenset(phase, legal)? {
        return Err(raise(
            "IllegalImplementationProvenanceRecoverySourcePhaseError",
            format!(
                "apply_implementation_provenance_recovery invoked for {} from phase {}, but the \
                 only legal source phase(s) are {}",
                py_repr_str(work_item_id),
                py_repr_value(phase),
                repr_sorted(legal)
            ),
        )
        .into());
    }
    bump(work_item, now)?;
    Ok(new_state)
}

/// `validate_local_implementation_review_preconditions(work_item)` (line 18170): the item is
/// governed by `"2.2"` and is at `AWAITING_LOCAL_IMPLEMENTATION_REVIEW` (by equality);
/// otherwise `WrongPhaseForImplementationReviewStageError` naming `str(work_item['work_item_id'])`.
pub fn validate_local_implementation_review_preconditions(
    work_item: &Value,
) -> Result<(), WorkflowError> {
    require_implementation_review_stage_version(work_item)?;
    let phase = get(work_item, "phase")?;
    if phase.as_str() != Some("AWAITING_LOCAL_IMPLEMENTATION_REVIEW") {
        return Err(raise(
            "WrongPhaseForImplementationReviewStageError",
            format!(
                "{}: phase is {}, not \"AWAITING_LOCAL_IMPLEMENTATION_REVIEW\" -- \
                 /review-implementation refuses rather than silently re-running (e.g. already \
                 completed this round)",
                item_id_text(work_item)?,
                py_repr_value(phase)
            ),
        ));
    }
    Ok(())
}

/// The keyword arguments of `record_local_implementation_review` after the state and the id.
pub struct LocalReview<'a> {
    pub verdict: &'a Value,
    pub bundle_id: &'a Value,
    pub review_content_id: &'a str,
    pub round: &'a Value,
    pub now: &'a str,
    pub audit: Option<&'a Value>,
    pub verdict_text: Option<&'a str>,
}

/// `record_local_implementation_review(state, work_item_id, *, verdict, bundle_id,
/// review_content_id, round, now, audit=None, verdict_text=None)` (line 18189): the verdict must
/// be one of `IMPLEMENTATION_REVIEW_VERDICTS` (an unhashable one is the `TypeError` of the
/// `frozenset` test); the preconditions are checked on a copy of the state. `APPROVE` starts a
/// fresh `implementation_review_stages` ledger for the content id (the local entry recorded,
/// the manual one `None`) and moves to `AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW`;
/// `REVISE` moves to `APPLYING_REVIEW_FEEDBACK`; both count the local round, record the
/// verdict's Optional findings, step the revision and validate the ledger. `BLOCK` answers the
/// input itself (`Cow::Borrowed`).
pub fn record_local_implementation_review<'s>(
    state: &'s Value,
    work_item_id: &str,
    r: &LocalReview,
) -> R<Cow<'s, Value>> {
    if !in_frozenset(r.verdict, c::IMPLEMENTATION_REVIEW_VERDICTS)? {
        return Err(raise(
            "UnknownImplementationReviewVerdictError",
            format!(
                "unknown implementation-review verdict: {}",
                py_repr_value(r.verdict)
            ),
        )
        .into());
    }
    let verdict = r.verdict.as_str().expect("a member of the verdict set");
    let mut new_state = state.clone();
    let work_item = item_mut(&mut new_state, work_item_id)?;
    validate_local_implementation_review_preconditions(work_item)?;
    match verdict {
        "APPROVE" => {
            let mut stages = Map::new();
            stages.insert(
                "review_content_id".to_owned(),
                Value::from(r.review_content_id),
            );
            stages.insert(
                c::LOCAL_MODEL_IMPLEMENTATION_REVIEW.to_owned(),
                ledger_entry(r.bundle_id, r.round, r.now, r.audit)?,
            );
            stages.insert(
                c::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW.to_owned(),
                Value::Null,
            );
            set_item(
                work_item,
                "implementation_review_stages",
                Value::Object(stages),
            )?;
            set_item(
                work_item,
                "phase",
                Value::from("AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"),
            )?;
        }
        "REVISE" => set_item(work_item, "phase", Value::from("APPLYING_REVIEW_FEEDBACK"))?,
        _ => return Ok(Cow::Borrowed(state)),
    }
    count_review_round(work_item, "implementation", "local")?;
    record_optional_findings(
        work_item,
        r.verdict_text,
        &OptionalFindingContext {
            verdict,
            stage: "implementation",
            role: c::LOCAL_MODEL_IMPLEMENTATION_REVIEW,
            round: r.round,
            review_content_id: r.review_content_id,
            now: r.now,
        },
    )?;
    bump(work_item, r.now)?;
    validate_implementation_review_stages(work_item)?;
    Ok(Cow::Owned(new_state))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pyfmt::ops::py_subscript;
    use serde_json::json;

    fn text(e: Error) -> String {
        format!("{}: {}", e.class_name(), e.message())
    }

    fn st(item: Value) -> Value {
        json!({"schema_version": 2, "work_items": {"w": item}})
    }

    /// `state["work_items"][work_item_id]`.
    fn item<'a>(state: &'a Value, work_item_id: &str) -> &'a Value {
        py_subscript(py_subscript(state, "work_items").unwrap(), work_item_id).unwrap()
    }

    fn keys(v: &Value) -> Vec<&str> {
        v.as_object().unwrap().keys().map(String::as_str).collect()
    }

    #[test]
    fn a_bundle_generation_writes_the_five_fields_in_order() {
        let s = st(json!({"phase": "SELF_REVIEWING_IMPLEMENTATION", "z": 1}));
        let out = record_bundle_generation(
            &s,
            "w",
            &json!("implementation"),
            &json!("abc"),
            "t",
            &json!("ordinary"),
        )
        .unwrap();
        let wi = item(&out, "w");
        assert_eq!(
            keys(wi),
            [
                "phase",
                "z",
                "reviewed_implementation_head",
                "implementation_revision",
                "state_revision",
                "last_transition"
            ]
        );
        assert_eq!(wi["phase"], "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW");
        assert_eq!(wi["implementation_revision"], 1);
        assert_eq!(wi["state_revision"], 2);
    }

    #[test]
    fn a_version_1_item_may_generate_from_implementing() {
        let s = st(json!({"phase": "IMPLEMENTING", "governing_workflow_version": "1"}));
        let out = record_bundle_generation(
            &s,
            "w",
            &json!("implementation"),
            &json!("h"),
            "t",
            &json!("same_content"),
        )
        .unwrap();
        assert_eq!(keys(item(&out, "w")).len(), 4);
        let s = st(json!({"phase": "IMPLEMENTING", "governing_workflow_version": "2.2"}));
        let err = record_bundle_generation(
            &s,
            "w",
            &json!("implementation"),
            &json!("h"),
            "t",
            &json!("ordinary"),
        )
        .unwrap_err();
        assert_eq!(
            text(err),
            "IllegalBundleGenerationSourcePhaseError: record_bundle_generation invoked from \
             phase 'IMPLEMENTING' for stage 'implementation', but the only legal source phase(s) \
             for this stage are ['SELF_REVIEWING_IMPLEMENTATION']"
        );
    }

    #[test]
    fn the_functional_review_phase_needs_a_stale_approval() {
        let s = st(json!({"phase": "AWAITING_FUNCTIONAL_REVIEW", "technical_approval": 0}));
        let err = record_bundle_generation(
            &s,
            "w",
            &json!("post-fix"),
            &json!("h"),
            "t",
            &json!("ordinary"),
        )
        .unwrap_err();
        assert!(text(err).ends_with("-- got None"));
        let s = st(json!({"phase": "AWAITING_FUNCTIONAL_REVIEW", "technical_approval": 5}));
        let err = record_bundle_generation(
            &s,
            "w",
            &json!("post-fix"),
            &json!("h"),
            "t",
            &json!("ordinary"),
        )
        .unwrap_err();
        assert_eq!(
            text(err),
            "AttributeError: 'int' object has no attribute 'get'"
        );
    }

    #[test]
    fn a_recovery_confirmation_names_the_id_and_the_commit() {
        let v = |t: Value, i: Value, s: Value| {
            validate_implementation_provenance_recovery_confirmation(&t, &i, &s)
                .map_err(|e| e.frame_text())
        };
        assert!(v(json!("recover w abc"), json!("w"), json!("abc")).is_ok());
        assert_eq!(
            v(json!(" \n"), json!("w"), json!("abc")).unwrap_err(),
            "UserConfirmationRejectedError: user_confirmation is empty -- must name work_item_id \
             'w' and the exact superseded commit 'abc' explicitly"
        );
        assert_eq!(
            v(json!(3), json!("w"), json!("abc")).unwrap_err(),
            "AttributeError: 'int' object has no attribute 'strip'"
        );
        assert_eq!(
            v(json!("w"), json!("w"), json!(1)).unwrap_err(),
            "TypeError: 'in <string>' requires string as left operand, not int"
        );
        assert_eq!(
            v(json!("w ABC"), json!("w"), json!("abc")).unwrap_err(),
            "UserConfirmationRejectedError: user_confirmation does not name the exact superseded \
             commit 'abc': 'w ABC'"
        );
    }

    #[test]
    fn a_local_block_answers_the_input_and_an_approve_starts_the_ledger() {
        let s = st(
            json!({"work_item_id": "w", "governing_workflow_version": "2.2",
            "phase": "AWAITING_LOCAL_IMPLEMENTATION_REVIEW"}),
        );
        let review = |verdict: &'static str| {
            let verdict = Value::from(verdict);
            let r = LocalReview {
                verdict: &verdict,
                bundle_id: &Value::Null,
                review_content_id: "c",
                round: &Value::Null,
                now: "t",
                audit: None,
                verdict_text: None,
            };
            record_local_implementation_review(&s, "w", &r).map(|out| match out {
                Cow::Borrowed(b) => (true, b.clone()),
                Cow::Owned(o) => (false, o),
            })
        };
        let (same, _) = review("BLOCK").unwrap();
        assert!(same);
        let (same, out) = review("APPROVE").unwrap();
        assert!(!same);
        let stages = &item(&out, "w")["implementation_review_stages"];
        assert_eq!(
            keys(stages),
            [
                "review_content_id",
                "LOCAL_MODEL_IMPLEMENTATION_REVIEW",
                "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"
            ]
        );
    }
}
