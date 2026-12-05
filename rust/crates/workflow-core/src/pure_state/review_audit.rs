//! The audit a review-stage ledger entry carries while its gate is automatic (slice 3c-3):
//! `review_stage_gate_context` and `review_stage_audit`.
//!
//! The gate policy (`workflow_gate_policy`) belongs to the Controller lane (D-015): the effective
//! policy and the gate's mode are taken through [`ReviewGatePolicy`], as slice 3b took the
//! gate-evidence checks. [`NotPorted`] is the stand-in.

use std::path::Path;

use serde_json::{Map, Value};

use super::validate_leaf::get;
use crate::errors::WorkflowError;
use crate::feedback::parse_feedback_reviewer_model;
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::{py_contains_str, py_subscript};
use crate::pyfmt::py_repr_str;

// TODO(gate_policy.rs, D-015): replace with the Controller lane's gate_policy table.
/// `workflow_gate_policy.STAGE_GATE` (line 1195).
pub const STAGE_GATE: &[(&str, &str)] = &[
    ("plan", "plan_approval"),
    ("implementation", "technical_approval"),
];

// TODO(gate_policy.rs, D-015): implement this trait in gate_policy.rs and drop NotPorted.
/// The two `workflow_gate_policy` functions `review_stage_gate_context` calls.
pub trait ReviewGatePolicy {
    /// `gate_policy.effective_policy(repo_root, state)`.
    fn effective_policy(&self, repo_root: &Path, state: &Value) -> Result<Value, WorkflowError>;
    /// `gate_policy.gate_mode(effective, gate_id, governing_version)`: `human` or `automatic`.
    fn gate_mode(
        &self,
        effective: &Value,
        gate_id: &str,
        governing_version: &Value,
    ) -> Result<String, WorkflowError>;
}

// TODO(gate_policy.rs, D-015): remove once gate_policy.rs implements ReviewGatePolicy.
/// The stand-in until `workflow_gate_policy` is ported: every call is `NotImplementedError`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NotPorted;

impl ReviewGatePolicy for NotPorted {
    fn effective_policy(&self, _repo_root: &Path, _state: &Value) -> Result<Value, WorkflowError> {
        Err(WorkflowError::builtin(
            "NotImplementedError",
            "workflow_gate_policy.effective_policy is not ported (D-015: the Controller lane's \
             module)",
        ))
    }

    fn gate_mode(
        &self,
        _effective: &Value,
        _gate_id: &str,
        _governing_version: &Value,
    ) -> Result<String, WorkflowError> {
        Err(WorkflowError::builtin(
            "NotImplementedError",
            "workflow_gate_policy.gate_mode is not ported (D-015: the Controller lane's module)",
        ))
    }
}

/// What the stage's gate asks of a ledger write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateContext {
    pub gate: String,
    pub automatic: bool,
    pub requires_distinct: bool,
}

impl GateContext {
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("gate".to_owned(), Value::String(self.gate.clone()));
        out.insert("automatic".to_owned(), Value::Bool(self.automatic));
        out.insert(
            "requires_distinct".to_owned(),
            Value::Bool(self.requires_distinct),
        );
        Value::Object(out)
    }
}

/// `review_stage_gate_context(repo_root, state, work_item_id, stage)` (line 21367): `{gate,
/// automatic, requires_distinct}`. `automatic` is the gate's mode for this item under the
/// effective policy; `requires_distinct` additionally needs the effective `require` to list
/// `distinct_reviewer_models`.
pub fn review_stage_gate_context(
    policy: &dyn ReviewGatePolicy,
    repo_root: &Path,
    state: &Value,
    work_item_id: &str,
    stage: &str,
) -> Result<GateContext, WorkflowError> {
    let gate_id = STAGE_GATE
        .iter()
        .find(|(s, _)| *s == stage)
        .map(|(_, g)| *g)
        .ok_or_else(|| WorkflowError::builtin("KeyError", py_repr_str(stage)))?;
    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;
    let effective = policy.effective_policy(repo_root, state)?;
    let mode = policy.gate_mode(
        &effective,
        gate_id,
        get(work_item, "governing_workflow_version")?,
    )?;
    let automatic = mode == "automatic";
    let requires_distinct = automatic
        && py_contains_str(
            py_subscript(
                py_subscript(py_subscript(&effective, "policy")?, gate_id)?,
                "require",
            )?,
            "distinct_reviewer_models",
        )?;
    Ok(GateContext {
        gate: gate_id.to_owned(),
        automatic,
        requires_distinct,
    })
}

/// `review_stage_audit(repo_root, state, work_item_id, stage, verdict_text, *, run_ref=None)`
/// (line 21384): the `audit` argument of the four ledger writers: `None` while the stage's gate is
/// human; otherwise `verdict_sha256` (of the verdict's own bytes), `run_ref` as given and, only
/// when the gate also requires distinct models, the `reviewer_model` the verdict's header
/// declares.
pub fn review_stage_audit(
    policy: &dyn ReviewGatePolicy,
    repo_root: &Path,
    state: &Value,
    work_item_id: &str,
    stage: &str,
    verdict_text: &str,
    run_ref: Option<&str>,
) -> Result<Option<Value>, WorkflowError> {
    let context = review_stage_gate_context(policy, repo_root, state, work_item_id, stage)?;
    if !context.automatic {
        return Ok(None);
    }
    let mut audit = Map::new();
    audit.insert(
        "verdict_sha256".to_owned(),
        Value::String(sha256_hex(verdict_text.as_bytes())),
    );
    audit.insert(
        "run_ref".to_owned(),
        run_ref.map_or(Value::Null, |r| Value::String(r.to_owned())),
    );
    if context.requires_distinct {
        if let Some(model) = parse_feedback_reviewer_model(verdict_text) {
            audit.insert("reviewer_model".to_owned(), Value::String(model));
        }
    }
    Ok(Some(Value::Object(audit)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stand_in_answers_not_implemented() {
        let e = NotPorted
            .effective_policy(Path::new("."), &Value::Null)
            .unwrap_err();
        assert_eq!(e.class(), "NotImplementedError");
        let e = NotPorted
            .gate_mode(&Value::Null, "plan_approval", &Value::Null)
            .unwrap_err();
        assert_eq!(e.class(), "NotImplementedError");
    }
}
