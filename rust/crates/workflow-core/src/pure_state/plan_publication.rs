//! The plan-revision publication of slice 5q (`D-Plan-Revision-Publication` and
//! `D-Plan-Review-Bundle-Binding` of `workflow_state.py`): `publish_plan_revision`, the single
//! writer of a plan-revision bump into the state's mirror, and its two-stage branch
//! `_publish_plan_revision_two_stage`, which writes the `PUBLISHED` record a later bind must
//! match.
//!
//! The state and the work item are decoded JSON a hand edit may have broken (D-011), so a wrong
//! type is CPython's own exception at the same point. `plan_revision` and `review_content_id`
//! are any decoded value (Python stores the revision as it came and type-checks only the id); the
//! work item id and the time come from the commands and are `str`.

use std::borrow::Cow;

use serde_json::{Map, Value};

use super::approval_basis::{bump, item_mut};
use super::plan_review_binding::{assert_not_consumed, plan_review_binding_for_write};
use super::raise;
use super::review_stages::assert_plan_stage_non_ready_phase;
use super::validate_leaf::{get, hex_match_dollar, in_frozenset, repr_sorted};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::git_transitions_5g2::set_item;
use crate::pyfmt::ops::py_subscript;
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value};
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// The phase the `"1"` branch writes.
const ONE_TARGET_PHASE: &str = "AWAITING_EXTERNAL_PLAN_REVIEW";

/// `state["work_items"][work_item_id]` of the input state.
fn item_of<'a>(state: &'a Value, work_item_id: &str) -> Result<&'a Value, WorkflowError> {
    py_subscript(py_subscript(state, "work_items")?, work_item_id)
}

/// `publish_plan_revision(state, work_item_id, plan_revision, now, *, review_content_id=None)`
/// (line 11281). In order: a terminal phase (`frozenset` membership: an unhashable phase is
/// `TypeError`) is `TerminalPlanRevisionPublicationError`; a `TWO_STAGE_PLAN_REVIEW_VERSIONS`
/// version (`frozenset`) goes to [`publish_plan_revision_two_stage`]; a version other than the
/// exact `str` `"1"` is `UnsupportedGoverningVersionError`. For `"1"`, a mirror `==` the
/// revision at `AWAITING_EXTERNAL_PLAN_REVIEW` answers the input itself (`Cow::Borrowed`, Python's
/// `return state`); otherwise the copy gets the revision as it came, the phase
/// `AWAITING_EXTERNAL_PLAN_REVIEW` and the revision step. `review_content_id` is ignored there.
pub fn publish_plan_revision<'s>(
    state: &'s Value,
    work_item_id: &str,
    plan_revision: &Value,
    now: &str,
    review_content_id: &Value,
) -> R<Cow<'s, Value>> {
    let work_item = item_of(state, work_item_id)?;
    if in_frozenset(get(work_item, "phase")?, c::TERMINAL_PHASES)? {
        return Err(raise(
            "TerminalPlanRevisionPublicationError",
            format!(
                "{} is at terminal phase {} -- a plan revision can never be published against a \
                 completed work item",
                py_repr_str(work_item_id),
                py_repr_value(get(work_item, "phase")?)
            ),
        )
        .into());
    }
    let governing_version = get(work_item, "governing_workflow_version")?;
    if in_frozenset(governing_version, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)? {
        return publish_plan_revision_two_stage(
            state,
            work_item_id,
            plan_revision,
            now,
            review_content_id,
        );
    }
    if governing_version.as_str() != Some("1") {
        return Err(raise(
            "UnsupportedGoverningVersionError",
            format!(
                "{} has governing_workflow_version {}, expected \"1\" or one of {}",
                py_repr_str(work_item_id),
                py_repr_value(governing_version),
                repr_sorted(c::TWO_STAGE_PLAN_REVIEW_VERSIONS)
            ),
        )
        .into());
    }
    if py_eq(get(work_item, "plan_revision")?, plan_revision)
        && get(work_item, "phase")?.as_str() == Some(ONE_TARGET_PHASE)
    {
        return Ok(Cow::Borrowed(state));
    }
    let mut new_state = state.clone();
    let new_work_item = item_mut(&mut new_state, work_item_id)?;
    set_item(new_work_item, "plan_revision", plan_revision.clone())?;
    set_item(new_work_item, "phase", Value::from(ONE_TARGET_PHASE))?;
    bump(new_work_item, now)?;
    Ok(Cow::Owned(new_state))
}

