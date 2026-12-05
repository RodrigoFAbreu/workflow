//! The audit a review-stage ledger entry carries while its gate is automatic (slice 3c-3):
//! `review_stage_gate_context` and `review_stage_audit`.
//!
//! The effective policy, the gate's mode and the reviewer family are taken through
//! [`ReviewGatePolicy`] (D-015), as slice 3b took the gate-evidence checks.
//! [`crate::gate_policy::GatePolicy`] is the native implementation: `gate_mode` and
//! `reviewer_family` (slice GP-1), and `effective_policy` (slice GP-2), which reads the
//! repository's history through the git runner the policy holds.

use std::path::Path;

use serde_json::{Map, Value};

use super::review_stages::stage_ledger_entries;
use super::validate_leaf::get;
use crate::errors::WorkflowError;
use crate::feedback::parse_feedback_reviewer_model;
use crate::gate_policy::stage_gate;
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::{py_contains_str, py_get, py_subscript};
use crate::pyfmt::{py_repr_str, py_truthy};

/// The three `workflow_gate_policy` functions the review-stage helpers call.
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
    /// `gate_policy.reviewer_family(value)` (line 1198): the vendor family of a declared
    /// `Reviewer model:` (the value trimmed and lowercased, up to the first `/`, `:` or space),
    /// `None` for anything that is not a non-empty `str`.
    fn reviewer_family(&self, value: &Value) -> Result<Option<String>, WorkflowError>;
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
    let gate_id =
        stage_gate(stage).ok_or_else(|| WorkflowError::builtin("KeyError", py_repr_str(stage)))?;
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

/// `assert_ingest_reviewer_model_admissible(repo_root, state, work_item_id, *, stage, verdict,
/// verdict_text)` (line 21419): `D-GP-Ingest`'s refusal, raised before any write. An `APPROVE`
/// ingest for a stage whose gate is automatic and whose effective `require` lists
/// `distinct_reviewer_models` must declare a `Reviewer model:` line whose family differs from the
/// family recorded for the stage's local review; anything else (a `REVISE` or `BLOCK`, a human
/// gate) is admitted. The refusal is `DistinctReviewerModelsRequiredError`.
pub fn assert_ingest_reviewer_model_admissible(
    policy: &dyn ReviewGatePolicy,
    repo_root: &Path,
    state: &Value,
    work_item_id: &str,
    stage: &str,
    verdict: &str,
    verdict_text: &str,
) -> Result<(), WorkflowError> {
    if verdict != "APPROVE" {
        return Ok(());
    }
    if !review_stage_gate_context(policy, repo_root, state, work_item_id, stage)?.requires_distinct
    {
        return Ok(());
    }
    let gate_id =
        stage_gate(stage).ok_or_else(|| WorkflowError::builtin("KeyError", py_repr_str(stage)))?;
    let declared = parse_feedback_reviewer_model(verdict_text);
    let declared_value = declared.clone().map_or(Value::Null, Value::String);
    let family = policy.reviewer_family(&declared_value)?;
    let remedies = format!(
        "Remedies: (1) re-submit the same verdict with a `Reviewer model: <vendor>/<model>` line \
         of a second declared family; (2) turn the {gate_id} gate human (set \"human_approval\": \
         true for it in docs/ai-workflow/GATE_POLICY.json), which takes effect immediately, and \
         re-submit the same verdict, which is then admitted with no line. Nothing was written"
    );
    let refuse = |detail: String| {
        WorkflowError::new(
            "DistinctReviewerModelsRequiredError",
            format!(
                "{work_item_id}: the {gate_id} gate is automatic and requires distinct reviewer \
                 models, but {detail}. {remedies}"
            ),
        )
    };
    let Some(family) = family else {
        return Err(refuse(format!(
            "the {stage}-stage verdict states no `Reviewer model:` header line"
        )));
    };
    let (local, _manual) = stage_ledger_entries(
        py_subscript(py_subscript(state, "work_items")?, work_item_id)?,
        stage,
    )?;
    let empty = Value::Object(Map::new());
    let local = if py_truthy(&local) { &local } else { &empty };
    let recorded = py_get(local, "reviewer_model")?.unwrap_or(&Value::Null);
    if policy.reviewer_family(recorded)?.as_deref() == Some(family.as_str()) {
        return Err(refuse(format!(
            "the verdict declares the family {} ({}), equal to the family already recorded for \
             the other stage",
            py_repr_str(&family),
            py_repr_str(declared.as_deref().unwrap_or(""))
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate_policy::GatePolicy;
    use serde_json::json;

    /// A canned effective policy over the native `gate_mode`.
    struct Effective(Value);

    impl ReviewGatePolicy for Effective {
        fn effective_policy(&self, _: &Path, _: &Value) -> Result<Value, WorkflowError> {
            Ok(self.0.clone())
        }
        fn gate_mode(&self, e: &Value, g: &str, v: &Value) -> Result<String, WorkflowError> {
            crate::gate_policy_evidence::gate_mode(e, &Value::String(g.to_owned()), v)
        }
        fn reviewer_family(&self, v: &Value) -> Result<Option<String>, WorkflowError> {
            Ok(crate::gate_policy_evidence::reviewer_family(v))
        }
    }

    fn state(version: &str) -> Value {
        json!({"work_items": {"wi-1": {"governing_workflow_version": version}}})
    }

    #[test]
    fn the_native_policy_answers_gate_mode_and_the_effective_policy() {
        use crate::git::{FakeGit, GitOutput};
        // A directory without commits: every `head_commit` answers 1, the default applies.
        let fake = FakeGit::new();
        for _ in 0..4 {
            fake.push(Ok(GitOutput::failed(1, b"")));
        }
        let dir = crate::testdir::TestDir::new("gp2-audit");
        let ctx =
            review_stage_gate_context(&GatePolicy::new(&fake), &dir, &state("2.2"), "wi-1", "plan")
                .unwrap();
        assert_eq!(ctx.gate, "plan_approval");
        assert!(ctx.automatic && ctx.requires_distinct);
        let effective = json!({"policy": crate::gate_policy::default_resolved()});
        let ctx = review_stage_gate_context(
            &Effective(effective.clone()),
            Path::new("."),
            &state("2.2"),
            "wi-1",
            "implementation",
        )
        .unwrap();
        assert_eq!(ctx.gate, "technical_approval");
        assert!(ctx.automatic && ctx.requires_distinct);
        let ctx = review_stage_gate_context(
            &Effective(effective),
            Path::new("."),
            &state("2.1"),
            "wi-1",
            "implementation",
        )
        .unwrap();
        assert!(!ctx.automatic && !ctx.requires_distinct);
    }
}
