//! Functional review and completion predicates of `workflow_protocol.next-action`.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{json, Value};

use crate::constants::FUNCTIONAL_CHECKLIST_PATH;
use crate::fingerprint_git::assert_functional_review_not_already_consumed;
use crate::fingerprint_io::resolve_feedback_dir;
use crate::gate_policy_evidence::{
    gate_evidence_of, gate_mode, is_retired_legacy_item, pr_query_trigger, requires_pr_approved,
};
use crate::gate_policy_evidence_git::{
    actionable_pr_keys, evaluate_gate, pr_approved_requirements,
};
use crate::gate_policy_history::effective_policy;
use crate::git::{subprocess_run, Captured, CwdRepr, GitEnv, SubprocessCall};
use crate::git_transitions_5d::discover_current_functional_checklist_evidence;
use crate::git_transitions_5f_policy::{with_gp, NativeReviewGateStatus};
use crate::protocol_constants::FUNCTIONAL_REVIEW_FILE;
use crate::protocol_next::{alt, CallResult, Context, Match, Stop};
use crate::protocol_rows::RowFn;
use crate::pure_state::completion::resolve_own_registry_completion_status;
use crate::pyfmt::conv::py_getitem;
use crate::pyfmt::ops::{py_get, py_gt};
use crate::pyfmt::os::{path_text, py_is_file, py_join};
use crate::pyfmt::{py_repr_str, py_str_value, py_strip, py_truthy};
use crate::wferr::Error;

pub const ROWS: &[(&str, RowFn)] = &[
    ("37", row_37),
    ("38", row_38),
    ("38a", row_38a),
    ("38b", row_38b),
    ("38c", row_38c),
    ("38d", row_38d),
    ("38e", row_38e),
    ("38f", row_38f),
    ("38g", row_38g),
    ("38h", row_38h),
    ("38i", row_38i),
    ("39", row_39),
    ("40", row_40),
];

const ACCEPTANCE: &str = "acceptance";
const FUNCTIONAL_ALTERNATIVES: [&str; 2] =
    ["functional.apply_findings", "functional.review.advisory"];

fn with_alternatives(m: Match, first: Option<&'static str>) -> Match {
    m.with_alternatives(
        first
            .into_iter()
            .chain(FUNCTIONAL_ALTERNATIVES)
            .map(alt)
            .collect(),
    )
}

/// `_worktree_blob`: text-mode hash-object without check=True. A nonzero
/// return code gives None after subprocess has decoded both streams.
fn worktree_blob(ctx: &Context, rel_path: &str) -> Result<Option<String>, Stop> {
    if !py_is_file(&py_join(ctx.repo_root, Path::new(rel_path))) {
        return Ok(None);
    }
    let output = subprocess_run(
        ctx.env.git,
        &SubprocessCall {
            argv: ["git", "hash-object", "--", rel_path]
                .map(str::to_owned)
                .to_vec(),
            cwd: Some((ctx.repo_root.to_path_buf(), CwdRepr::Path)),
            env: GitEnv::Inherit,
            input: None,
            text: true,
            check: false,
            timeout: None,
        },
    )
    .map_err(Error::from)?;
    let Captured::Text(text) = output.stdout else {
        unreachable!("text mode")
    };
    Ok((output.returncode == 0).then(|| py_strip(&text).to_owned()))
}

fn row_37(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let evidence = ctx
        .call(
            "discover_current_functional_checklist_evidence",
            None,
            |ctx| {
                let base = py_str_value(&ctx.base_commit()?);
                let revision =
                    py_get(&ctx.work_item, "implementation_revision")?.unwrap_or(&Value::Null);
                let evidence = discover_current_functional_checklist_evidence(
                    ctx.env.git,
                    ctx.repo_root,
                    &ctx.work_item_id_value(),
                    &base,
                    "HEAD",
                    revision,
                )?;
                Ok(evidence.map_or(
                    Value::Null,
                    |(commit_sha, blob)| json!({"commit_sha": commit_sha, "blob": blob}),
                ))
            },
        )?
        .value;
    if !evidence.is_null()
        && worktree_blob(ctx, FUNCTIONAL_CHECKLIST_PATH)?.as_deref() == evidence["blob"].as_str()
    {
        return Ok(None);
    }
    Ok(Some(Match::new(
        "functional_checklist_due",
        "no committed checklist evidence matches the current checklist",
        None,
    )))
}

