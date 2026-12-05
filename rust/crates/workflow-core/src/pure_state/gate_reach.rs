//! The gate-reachability predicates of slice 3c-4b: `milestone_complete_gate_reachable`,
//! `approval_gate_reachable`, `technical_approval_gate_reachable`, `_gate_status`,
//! `is_technical_review_block_pinned` and `_acceptance_reachability_blocker`.
//!
//! The arguments are decoded JSON a hand edit may have broken: a wrong type behaves as CPython
//! does (`crate::pyfmt::ops`), at the same point (D-011).

use std::path::Path;

use serde_json::{Map, Value};

use super::completion::resolve_own_registry_completion_status;
use super::validate_leaf::{get, in_tuple, normalize_implementation_review_stages};
use crate::errors::WorkflowError;
use crate::git::GitRunner;
use crate::pyfmt::ops::py_iter;
use crate::pyfmt::{py_eq, py_str_value, py_truthy};
use crate::wferr::Error;

/// `milestone_complete_gate_reachable(*, phase, is_terminal)` (line 11402):
/// `is_terminal and phase in (...)`, so a falsy `is_terminal` is returned as it is.
pub fn milestone_complete_gate_reachable(phase: &Value, is_terminal: &Value) -> Value {
    if !py_truthy(is_terminal) {
        return is_terminal.clone();
    }
    Value::Bool(in_tuple(
        phase,
        &["AWAITING_FUNCTIONAL_REVIEW", "AWAITING_USER_ACCEPTANCE"],
    ))
}

/// `approval_gate_reachable(latest_round_status)` (line 14027).
pub fn approval_gate_reachable(latest_round_status: &Value) -> bool {
    in_tuple(latest_round_status, &["REVISE", "APPROVE"])
}

/// The keyword arguments of `technical_approval_gate_reachable`.
pub struct TechnicalGateInputs<'a> {
    pub latest_round_status: &'a Value,
    pub protected_path_dirty: &'a Value,
    pub head_matches_reviewed_implementation_head: &'a Value,
    pub pinned_block: &'a Value,
    pub governing_workflow_version: &'a Value,
    pub implementation_review_stages: &'a Value,
    pub current_review_content_id: &'a Value,
}

/// `technical_approval_gate_reachable(...)` (line 14036).
pub fn technical_approval_gate_reachable(i: &TechnicalGateInputs) -> Result<bool, WorkflowError> {
    if py_truthy(i.pinned_block) || !approval_gate_reachable(i.latest_round_status) {
        return Ok(false);
    }
    if py_truthy(i.protected_path_dirty) || !py_truthy(i.head_matches_reviewed_implementation_head)
    {
        return Ok(false);
    }
    if i.governing_workflow_version.as_str() != Some("2.2") {
        return Ok(true);
    }
    if i.implementation_review_stages.is_null() {
        return Ok(false);
    }
    let stages = normalize_implementation_review_stages(i.implementation_review_stages)?;
    if !py_eq(
        get(&stages, "review_content_id")?,
        i.current_review_content_id,
    ) {
        return Ok(false);
    }
    let local = get(&stages, "LOCAL_MODEL_IMPLEMENTATION_REVIEW")?;
    let manual = get(&stages, "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW")?;
    let approved = |entry: &Value| -> Result<bool, WorkflowError> {
        Ok(!entry.is_null() && get(entry, "verdict")?.as_str() == Some("APPROVE"))
    };
    Ok(approved(local)? && approved(manual)?)
}

/// `_gate_status(reachable, cause, inputs)` (line 14181).
pub fn gate_status(reachable: &Value, cause: &Value, inputs: &Value) -> Value {
    let mut out = Map::new();
    out.insert("reachable".into(), reachable.clone());
    out.insert(
        "cause".into(),
        if py_truthy(reachable) {
            Value::Null
        } else {
            cause.clone()
        },
    );
    out.insert("inputs".into(), inputs.clone());
    Value::Object(out)
}

/// `is_technical_review_block_pinned(work_item, bundle_id)` (line 14658): `any(...)` stops at the
/// first matching pin, so a malformed pin after it is never read.
pub fn is_technical_review_block_pinned(
    work_item: &Value,
    bundle_id: &Value,
) -> Result<bool, WorkflowError> {
    let pins = get(work_item, "technical_review_block_pins")?;
    if !py_truthy(pins) {
        return Ok(false);
    }
    for pin in py_iter(pins)? {
        if py_eq(get(&pin, "bundle_id")?, bundle_id) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn blocker(code: &str, detail: String) -> Value {
    let mut out = Map::new();
    out.insert("code".into(), Value::String(code.into()));
    out.insert("detail".into(), Value::String(detail));
    Value::Object(out)
}

/// `_acceptance_reachability_blocker(repo_root, work_item_id, work_item)` (line 20321):
/// `{code, detail}` or `None`. Every exception of the registry resolution is an answer, never
/// raised: the two registry classes by their text, any other with its class name.
pub fn acceptance_reachability_blocker(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
) -> Result<Option<Value>, WorkflowError> {
    let phase = get(work_item, "phase")?;
    if phase.as_str() == Some("MILESTONE_COMPLETE") {
        return Ok(Some(blocker(
            "work_item_terminal",
            format!(
                "{} is already MILESTONE_COMPLETE",
                py_str_value(work_item_id)
            ),
        )));
    }
    let (is_terminal, outstanding) =
        match resolve_own_registry_completion_status(git, repo_root, work_item) {
            Ok(v) => v,
            Err(e) => {
                let registry_class = matches!(&e, Error::Workflow(w)
                    if w.is_a("RegistryCoverageError")
                        || w.is_a("StalePlanApprovalRegistryReadError"));
                return Ok(Some(if registry_class {
                    blocker("registry_unresolvable", e.message())
                } else {
                    blocker(
                        "registry_unresolvable",
                        format!(
                            "the item's own registry cannot be resolved: {}: {}",
                            e.class_name(),
                            e.message()
                        ),
                    )
                }));
            }
        };
    if !py_truthy(&milestone_complete_gate_reachable(
        phase,
        &Value::Bool(is_terminal),
    )) {
        let accepts = in_tuple(
            phase,
            &["AWAITING_FUNCTIONAL_REVIEW", "AWAITING_USER_ACCEPTANCE"],
        );
        let outstanding = py_str_value(&outstanding);
        let detail = if !is_terminal && accepts {
            format!(
                "the phase is {}, which the acceptance stage accepts, but not every checkpoint \
                 is complete (outstanding: {outstanding})",
                py_str_value(phase)
            )
        } else {
            let mut d = format!(
                "the phase is {}; the acceptance stage needs AWAITING_FUNCTIONAL_REVIEW",
                py_str_value(phase)
            );
            if !is_terminal {
                d.push_str(&format!(
                    " and every checkpoint complete (outstanding: {outstanding})"
                ));
            }
            d
        };
        return Ok(Some(blocker("phase_not_reachable", detail)));
    }
    Ok(None)
}
