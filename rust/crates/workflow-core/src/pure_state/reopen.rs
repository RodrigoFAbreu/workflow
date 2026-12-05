//! The pull-request reopening of slice 3c-4b: `reopen_work_item` and `reopen_for_stored_fact`.
//!
//! The evidence of a work item, the cause keys, `pr_key_actionable` and `is_retired_legacy_item`
//! are slice GP-1's native `gate_policy_evidence` functions. The effective policy (slice GP-2),
//! the reopen candidate and the anchor position (slice GP-3) read the repository and go through
//! [`GatePolicySeam`] until those slices land (D-015). A refusal is `EvidenceRefusedError(code,
//! message)`; `reopen_for_stored_fact` turns one into the `refused` code of its outcome.

use std::path::Path;

use serde_json::{Map, Value};

use super::completion::incomplete_children;
use super::gate_policy_seam::GatePolicySeam;
use super::review_stages::py_plus_one;
use super::validate_leaf::{get, in_frozenset};
use crate::constants as c;
use crate::errors::{Attr, WorkflowError};
use crate::gate_policy_constants::{GATE_EVIDENCE_KEY, REOPENABLE_PHASES, SOURCE_WORKFLOW_GH};
use crate::gate_policy_evidence as evidence_of;
use crate::gate_policy_history::{self as history, Gp};
use crate::pyfmt::ops::{py_get, py_in, py_iter, py_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::{py_eq, py_repr_value, py_str_value, py_truthy};
use crate::wferr::Error;

fn refuse(code: &str, message: impl AsRef<str>) -> Error {
    Error::Workflow(WorkflowError::evidence_refused(code, message))
}

/// `(state.get("work_items") or {}).get(work_item_id)`: the work item or `None`.
fn lookup_item<'a>(
    state: &'a Value,
    work_item_id: &Value,
) -> Result<Option<&'a Value>, WorkflowError> {
    let items = get(state, "work_items")?;
    if !py_truthy(items) {
        // `{}.get(work_item_id)` still hashes the key
        py_key(work_item_id, Hashing::DictKey)?;
        return Ok(None);
    }
    let Value::Object(map) = items else {
        // a truthy non-dict has no `.get`
        return Err(py_get(items, "x").unwrap_err());
    };
    Ok(match py_key(work_item_id, Hashing::DictKey)? {
        PyKey::Str(s) => map.get(&s),
        _ => None,
    })
}