fn row_38(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let dir = ctx
        .call("resolve_feedback_dir", None, |ctx| {
            let id = ctx.work_item_id.as_deref().unwrap_or_default();
            Ok(Value::from(path_text(&resolve_feedback_dir(
                ctx.repo_root,
                id,
            )?)))
        })?
        .value;
    let path = py_join(
        Path::new(dir.as_str().expect("feedback directory text")),
        Path::new(FUNCTIONAL_REVIEW_FILE),
    );
    if !py_is_file(&py_join(ctx.repo_root, &path)) {
        return Ok(None);
    }
    let result = ctx.call(
        "assert_functional_review_not_already_consumed",
        None,
        |ctx| {
            assert_functional_review_not_already_consumed(
                ctx.env.git,
                ctx.repo_root,
                ctx.work_item_id.as_deref().unwrap_or_default(),
            )?;
            Ok(Value::Null)
        },
    )?;
    if !result.ok() {
        return Ok(None);
    }
    Ok(Some(Match::new(
        "functional_findings_to_apply",
        "FUNCTIONAL_REVIEW.md holds findings not yet applied",
        None,
    )))
}

fn own_registry(ctx: &mut Context) -> Result<CallResult, Stop> {
    ctx.call("resolve_own_registry_completion_status", None, |ctx| {
        let (terminal, outstanding) =
            resolve_own_registry_completion_status(ctx.env.git, ctx.repo_root, &ctx.work_item)?;
        Ok(json!([terminal, outstanding]))
    })
}

fn row_38a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let Some(error) = own_registry(ctx)?.error else {
        return Ok(None);
    };
    let m = if error.class_name() == "StalePlanApprovalRegistryReadError" {
        Match::new(
            "plan_content_drifted",
            format!(
                "{}. 2.6.0 has no in-phase route to amend the plan from \
                     AWAITING_FUNCTIONAL_REVIEW (/request-plan-amendment refuses at this phase)",
                error.message()
            ),
            Some("restore the approved plan-stage bytes".to_owned()),
        )
    } else {
        let path = py_get(&ctx.work_item, "registry_path")?.unwrap_or(&Value::Null);
        Match::new(
            "registry_unreadable",
            error.message(),
            Some(format!(
                "restore the item's own registry_path file ({})",
                py_str_value(path)
            )),
        )
    };
    Ok(Some(m.with_alternatives(vec![alt(
        "functional.review.advisory",
    )])))
}

fn row_38b(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let completion = own_registry(ctx)?.value;
    if py_truthy(&completion[0]) {
        return Ok(None);
    }
    let outstanding = py_str_value(&completion[1]);
    Ok(Some(with_alternatives(Match::new(
        "v1_state_not_advanced",
        format!("checkpoint {outstanding} is not COMPLETE and no \"1\" command writes checkpoint statuses, so \
                 the item cannot be accepted until its registry is terminal (the open residual of defect \
                 v2.6.0-003)"),
        Some("none exists: the item cannot be accepted until its registry is terminal (defect v2.6.0-003)".to_owned()),
    ), None)))
}

fn row_38c(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let completion = own_registry(ctx)?.value;
    if py_truthy(&completion[0]) {
        return Ok(None);
    }
    let outstanding = py_str_value(&completion[1]);
    let id = py_str_value(&ctx.work_item_id_value());
    Ok(Some(with_alternatives(Match::new(
        "registry_incomplete",
        format!("checkpoint {outstanding} is not COMPLETE at AWAITING_FUNCTIONAL_REVIEW. No command completes \
                 a checkpoint from this phase: /milestone-implement cannot start one here, /request-plan-amendment \
                 refuses at this phase, and /accept-milestone's step 2a refuses. Ordinary flow cannot leave \
                 IMPLEMENTING with a checkpoint outstanding; the only origin is a hand-constructed or hand-edited \
                 state that carries a CURRENT plan approval covering its registry (defect v2.6.0-003)"),
        Some(format!("resume implementation with /resume-implementation {id} (user-only; it returns the \
                      item to IMPLEMENTING and marks its technical approval STALE), then run /milestone-implement")),
    ), Some("implementation.resume"))))
}

