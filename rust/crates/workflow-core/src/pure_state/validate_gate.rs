//! The seam to `workflow_gate_policy` (the Controller lane's module, D-015) that
//! `validate_state`'s closure reaches, and the three constants of that module the ledger
//! validators compare against.
//!
//! `_validate_work_item` calls `gate_policy.gate_evidence_errors`, and
//! `_validate_gate_policy_state_fields` calls `gate_policy.adoption_record_errors` and
//! `gate_policy.floor_record_errors`. None of the three is ported here (the gate-policy module
//! has an owner and is not part of slice 3b): the callers take a [`GatePolicyChecks`] and the
//! Controller lane plugs the real one in when it ports them. [`NotPorted`] is what the shim
//! uses meanwhile: it answers `NotImplementedError`, and no parity case reaches it.

use serde_json::Value;

use crate::errors::WorkflowError;

// TODO(gate_policy.rs, D-015): replace with the Controller lane's gate_policy table.
/// `workflow_gate_policy.SOURCE_WORKFLOW_GH` (line 1357). The Controller lane's table of
/// that module replaces this copy when it lands.
pub const SOURCE_WORKFLOW_GH: &str = "workflow_gh";

// TODO(gate_policy.rs, D-015): replace with the Controller lane's gate_policy table.
/// `workflow_gate_policy.CAUSES` (line 1359), a tuple.
pub const CAUSES: &[&str] = &["content_changed", "changes_requested", "checks_failed"];

// TODO(gate_policy.rs, D-015): replace with the Controller lane's gate_policy table.
/// `workflow_gate_policy.REOPENABLE_PHASES` (line 1361), a `frozenset`.
pub const REOPENABLE_PHASES: &[&str] = &["AWAITING_FUNCTIONAL_REVIEW", "MILESTONE_COMPLETE"];

// TODO(gate_policy.rs, D-015): implement this trait in gate_policy.rs and drop NotPorted.
/// The three `workflow_gate_policy` validators `validate_state` calls. Each returns the list
/// of problems (empty when valid) or the exception the Python function raises.
pub trait GatePolicyChecks {
    /// `gate_policy.gate_evidence_errors(evidence)`.
    fn gate_evidence_errors(&self, evidence: &Value) -> Result<Vec<String>, WorkflowError>;
    /// `gate_policy.adoption_record_errors(record)`.
    fn adoption_record_errors(&self, record: &Value) -> Result<Vec<String>, WorkflowError>;
    /// `gate_policy.floor_record_errors(record)`.
    fn floor_record_errors(&self, record: &Value) -> Result<Vec<String>, WorkflowError>;
}

// TODO(gate_policy.rs, D-015): remove once gate_policy.rs implements GatePolicyChecks.
/// The stand-in until `workflow_gate_policy` is ported: every call is
/// `NotImplementedError` naming the function.
#[derive(Debug, Default, Clone, Copy)]
pub struct NotPorted;

fn not_ported(name: &str) -> WorkflowError {
    WorkflowError::builtin(
        "NotImplementedError",
        format!("workflow_gate_policy.{name} is not ported (D-015: the Controller lane's module)"),
    )
}

impl GatePolicyChecks for NotPorted {
    fn gate_evidence_errors(&self, _evidence: &Value) -> Result<Vec<String>, WorkflowError> {
        Err(not_ported("gate_evidence_errors"))
    }
    fn adoption_record_errors(&self, _record: &Value) -> Result<Vec<String>, WorkflowError> {
        Err(not_ported("adoption_record_errors"))
    }
    fn floor_record_errors(&self, _record: &Value) -> Result<Vec<String>, WorkflowError> {
        Err(not_ported("floor_record_errors"))
    }
}