/// `_publish_plan_revision_two_stage(state, work_item_id, plan_revision, now, *,
/// review_content_id)` (line 11368). In order: the plan-stage allow-list
/// (`assert_plan_stage_non_ready_phase` with the action `publish a plan revision`); the id must
/// be a `str` matching `^[0-9a-f]{64}$` with `re.match` (`$` also matches before one final
/// `"\n"`), else `TypeError` with its repr; the record (`_plan_review_binding_for_write`) and
/// `_assert_not_consumed` with the id and the revision as they came. A mirror `==` the revision
/// and a `PUBLISHED` record whose `published` `==` `{review_content_id, plan_revision}` (dict
/// equality: key order does not matter, `True == 1`) answers the input itself. Otherwise the copy
/// gets the revision and the `PUBLISHED` record (`status`, `at`, the record's `consumed` or
/// `null`, `published`, `bound: null`, in that key order), then the revision step; the phase is
/// left as it is.
pub fn publish_plan_revision_two_stage<'s>(
    state: &'s Value,
    work_item_id: &str,
    plan_revision: &Value,
    now: &str,
    review_content_id: &Value,
) -> R<Cow<'s, Value>> {
    let work_item = item_of(state, work_item_id)?;
    assert_plan_stage_non_ready_phase(work_item, work_item_id, "publish a plan revision")?;
    if !review_content_id
        .as_str()
        .is_some_and(|id| hex_match_dollar(id, 64))
    {
        return Err(WorkflowError::builtin(
            "TypeError",
            format!(
                "publish_plan_revision({}): a TWO_STAGE_PLAN_REVIEW_VERSIONS item requires \
                 review_content_id=<the fresh plan-stage id>, got {}",
                py_repr_str(work_item_id),
                py_repr_value(review_content_id)
            ),
        )
        .into());
    }
    let record = plan_review_binding_for_write(work_item, work_item_id)?;
    assert_not_consumed(
        work_item,
        &record,
        work_item_id,
        review_content_id,
        plan_revision,
    )?;
    let mut published = Map::new();
    published.insert("review_content_id".to_owned(), review_content_id.clone());
    published.insert("plan_revision".to_owned(), plan_revision.clone());
    let published = Value::Object(published);
    // `record` is shape-checked (`_validate_plan_review_binding`): a dict holding exactly the
    // binding's keys, so its subscripts cannot fail.
    if py_eq(get(work_item, "plan_revision")?, plan_revision)
        && !record.is_null()
        && record["status"].as_str() == Some(c::PLAN_REVIEW_BINDING_PUBLISHED)
        && py_eq(&record["published"], &published)
    {
        return Ok(Cow::Borrowed(state));
    }
    let consumed = if record.is_null() {
        Value::Null
    } else {
        record["consumed"].clone()
    };
    let mut binding = Map::new();
    binding.insert(
        "status".to_owned(),
        Value::from(c::PLAN_REVIEW_BINDING_PUBLISHED),
    );
    binding.insert("at".to_owned(), Value::from(now));
    binding.insert("consumed".to_owned(), consumed);
    binding.insert("published".to_owned(), published);
    binding.insert("bound".to_owned(), Value::Null);
    let mut new_state = state.clone();
    let new_work_item = item_mut(&mut new_state, work_item_id)?;
    set_item(new_work_item, "plan_revision", plan_revision.clone())?;
    set_item(new_work_item, "plan_review_binding", Value::Object(binding))?;
    bump(new_work_item, now)?;
    Ok(Cow::Owned(new_state))
}
