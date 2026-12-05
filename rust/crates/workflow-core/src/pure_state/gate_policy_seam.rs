//! The seam to the two `workflow_gate_policy` functions the acceptance, reopen and
//! gate-policy-adoption helpers of slice 3c-4b call through a trait (D-015): `reopen_candidate`
//! and `position_of`.
//!
//! Slice GP-3 made both native: [`crate::gate_policy_evidence_git::NativeGatePolicy`] implements
//! [`GatePolicySeam`] over the caller's git and caches, and the `NotPorted` stand-in is gone. The
//! trait stays so that the parity shim's `CannedSeam` can still answer the two calls of the
//! 3c-4b cases that test the reopen logic in isolation. Every method takes the Python argument
//! names and order, `&Value` wherever Python takes JSON and `&Path` for `repo_root`, and returns
//! the Python exception as a [`crate::wferr::Error`] (the native `position_of` reaches git).

use std::path::Path;

use serde_json::Value;

use crate::wferr::Error;

/// The `workflow_gate_policy` functions the 3c-4b helpers call. Line numbers are those of
/// `scripts/workflow_gate_policy.py` (Workflow 2.29.18).
pub trait GatePolicySeam {
    /// `gate_policy.reopen_candidate(repo_root, state, work_item_id, policy)` (line 1729):
    /// the first actionable unapplied `{cause, key}`, or JSON `null`.
    fn reopen_candidate(
        &self,
        repo_root: &Path,
        state: &Value,
        work_item_id: &Value,
        policy: &Value,
    ) -> Result<Value, Error>;

    /// `gate_policy.position_of(repo_root, work_item_id, work_item, head,
    /// identity_at_head=...)` (line 1506; reaches git): `equal`, `ahead`, `behind` or `null`.
    fn position_of(
        &self,
        repo_root: &Path,
        work_item_id: &Value,
        work_item: &Value,
        head: &Value,
        identity_at_head: &Value,
    ) -> Result<Value, Error>;
}
