//! The two policy-record functions of slice 5p that read the repository (`workflow_state.py`,
//! Workflow 2.29.20; each names its Python line): `build_policy_approval_record`, the record
//! `/satisfy-gate` writes, and `assert_policy_still_satisfied`, its re-evaluation inside the
//! command's transaction.
//!
//! Both run GP-3's `evaluate_gate` with the caller's [`Gp`] context and [`ReviewGateStatusSeam`]
//! (the native one is `crate::git_transitions_5f_policy::NativeReviewGateStatus`); the record
//! builder also recomputes the review content id with the fingerprint functions, through the
//! git runner of the context. Neither runs a git command of its own. The work item id, the stage
//! and the time come from the command and are `str`; the state and the record are decoded JSON
//! (D-011). The pure parts are `crate::pure_state::policy_records`.

use std::path::Path;

use serde_json::Value;

use crate::constants::{POLICY_CONFIRMATION_PREFIX, POLICY_SATISFIED};
use crate::fingerprint::{artifacts_path_for_work_item, validate_work_item_type};
use crate::fingerprint_git::{
    compute_review_content_id_implementation_stage_at_commit,
    load_implementation_stage_classification,
};
use crate::fingerprint_worktree::compute_review_content_id_plan_stage_for_work_item;
use crate::gate_policy_evidence_git::{evaluate_gate, ReviewGateStatusSeam};
use crate::gate_policy_history::Gp;
use crate::git_transitions_5f_policy::slice12;
use crate::pure_state::approval_basis::resolve_policy_approval_basis;
use crate::pure_state::legacy_items::{build_approval_record, ApprovalArgs};
use crate::pure_state::policy_records::build_policy_evidence;
use crate::pyfmt::ops::{py_get, py_iter, py_subscript};
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_str_value, py_truthy};
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn wf(class: &str, message: String) -> Error {
    Error::workflow(class, message)
}

/// `gate_policy.STAGE_GATE.get(stage)`.
fn stage_gate(stage: &str) -> Option<&'static str> {
    match stage {
        "plan" => Some("plan_approval"),
        "implementation" => Some("technical_approval"),
        _ => None,
    }
}

/// `build_policy_approval_record(repo_root, state, work_item_id, stage, *, now)` (line 21530): in
/// order, the work item is subscripted, a stage that names no gate is
/// `InvalidApprovalRecordError`, the gate is evaluated, `resolve_policy_approval_basis` refuses a
/// gate that is human, unmet or unreachable, the review content id is recomputed (the plan stage
/// from the working tree's plan-stage metadata; the implementation stage from the declared
/// classification, `base_commit..HEAD`, the item's `work_item_type`), one that differs (`!=`) from
/// the evaluation's `evidence.review_content_id` is `GateNotSatisfiableError`, and the validated
/// `POLICY_SATISFIED` record is built. Writes nothing.
pub fn build_policy_approval_record(
    cx: Gp<'_>,
    status: &dyn ReviewGateStatusSeam,
    repo_root: &Path,
    state: &Value,
    work_item_id: &str,
    stage: &str,
    now: &str,
) -> R<Value> {
    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;
    let Some(gate_id) = stage_gate(stage) else {
        return Err(wf(
            "InvalidApprovalRecordError",
            format!("unknown approval stage: {}", py_repr_str(stage)),
        ));
    };
    let evaluation = evaluate_gate(
        cx,
        status,
        repo_root,
        state,
        &Value::from(work_item_id),
        &Value::from(gate_id),
    )?;
    resolve_policy_approval_basis(state, work_item_id, &Value::from(stage), &evaluation)?;
    let (content_id, projection, reviewed_content_commit) = if stage == "plan" {
        let (id, projection) = compute_review_content_id_plan_stage_for_work_item(
            cx.git,
            repo_root,
            work_item_id,
            None,
        )?;
        (id, projection, Value::Null)
    } else {
        let artifacts_path = artifacts_path_for_work_item(work_item_id)?;
        let class =
            load_implementation_stage_classification(cx.git, repo_root, &artifacts_path, None)?;
        let base = py_subscript(work_item, "base_commit")?;
        let work_item_type = py_subscript(work_item, "work_item_type")?;
        // the computation validates the id (already valid: it named the artifacts path) and then
        // the type, before it resolves a commit
        validate_work_item_type(work_item_type)?;
        let (id, projection) = compute_review_content_id_implementation_stage_at_commit(
            cx.git,
            repo_root,
            base,
            &Value::from("HEAD"),
            work_item_type.as_str().expect("a validated type is a str"),
            work_item_id,
            &class,
        )?;
        let head = py_get(work_item, "reviewed_implementation_head")?
            .cloned()
            .unwrap_or(Value::Null);
        (id, projection, head)
    };
    let seen = py_subscript(py_subscript(&evaluation, "evidence")?, "review_content_id")?;
    let content = Value::from(content_id.as_str());
    if !py_eq(&content, seen) {
        return Err(wf(
            "GateNotSatisfiableError",
            format!(
                "{work_item_id}/{stage}: the recomputed review_content_id {} is not the one the \
                 reviewers saw ({}). Nothing was written",
                py_repr_str(&content_id),
                py_repr_value(seen)
            ),
        ));
    }
    let evidence = build_policy_evidence(state, &evaluation, now)?;
    let confirmation = format!(
        "{POLICY_CONFIRMATION_PREFIX}{}",
        py_str_value(py_subscript(&evidence, "policy_digest")?)
    );
    let none = Value::Null;
    Ok(build_approval_record(&ApprovalArgs {
        basis: &Value::from(POLICY_SATISFIED),
        stage: &Value::from(stage),
        user_confirmation: &Value::from(confirmation),
        now: &Value::from(now),
        reviewed_bundle_id: py_subscript(&evaluation, "bundle_id")?,
        approved_review_content_id: &content,
        review_content_manifest: py_subscript(&projection, "review_content_manifest")?,
        reviewed_content_commit: &reviewed_content_commit,
        legacy_evidence: &none,
        waived_guarantees: &[],
        policy_evidence: &evidence,
    })?)
}