/// `reopen_work_item(state, work_item_id, *, cause, fact, now, repo_root)` (line 21855).
// the arguments of the Python function plus the git and cache context of GP-2
#[allow(clippy::too_many_arguments)]
pub fn reopen_work_item(
    cx: Gp<'_>,
    seam: &dyn GatePolicySeam,
    state: &Value,
    work_item_id: &Value,
    cause: &Value,
    fact: &Value,
    now: &Value,
    repo_root: &Path,
) -> Result<Value, Error> {
    let Some(work_item) = lookup_item(state, work_item_id)?.filter(|w| w.is_object()) else {
        return Err(refuse(
            "reopen_unknown_work_item",
            format!("{} names no work item", py_repr_value(work_item_id)),
        ));
    };
    let id = py_str_value(work_item_id);
    let phase = get(work_item, "phase")?;
    if !in_frozenset(phase, REOPENABLE_PHASES)? {
        // `sorted(gate_policy.REOPENABLE_PHASES)`
        let mut sorted_phases: Vec<Value> =
            REOPENABLE_PHASES.iter().map(|p| Value::from(*p)).collect();
        sorted_phases.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        return Err(refuse(
            "reopen_phase_illegal",
            format!(
                "{id}: a reopen is legal only from {}, not {}",
                py_repr_value(&Value::Array(sorted_phases)),
                py_repr_value(phase)
            ),
        ));
    }
    if evidence_of::is_retired_legacy_item(work_item) {
        return Err(refuse(
            "reopen_retired_legacy_item",
            format!(
                "{id}: a retired legacy item is closed by design; start a new work item for \
                 further work"
            ),
        ));
    }
    let workflow_gh = match fact {
        Value::Object(_) => {
            let provenance = get(fact, "provenance")?;
            let empty = Value::Object(Map::new());
            let provenance = if py_truthy(provenance) {
                provenance
            } else {
                &empty
            };
            get(provenance, "source")?.as_str() == Some(SOURCE_WORKFLOW_GH)
        }
        _ => false,
    };
    if !workflow_gh {
        return Err(refuse(
            "pr_fact_not_workflow_gh",
            "a reopen reads only the Workflow's own (workflow_gh) pull-request fact",
        ));
    }
    if get(fact, "state")?.as_str() == Some("merged") {
        return Err(refuse(
            "pr_merged",
            format!("{id}: the pull request is merged; the follow-up is a new work item"),
        ));
    }
    let policy = py_subscript(
        &history::effective_policy(cx, repo_root, state, false)?,
        "policy",
    )?
    .clone();
    if !py_truthy(py_subscript(
        py_subscript(&policy, "pr_review")?,
        "enabled",
    )?) {
        return Err(refuse(
            "pr_review_disabled",
            "pr_review is disabled in the policy in effect",
        ));
    }
    if !evidence_of::pr_key_actionable(&policy, fact, cause)? {
        return Err(refuse(
            "cause_not_actionable",
            format!(
                "{} does not reopen under the policy in effect for this fact",
                py_repr_value(cause)
            ),
        ));
    }
    let position = seam.position_of(
        repo_root,
        work_item_id,
        work_item,
        py_subscript(fact, "head")?,
        get(fact, "identity_at_head")?,
    )?;
    let causes = evidence_of::evidential_causes(&position, fact)?;
    if !causes
        .iter()
        .any(|c| py_eq(cause, &Value::from(c.as_str())))
    {
        return Err(refuse(
            "cause_not_actionable",
            format!(
                "the fact does not evidence {} against the anchor (position {})",
                py_repr_value(cause),
                py_repr_value(&position)
            ),
        ));
    }
    let key = match evidence_of::cause_key(cause, fact)? {
        Some(k) => Value::String(k),
        None => Value::Null,
    };
    let mut evidence = evidence_of::gate_evidence_of(work_item)?;
    let key_text = py_str_value(&key);
    if py_in(
        &key,
        py_subscript(py_subscript(&evidence, "pr_keys")?, "applied")?,
    )? {
        return Err(refuse(
            "key_consumed",
            format!("{key_text} was already applied by /apply-pr-review"),
        ));
    }
    if phase.as_str() == Some("AWAITING_FUNCTIONAL_REVIEW")
        && py_in(
            &key,
            py_subscript(py_subscript(&evidence, "pr_keys")?, "reopened_for")?,
        )?
    {
        return Err(refuse(
            "already_reopened",
            format!("{key_text} already caused a reopening entry"),
        ));
    }
    // `work_item_id` names an item, so it is a `str` from here on
    let blocking = incomplete_children(state, work_item_id.as_str().unwrap_or_default())?;
    if !blocking.is_empty() {
        let listing = format!(
            "[{}]",
            blocking
                .iter()
                .map(|b| crate::pyfmt::py_repr_str(b))
                .collect::<Vec<_>>()
                .join(", ")
        );
        return Err(refuse(
            "incomplete_child",
            format!("{id}: child work item(s) {listing} have not reached MILESTONE_COMPLETE"),
        ));
    }
    if phase.as_str() == Some("MILESTONE_COMPLETE") {
        let plan_path = get(work_item, "plan_path")?;
        let resolves = if !py_truthy(plan_path) {
            false
        } else if let Value::String(p) = plan_path {
            crate::pyfmt::os::py_is_file(&crate::pyfmt::os::py_join(repo_root, Path::new(p)))
        } else {
            return Err(Error::builtin(
                "TypeError",
                format!(
                    "unsupported operand type(s) for /: 'PosixPath' and '{}'",
                    crate::pyfmt::py_type_name(plan_path)
                ),
            ));
        };
        if !resolves {
            return Err(refuse(
                "reopen_plan_archived",
                format!(
                    "{id}: plan_path {} does not resolve; restore the plan from \
                     docs/milestones/completed/ to plan_path, then retry",
                    py_repr_value(plan_path)
                ),
            ));
        }
    }
    let mut new_state = state.clone();
    let reopened_for = py_subscript(py_subscript(&evidence, "pr_keys")?, "reopened_for")?;
    let reopened_type = crate::pyfmt::py_type_name(reopened_for);
    if !py_in(&key, reopened_for)? {
        let Value::Object(e) = &mut evidence else {
            unreachable!("evidence was subscripted")
        };
        let Some(Value::Object(keys)) = e.get_mut("pr_keys") else {
            unreachable!("pr_keys was subscripted")
        };
        let Some(Value::Array(list)) = keys.get_mut("reopened_for") else {
            // `.append` on a non-list
            return Err(Error::builtin(
                "AttributeError",
                format!("'{reopened_type}' object has no attribute 'append'"),
            ));
        };
        list.push(key.clone());
    }
    let new_item = new_item_mut(&mut new_state, work_item_id)?;
    new_item.insert(GATE_EVIDENCE_KEY.into(), evidence);
    let mut reopenings = match py_get(&Value::Object(new_item.clone()), c::REOPENINGS_KEY)? {
        Some(v) if py_truthy(v) => py_iter(v)?,
        _ => Vec::new(),
    };
    let mut entry = Map::new();
    entry.insert("n".into(), Value::from(reopenings.len() as i64 + 1));
    entry.insert("at".into(), now.clone());
    entry.insert("from_phase".into(), phase.clone());
    entry.insert("cause".into(), cause.clone());
    entry.insert(
        "pr_number".into(),
        py_subscript(py_subscript(fact, "pr")?, "number")?.clone(),
    );
    entry.insert("pr_head".into(), py_subscript(fact, "head")?.clone());
    entry.insert("fact_id".into(), py_subscript(fact, "fact_id")?.clone());
    entry.insert("key".into(), key);
    reopenings.push(Value::Object(entry));
    new_item.insert(c::REOPENINGS_KEY.into(), Value::Array(reopenings));
    new_item.insert("phase".into(), Value::from("AWAITING_FUNCTIONAL_REVIEW"));
    let revision = match new_item.get("state_revision") {
        Some(v) => py_plus_one(v)?,
        None => Value::from(2),
    };
    new_item.insert("state_revision".into(), revision);
    new_item.insert("last_transition".into(), now.clone());
    Ok(new_state)
}

