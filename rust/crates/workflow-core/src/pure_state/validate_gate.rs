//! The seam to `workflow_gate_policy` (D-015) that `validate_state`'s closure reaches.
//!
//! `_validate_work_item` calls `gate_policy.gate_evidence_errors`, and
//! `_validate_gate_policy_state_fields` calls `gate_policy.adoption_record_errors` and
//! `gate_policy.floor_record_errors`. The callers take a [`GatePolicyChecks`];
//! [`crate::gate_policy::GatePolicy`] (slice GP-1) is the native implementation. The constants
//! of that module are the generated [`crate::gate_policy_constants`].

use serde_json::Value;

use crate::errors::WorkflowError;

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
