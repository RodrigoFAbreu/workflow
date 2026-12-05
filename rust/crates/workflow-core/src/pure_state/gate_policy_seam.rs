//! The seam to the Controller lane's `workflow_gate_policy` for the acceptance, reopen and
//! gate-policy-adoption helpers of slice 3c-4b (D-015).
//!
//! `workflow_gate_policy` is not part of this slice. The four adoption functions, `reopen_work_item`
//! and `reopen_for_stored_fact` call into it through [`GatePolicySeam`], one method per
//! `workflow_gate_policy` function the Python reaches, with the Python argument names, order and
//! types: `&Value` wherever Python takes JSON or any value, `&Path` for `repo_root`, `&str` only
//! where the Python argument is a `str` that this slice computed itself. Every method returns the
//! `workflow_gate_policy` exception as a [`WorkflowError`] of the Python class
//! (`InvalidGatePolicyError`, `GatePolicyConfirmationRejectedError`,
//! `GatePolicyFieldsChangedError`, `EvidenceRefusedError`, ...; all four are in the exception
//! table), so the callers' `except` clauses and re-raises keep the Python order.
//!
//! [`NotPorted`] is the production stand-in: every call is `NotImplementedError` naming the
//! function. The shim and the unit tests take canned answers from a `seam` argument.

use std::path::Path;

use serde_json::Value;

use crate::errors::WorkflowError;

// TODO(gate_policy.rs, D-015): replace with the Controller lane's gate_policy table.
/// `workflow_gate_policy.SOURCE_WORKFLOW_GH` (line 1357); `reopen_work_item` compares the fact's
/// `provenance.source` with it.
pub const SOURCE_WORKFLOW_GH: &str = "workflow_gh";

// TODO(gate_policy.rs, D-015): replace with the Controller lane's gate_policy table.
/// `workflow_gate_policy.REOPENABLE_PHASES` (line 1361), a `frozenset`; `sorted()` of it is
/// this order.
pub const REOPENABLE_PHASES: &[&str] = &["AWAITING_FUNCTIONAL_REVIEW", "MILESTONE_COMPLETE"];

// TODO(gate_policy.rs, D-015): replace with the Controller lane's gate_policy table.
/// `workflow_gate_policy.GATE_EVIDENCE_KEY` (line 1354): the work item's evidence key.
pub const GATE_EVIDENCE_KEY: &str = "gate_evidence";

// TODO(gate_policy.rs, D-015): implement this trait in gate_policy.rs and drop NotPorted.
/// The `workflow_gate_policy` functions the 3c-4b helpers call. Line numbers are those of
/// `scripts/workflow_gate_policy.py` (Workflow 2.29.18).
pub trait GatePolicySeam {
    // ---- the gate-policy adoption group (`workflow_state.py` lines 20814-20895)

    /// `gate_policy.validate_policy(policy)` (line 198): `InvalidGatePolicyError` unless the raw
    /// policy is valid. `record_gate_policy_adoption` catches that class and re-raises
    /// `InvalidGatePolicyAdoptionError(f"the policy is invalid: {exc}")`; any other exception
    /// propagates.
    fn validate_policy(&self, policy: &Value) -> Result<(), WorkflowError>;

    /// `gate_policy.resolve_policy(policy)` (line 205): the resolved flat form of a valid raw
    /// policy.
    fn resolve_policy(&self, policy: &Value) -> Result<Value, WorkflowError>;

    /// `gate_policy.policy_digest(policy)` (line 267): the sha256 hex of the canonical bytes.
    fn policy_digest(&self, policy: &Value) -> Result<String, WorkflowError>;

    /// `gate_policy.validate_gate_policy_confirmation(text, digest)` (line 318):
    /// `GatePolicyConfirmationRejectedError` unless `text` holds `gate_policy` and the first 12
    /// hex characters of `digest`. Both are `Value`, as in GP-1's native signature.
    fn validate_gate_policy_confirmation(
        &self,
        text: &Value,
        digest: &Value,
    ) -> Result<(), WorkflowError>;

    /// `gate_policy.adoption_record_errors(record)` (line 341): the shape problems of a
    /// `gate_policy_adoption` record, empty when valid.
    fn adoption_record_errors(&self, record: &Value) -> Result<Vec<String>, WorkflowError>;

    /// `gate_policy.adoption_lowering(adoption_before, floor_before, policy)` (line 832): the
    /// fields adopting `policy` lowers. `gate_policy_adoption_lowering` is the full delegation.
    fn adoption_lowering(
        &self,
        adoption_before: &Value,
        floor_before: &Value,
        policy: &Value,
    ) -> Result<Vec<String>, WorkflowError>;

    /// `gate_policy.assert_gate_policy_fields_unchanged_or_tightened(repo_root, commit)`
    /// (line 806; reaches git history): `GatePolicyFieldsChangedError` on a violation.
    /// `assert_gate_policy_fields_unchanged_or_tightened` is the full delegation.
    fn assert_gate_policy_fields_unchanged_or_tightened(
        &self,
        repo_root: &Path,
        commit: &Value,
    ) -> Result<(), WorkflowError>;

    // ---- the reopen group (`workflow_state.py` lines 21855-21975)