fn new_item_mut<'a>(
    state: &'a mut Value,
    work_item_id: &Value,
) -> Result<&'a mut Map<String, Value>, WorkflowError> {
    let id = work_item_id.as_str().unwrap_or_default();
    match state
        .get_mut("work_items")
        .and_then(|items| items.get_mut(id))
    {
        Some(Value::Object(item)) => Ok(item),
        _ => unreachable!("the work item was found in the state"),
    }
}

/// `reopen_for_stored_fact(repo_root, state, work_item_id, *, now)` (line 21947): the state and
/// the outcome `{reopened, cause, key, refused}`.
pub fn reopen_for_stored_fact(
    cx: Gp<'_>,
    seam: &dyn GatePolicySeam,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
    now: &Value,
) -> Result<(Value, Value), Error> {
    let mut outcome = Map::new();
    outcome.insert("reopened".into(), Value::Bool(false));
    outcome.insert("cause".into(), Value::Null);
    outcome.insert("key".into(), Value::Null);
    outcome.insert("refused".into(), Value::Null);
    let items = py_subscript(state, "work_items")?;
    let work_item = crate::pyfmt::conv::py_getitem(items, work_item_id)?;
    if !in_frozenset(get(&work_item, "phase")?, REOPENABLE_PHASES)? {
        return Ok((state.clone(), Value::Object(outcome)));
    }
    let policy = py_subscript(
        &history::effective_policy(cx, repo_root, state, false)?,
        "policy",
    )?
    .clone();
    let candidate = seam.reopen_candidate(repo_root, state, work_item_id, &policy)?;
    if candidate.is_null() {
        return Ok((state.clone(), Value::Object(outcome)));
    }
    let fact = py_subscript(&evidence_of::gate_evidence_of(&work_item)?, "pr")?.clone();
    let cause = py_subscript(&candidate, "cause")?;
    match reopen_work_item(cx, seam, state, work_item_id, cause, &fact, now, repo_root) {
        Ok(new_state) => {
            outcome.insert("reopened".into(), Value::Bool(true));
            outcome.insert("cause".into(), cause.clone());
            outcome.insert("key".into(), py_subscript(&candidate, "key")?.clone());
            Ok((new_state, Value::Object(outcome)))
        }
        Err(Error::Workflow(e)) if e.is_a("EvidenceRefusedError") => {
            outcome.insert("cause".into(), cause.clone());
            outcome.insert("key".into(), py_subscript(&candidate, "key")?.clone());
            outcome.insert(
                "refused".into(),
                match e.attr("code") {
                    Some(Attr::Str(code)) => Value::String(code.clone()),
                    _ => Value::Null,
                },
            );
            Ok((state.clone(), Value::Object(outcome)))
        }
        Err(e) => Err(e),
    }
}