fn effective(ctx: &mut Context) -> Result<Value, Stop> {
    Ok(ctx
        .call("effective_policy", None, |ctx| {
            with_gp(ctx.env.git, |gp| {
                effective_policy(gp, ctx.repo_root, ctx.state, false)
            })
        })?
        .value)
}

fn policy_object(ctx: &mut Context, gate: &str, mode: &str) -> Result<Value, Stop> {
    let effective = effective(ctx)?;
    let mut policy = json!({
        "source": effective["source"], "digest": effective["digest"], "gate": gate, "mode": mode,
    });
    let lowering = &effective["gate_lowering"];
    if py_truthy(lowering) {
        policy["gate_lowering"] = json!({
            "sha256": lowering["sha256"], "adopted_at": lowering["adopted_at"],
            "lowered": lowering["lowered"],
        });
    }
    Ok(policy)
}

fn row_38d(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    if is_retired_legacy_item(&ctx.work_item) {
        return Ok(None);
    }
    let evidence = gate_evidence_of(&ctx.work_item)?;
    if evidence["pr"].is_null() && evidence["pr_reported"].is_null() {
        return Ok(None);
    }
    let policy = effective(ctx)?;
    let policy = &policy["policy"];
    let state_policy = policy_object(ctx, "pr_review", "automatic")?;
    let query = ctx.call("pr_query_trigger", None, |ctx| {
        Ok(Value::Bool(pr_query_trigger(
            ctx.state,
            &ctx.work_item_id_value(),
            policy,
        )?))
    })?;
    let mut m = if py_truthy(&query.value) {
        Match::new(
            "pr_query_due",
            "a reported pull-request fact differs from the stored workflow_gh fact; the Workflow \
             queries GitHub itself before anything is reopened or applied",
            None,
        )
    } else {
        let keys = ctx
            .call("actionable_pr_keys", None, |ctx| {
                with_gp(ctx.env.git, |gp| {
                    actionable_pr_keys(
                        gp,
                        ctx.repo_root,
                        ctx.state,
                        &ctx.work_item_id_value(),
                        policy,
                    )
                })
                .map(Value::Array)
            })?
            .value;
        let keys = keys.as_array().expect("actionable keys list");
        if keys.is_empty() {
            return Ok(None);
        }
        let causes = keys
            .iter()
            .map(|k| k["cause"].as_str().expect("cause text"))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join(", ");
        Match::new(
            "pr_review_actionable",
            format!("the stored workflow_gh pull-request fact carries an unapplied actionable cause: {causes}"),
            None,
        )
    };
    m.policy = Some(state_policy);
    Ok(Some(m))
}

fn acceptance_mode(ctx: &mut Context) -> Result<String, Stop> {
    Ok(gate_mode(
        &effective(ctx)?,
        &Value::from(ACCEPTANCE),
        &ctx.gv,
    )?)
}

struct Acceptance {
    evaluation: Value,
}

impl Acceptance {
    fn requirements(&self) -> &[Value] {
        self.evaluation["requirements"]
            .as_array()
            .expect("requirements list")
    }

    fn requirement(&self, id: &str) -> Option<&Value> {
        self.requirements()
            .iter()
            .rev()
            .find(|r| r["id"].as_str() == Some(id))
    }

    fn required(&self, id: &str) -> Result<&Value, Stop> {
        // evaluate_gate reads policy again. If it switches to human between
        // reads, Python's lookup raises KeyError for the absent requirement.
        self.requirement(id)
            .ok_or_else(|| Error::builtin("KeyError", py_repr_str(id)).into())
    }

    fn base_ok(&self) -> Result<bool, Stop> {
        Ok(met(self.required("checkpoints_complete")?)
            && met(self.required("technical_approval_current")?))
    }

