//! The seam to the part of the Controller lane's `workflow_gate_policy` that is not native yet
//! (D-015), for the acceptance, reopen and gate-policy-adoption helpers of slice 3c-4b.
//!
//! GP-1 (`gate_policy`, `gate_policy_evidence`, `gate_policy_constants`) made the pure functions
//! native, and the helpers call them directly. Four functions are not ported: the git-history pair
//! `assert_gate_policy_fields_unchanged_or_tightened` and `effective_policy` (GP-2) and
//! `reopen_candidate` and `position_of` (GP-3). [`GatePolicySeam`] has one method for each, with the
//! Python argument names and order, `&Value` wherever Python takes JSON, `&Path` for `repo_root`.
//! Every method returns the `workflow_gate_policy` exception as a [`WorkflowError`] of the Python
//! class. [`NotPorted`] is the production stand-in (`NotImplementedError` naming the function); the
//! shim takes canned answers from a `seam` argument.

use std::path::Path;

use serde_json::Value;

use crate::errors::WorkflowError;

// TODO(gate_policy.rs, D-015): implement this trait in gate_policy.rs (GP-2, GP-3) and drop NotPorted.
/// The `workflow_gate_policy` functions the 3c-4b helpers call that are not native yet. Line
/// numbers are those of `scripts/workflow_gate_policy.py` (Workflow 2.29.18).
pub trait GatePolicySeam {
    /// `gate_policy.assert_gate_policy_fields_unchanged_or_tightened(repo_root, commit)`
    /// (line 806; reaches git history, GP-2): `GatePolicyFieldsChangedError` on a violation.
    /// `assert_gate_policy_fields_unchanged_or_tightened` is the full delegation.
    fn assert_gate_policy_fields_unchanged_or_tightened(
        &self,
        repo_root: &Path,
        commit: &Value,
    ) -> Result<(), WorkflowError>;

    /// `gate_policy.effective_policy(repo_root, state)` (line 989, GP-2; `ignore_file` is never
    /// passed here): the dict whose `policy` key the reopen reads.
    fn effective_policy(&self, repo_root: &Path, state: &Value) -> Result<Value, WorkflowError>;

    /// `gate_policy.reopen_candidate(repo_root, state, work_item_id, policy)` (line 1729, GP-3):
    /// the first actionable unapplied `{cause, key}`, or JSON `null`.
    fn reopen_candidate(
        &self,
        repo_root: &Path,
        state: &Value,
        work_item_id: &Value,
        policy: &Value,
    ) -> Result<Value, WorkflowError>;

    /// `gate_policy.position_of(repo_root, work_item_id, work_item, head,
    /// identity_at_head=...)` (line 1506, GP-3; reaches git): `equal`, `ahead`, `behind` or `null`.
    fn position_of(
        &self,
        repo_root: &Path,
        work_item_id: &Value,
        work_item: &Value,
        head: &Value,
        identity_at_head: &Value,
    ) -> Result<Value, WorkflowError>;
}

// TODO(gate_policy.rs, D-015): remove once gate_policy.rs implements GatePolicySeam.
/// The stand-in until GP-2 and GP-3 land: every call is `NotImplementedError` naming the function.
#[derive(Debug, Default, Clone, Copy)]
pub struct NotPorted;

fn not_ported(name: &str) -> WorkflowError {
    WorkflowError::builtin(
        "NotImplementedError",
        format!("workflow_gate_policy.{name} is not ported (D-015: the Controller lane's module)"),
    )
}

impl GatePolicySeam for NotPorted {
    fn assert_gate_policy_fields_unchanged_or_tightened(
        &self,
        _repo_root: &Path,
        _commit: &Value,
    ) -> Result<(), WorkflowError> {
        Err(not_ported(
            "assert_gate_policy_fields_unchanged_or_tightened",
        ))
    }
    fn effective_policy(&self, _repo_root: &Path, _state: &Value) -> Result<Value, WorkflowError> {
        Err(not_ported("effective_policy"))
    }
    fn reopen_candidate(
        &self,
        _repo_root: &Path,
        _state: &Value,
        _work_item_id: &Value,
        _policy: &Value,
    ) -> Result<Value, WorkflowError> {
        Err(not_ported("reopen_candidate"))
    }
    fn position_of(
        &self,
        _repo_root: &Path,
        _work_item_id: &Value,
        _work_item: &Value,
        _head: &Value,
        _identity_at_head: &Value,
    ) -> Result<Value, WorkflowError> {
        Err(not_ported("position_of"))
    }
}