    /// `gate_policy.effective_policy(repo_root, state)` (line 989; `ignore_file` is never
    /// passed here): the dict whose `policy` key the reopen reads.
    fn effective_policy(&self, repo_root: &Path, state: &Value) -> Result<Value, WorkflowError>;

    /// `gate_policy.reopen_candidate(repo_root, state, work_item_id, policy)` (line 1729): the
    /// first actionable unapplied `{cause, key}`, or JSON `null`.
    fn reopen_candidate(
        &self,
        repo_root: &Path,
        state: &Value,
        work_item_id: &Value,
        policy: &Value,
    ) -> Result<Value, WorkflowError>;

    /// `gate_policy.gate_evidence_of(work_item)` (line 1399): a deep copy of the item's
    /// `gate_evidence`, every key present.
    fn gate_evidence_of(&self, work_item: &Value) -> Result<Value, WorkflowError>;

    /// `gate_policy.is_retired_legacy_item(work_item)` (line 1364).
    fn is_retired_legacy_item(&self, work_item: &Value) -> bool;

    /// `gate_policy.pr_key_actionable(policy, fact, cause)` (line 1697).
    fn pr_key_actionable(
        &self,
        policy: &Value,
        fact: &Value,
        cause: &Value,
    ) -> Result<bool, WorkflowError>;

    /// `gate_policy.position_of(repo_root, work_item_id, work_item, head,
    /// identity_at_head=...)` (line 1506; reaches git): `equal`, `ahead`, `behind` or `null`.
    fn position_of(
        &self,
        repo_root: &Path,
        work_item_id: &Value,
        work_item: &Value,
        head: &Value,
        identity_at_head: &Value,
    ) -> Result<Value, WorkflowError>;

    /// `gate_policy.evidential_causes(position, fact)` (line 1679): the causes, in order.
    fn evidential_causes(
        &self,
        position: &Value,
        fact: &Value,
    ) -> Result<Vec<String>, WorkflowError>;

    /// `gate_policy.cause_key(cause, fact)` (line 1664): the semantic key of a cause, a str or
    /// `null`.
    fn cause_key(&self, cause: &Value, fact: &Value) -> Result<Option<String>, WorkflowError>;

    // ---- the acceptance group

    /// `gate_policy.ACCEPTANCE_TRUST` (line 1841), a dict constant that
    /// `build_acceptance_satisfaction` copies with `dict(...)`. A method, not a constant,
    /// because the table is the Controller lane's.
    fn acceptance_trust(&self) -> Result<Value, WorkflowError>;
}

// TODO(gate_policy.rs, D-015): remove once gate_policy.rs implements GatePolicySeam.
/// The stand-in until `workflow_gate_policy` is ported: every call is `NotImplementedError`
/// naming the function.
#[derive(Debug, Default, Clone, Copy)]
pub struct NotPorted;

fn not_ported(name: &str) -> WorkflowError {
    WorkflowError::builtin(
        "NotImplementedError",
        format!("workflow_gate_policy.{name} is not ported (D-015: the Controller lane's module)"),
    )
}

impl GatePolicySeam for NotPorted {
    fn validate_policy(&self, _policy: &Value) -> Result<(), WorkflowError> {
        Err(not_ported("validate_policy"))
    }
    fn resolve_policy(&self, _policy: &Value) -> Result<Value, WorkflowError> {
        Err(not_ported("resolve_policy"))
    }
    fn policy_digest(&self, _policy: &Value) -> Result<String, WorkflowError> {
        Err(not_ported("policy_digest"))
    }
    fn validate_gate_policy_confirmation(
        &self,
        _text: &Value,
        _digest: &Value,
    ) -> Result<(), WorkflowError> {
        Err(not_ported("validate_gate_policy_confirmation"))
    }
    fn adoption_record_errors(&self, _record: &Value) -> Result<Vec<String>, WorkflowError> {
        Err(not_ported("adoption_record_errors"))
    }
    fn adoption_lowering(
        &self,
        _adoption_before: &Value,
        _floor_before: &Value,
        _policy: &Value,
    ) -> Result<Vec<String>, WorkflowError> {
        Err(not_ported("adoption_lowering"))
    }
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
    fn gate_evidence_of(&self, _work_item: &Value) -> Result<Value, WorkflowError> {
        Err(not_ported("gate_evidence_of"))
    }
    fn is_retired_legacy_item(&self, _work_item: &Value) -> bool {
        panic!("workflow_gate_policy.is_retired_legacy_item is not ported (D-015: the Controller lane's module)")
    }
    fn pr_key_actionable(
        &self,
        _policy: &Value,
        _fact: &Value,
        _cause: &Value,
    ) -> Result<bool, WorkflowError> {
        Err(not_ported("pr_key_actionable"))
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
    fn evidential_causes(
        &self,
        _position: &Value,
        _fact: &Value,
    ) -> Result<Vec<String>, WorkflowError> {
        Err(not_ported("evidential_causes"))
    }
    fn cause_key(&self, _cause: &Value, _fact: &Value) -> Result<Option<String>, WorkflowError> {
        Err(not_ported("cause_key"))
    }
    fn acceptance_trust(&self) -> Result<Value, WorkflowError> {
        Err(not_ported("ACCEPTANCE_TRUST"))
    }
}