    fn obtainable(&self, kind: &str) -> bool {
        self.evaluation["obtainable"]
            .as_array()
            .expect("obtainable list")
            .iter()
            .any(|k| k.as_str() == Some(kind))
    }

    fn pending_query(&self) -> bool {
        py_truthy(&self.evaluation["pending_query"])
    }
}

fn acceptance_automatic(ctx: &mut Context) -> Result<Option<Acceptance>, Stop> {
    if acceptance_mode(ctx)? != "automatic" {
        return Ok(None);
    }
    let evaluation = ctx
        .call("evaluate_gate", Some(ACCEPTANCE), |ctx| {
            let status = NativeReviewGateStatus {
                git: ctx.env.git,
                temp: ctx.env.temp,
            };
            with_gp(ctx.env.git, |gp| {
                evaluate_gate(
                    gp,
                    &status,
                    ctx.repo_root,
                    ctx.state,
                    &ctx.work_item_id_value(),
                    &Value::from(ACCEPTANCE),
                )
            })
        })?
        .value;
    Ok(Some(Acceptance { evaluation }))
}

fn met(requirement: &Value) -> bool {
    py_truthy(&requirement["met"])
}

fn unmet_text<'a>(requirements: impl IntoIterator<Item = &'a Value>) -> String {
    requirements
        .into_iter()
        .filter(|r| !met(r))
        .map(|r| format!("{}: {}", py_str_value(&r["id"]), py_str_value(&r["detail"])))
        .collect::<Vec<_>>()
        .join("; ")
}

fn acceptance_match(
    ctx: &mut Context,
    mut m: Match,
    mode: &str,
    satisfied_by: Option<&str>,
) -> Result<Option<Match>, Stop> {
    m.policy = Some(policy_object(ctx, ACCEPTANCE, mode)?);
    if let Some(kind) = satisfied_by {
        m.satisfied_by = Value::from(kind);
    }
    Ok(Some(m))
}

fn row_38e(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let Some(acceptance) = acceptance_automatic(ctx)? else {
        return Ok(None);
    };
    let functional = acceptance.required("functional_flows_passed")?;
    if !acceptance.base_ok()? || met(functional) || !acceptance.obtainable("functional_evidence") {
        return Ok(None);
    }
    acceptance_match(ctx, Match::new(
        "functional_evidence_needed",
        format!("the automatic acceptance gate awaits functional evidence: {}", py_str_value(&functional["detail"])),
        Some("have the orchestrator report one functional_evidence result per required flow at the approved head \
              (record-external-result --kind functional_evidence)".to_owned()),
    ), "automatic", Some("functional_evidence"))
}

fn pr_external_remedy(ctx: &Context) -> String {
    let id = py_str_value(&ctx.work_item_id_value());
    format!("open or push the pull request, wait for its checks, then have the orchestrator report a fresh \
             pr_review_result, or run /satisfy-gate acceptance {id}, which queries GitHub itself; \
             a reported fact only triggers that query and never satisfies the gate")
}

fn stored_pr_not_pending(ctx: &Context) -> Result<bool, Stop> {
    let evidence = gate_evidence_of(&ctx.work_item)?;
    let (fact, reported) = (&evidence["pr"], &evidence["pr_reported"]);
    Ok(!fact.is_null()
        && (reported.is_null()
            || !py_gt(
                &py_getitem(reported, &Value::from("ingest_seq"))?,
                &py_getitem(fact, &Value::from("ingest_seq"))?,
            )?))
}

fn row_38f(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let Some(acceptance) = acceptance_automatic(ctx)? else {
        return Ok(None);
    };
    if !acceptance.base_ok()?
        || !met(acceptance.required("functional_flows_passed")?)
        || acceptance.pending_query()
        || !acceptance.obtainable("pr_review_result")
    {
        return Ok(None);
    }
    let wanted = unmet_text(
        ["pr_fact_current", "ci_green"]
            .into_iter()
            .filter_map(|id| acceptance.requirement(id)),
    );
    if wanted.is_empty() {
        return Ok(None);
    }
    let m = Match::new(
        "pr_evidence_needed",
        format!("the automatic acceptance gate awaits a pull-request fact: {wanted}"),
        Some(pr_external_remedy(ctx)),
    );
    acceptance_match(ctx, m, "automatic", Some("pr_review_result"))
}