/// `assert_policy_still_satisfied(repo_root, state, work_item_id, stage, record)` (line 21569):
/// `gate_policy.STAGE_GATE[stage]` (an unknown stage is the `KeyError`), the gate evaluated
/// again, then `GateNotSatisfiableError` when it is no longer `automatic` and truthy-`satisfiable`
/// (listing every unmet requirement) or when its policy digest differs (`!=`) from
/// `record["policy_evidence"]["policy_digest"]` (both shown as `[:12]`).
pub fn assert_policy_still_satisfied(
    cx: Gp<'_>,
    status: &dyn ReviewGateStatusSeam,
    repo_root: &Path,
    state: &Value,
    work_item_id: &str,
    stage: &str,
    record: &Value,
) -> R<()> {
    let Some(gate_id) = stage_gate(stage) else {
        return Err(Error::builtin("KeyError", py_repr_str(stage)));
    };
    let evaluation = evaluate_gate(
        cx,
        status,
        repo_root,
        state,
        &Value::from(work_item_id),
        &Value::from(gate_id),
    )?;
    let mode = py_subscript(&evaluation, "mode")?;
    if mode.as_str() != Some("automatic") || !py_truthy(py_subscript(&evaluation, "satisfiable")?) {
        let mut unmet = Vec::new();
        for r in py_iter(py_subscript(&evaluation, "requirements")?)? {
            if !py_truthy(py_subscript(&r, "met")?) {
                let id = py_str_value(py_subscript(&r, "id")?);
                let detail = py_str_value(py_subscript(&r, "detail")?);
                unmet.push(Value::String(format!("{id}: {detail}")));
            }
        }
        return Err(wf(
            "GateNotSatisfiableError",
            format!(
                "{work_item_id}/{stage}: the {gate_id} gate is no longer satisfiable by policy \
                 (mode {}); unmet: {}. Nothing was written",
                py_repr_value(mode),
                py_repr_value(&Value::Array(unmet))
            ),
        ));
    }
    let named = py_subscript(py_subscript(record, "policy_evidence")?, "policy_digest")?;
    let current = py_subscript(&evaluation, "policy_digest")?;
    if !py_eq(current, named) {
        return Err(wf(
            "GateNotSatisfiableError",
            format!(
                "{work_item_id}/{stage}: the effective policy changed since the record was built \
                 ({} -> {}). Nothing was written",
                slice12(named)?,
                slice12(current)?
            ),
        ));
    }
    Ok(())
}