fn row_38g(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    if !requires_pr_approved(&effective(ctx)?)? || !stored_pr_not_pending(ctx)? {
        return Ok(None);
    }
    if acceptance_mode(ctx)? == "human" {
        let requirements = ctx
            .call("pr_approved_requirements", None, |ctx| {
                with_gp(ctx.env.git, |gp| {
                    pr_approved_requirements(
                        gp,
                        ctx.repo_root,
                        ctx.state,
                        &ctx.work_item_id_value(),
                    )
                })
                .map(Value::Array)
            })?
            .value;
        let unmet = unmet_text(requirements.as_array().expect("requirements list"));
        if unmet.is_empty() {
            return Ok(None);
        }
        let id = py_str_value(&ctx.work_item_id_value());
        return acceptance_match(ctx, Match::new(
            "pr_approval_needed",
            format!("the human acceptance requires an approved pull request: {unmet}"),
            Some(format!("run /accept-milestone {id}: its step 2a queries GitHub itself and stores the fact \
                          (/satisfy-gate refuses while the gate is human)")),
        ), "human", Some("pr_review_result"));
    }
    let acceptance = acceptance_automatic(ctx)?.expect("automatic acceptance mode");
    let Some(approved) = acceptance.requirement("pr_approved") else {
        return Ok(None);
    };
    if met(approved)
        || !acceptance.base_ok()?
        || !met(acceptance.required("functional_flows_passed")?)
        || !acceptance.obtainable("pr_review_result")
    {
        return Ok(None);
    }
    let m = Match::new(
        "pr_approval_needed",
        format!(
            "the automatic acceptance gate awaits an approved pull request: {}",
            py_str_value(&approved["detail"])
        ),
        Some(pr_external_remedy(ctx)),
    );
    acceptance_match(ctx, m, "automatic", Some("pr_review_result"))
}

fn row_38h(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let Some(acceptance) = acceptance_automatic(ctx)? else {
        return Ok(None);
    };
    if !(py_truthy(&acceptance.evaluation["satisfiable"])
        || py_truthy(&acceptance.evaluation["satisfiable_after_query"]))
    {
        return Ok(None);
    }
    let suffix = if acceptance.pending_query() {
        "; the act queries GitHub itself first"
    } else {
        ""
    };
    acceptance_match(
        ctx,
        Match::new(
            "policy_satisfiable",
            format!("the automatic acceptance gate is satisfiable on the evidence now{suffix}"),
            None,
        ),
        "automatic",
        None,
    )
}

fn row_38i(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let Some(acceptance) = acceptance_automatic(ctx)? else {
        return Ok(None);
    };
    let id = py_str_value(&ctx.work_item_id_value());
    acceptance_match(ctx, Match::new(
        "gate_evidence_unmet",
        format!("the automatic acceptance gate is not satisfiable and nothing is obtainable: {}",
                unmet_text(acceptance.requirements())),
        Some(format!("fix the unmet requirement (/apply-functional-review {id} for a failed flow or a stale \
                      approval; for a standing objection, the reviewer's approval or dismissal on GitHub, then \
                      /satisfy-gate acceptance {id}), or turn the acceptance gate human and accept with \
                      /accept-milestone {id}")),
    ), "automatic", None)
}

fn row_39(_ctx: &mut Context) -> Result<Option<Match>, Stop> {
    Ok(Some(with_alternatives(
        Match::new(
            "functional_review_due",
            "the registry is terminal; the user's functional review is the gate",
            None,
        ),
        Some("milestone.accept"),
    )))
}

fn row_40(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let id = py_str_value(&ctx.work_item_id_value());
    Ok(Some(Match::new(
        "milestone_complete",
        format!("{id} is MILESTONE_COMPLETE"),
        None,
    )))
}
