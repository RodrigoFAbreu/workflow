//! Implementation steps (A2c).
use std::path::Path;

use serde_json::Value;

use crate::constants::{CONTINUE_CLAIM, DESTRUCTIVE, FRESH, WORKTREE_IDENTITY_PATH};
use crate::errors::{is_workflow_class, Attr, WorkflowError};
use crate::git::{run_text, GitEnv};
use crate::git_transitions_5c_claims::write_worktree_identity;
use crate::git_transitions_5d::{owner_mutation, OwnerWindow};
use crate::git_transitions_5e_claims::{
    claim_checkpoint, ownership_evidence_of, resolve_checkpoint_ownership,
};
use crate::git_transitions_5f::implementing_entry_status;
use crate::ids::SystemIds;
use crate::pure_state::checkpoint::select_next_checkpoint;
use crate::pure_state::checkpoint_transitions::transition_checkpoint_in_progress;
use crate::pyfmt::ops::py_subscript;
use crate::state_reader::load_json;
use crate::step_cli::{refusal_with, Ctx, Done, Opt, StepDef, StepError};
use crate::step_txn::with_locks;
use crate::wferr::Error;

fn entry_check(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let status = implementing_entry_status(
        ctx.seams.git,
        &ctx.repo_root,
        ctx.work_item(),
        py_subscript(ctx.work_item(), "base_commit")?,
        "HEAD",
    )?;
    Ok(Done {
        result: "checked",
        fields: vec![("status", status)],
        commit: None,
    })
}

fn registry(ctx: &Ctx<'_>) -> Result<Value, WorkflowError> {
    Ok(load_json(&ctx.repo_root.join(format!(
        "docs/ai-workflow/registry/{}-registry.json",
        ctx.work_item_id
    )))?
    .unwrap_or(Value::Null))
}

fn claim_error(error: Error) -> StepError {
    let evidence = ownership_evidence_of(&error).or_else(|| match error.attr("evidence") {
        Some(Attr::Json(value)) => Some(value.clone()),
        _ => None,
    });
    if let Some(evidence) = evidence.filter(|_| is_workflow_class(error.class_name())) {
        let code = match error.attr("code") {
            Some(Attr::Str(code)) => Some(code.clone()),
            _ => None,
        };
        return refusal_with(error.class_name(), error.message(), code, Some(evidence));
    }
    error.into()
}

fn head(ctx: &Ctx<'_>) -> Result<String, Error> {
    Ok(run_text(
        ctx.seams.git,
        &["git", "rev-parse", "HEAD"],
        &ctx.repo_root,
        GitEnv::Inherit,
    )?
    .trim_end()
    .to_owned())
}

fn start(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let (git, temp, root, id, now) = (
        ctx.seams.git,
        ctx.seams.temp,
        &ctx.repo_root,
        &ctx.work_item_id,
        &ctx.now,
    );
    let selected = select_next_checkpoint(ctx.work_item(), &registry(ctx)?)?;
    let (outcome, checkpoint, mut token) = resolve_checkpoint_ownership(
        git,
        temp,
        &SystemIds,
        root,
        ctx.work_item(),
        id,
        selected.as_ref().unwrap_or(&Value::Null),
        now,
    )
    .map_err(claim_error)?;
    let mut start_commit = ctx.work_item()["checkpoints"][checkpoint.as_str().unwrap_or_default()]
        ["start_commit"]
        .clone();
    if matches!(outcome, FRESH | CONTINUE_CLAIM) {
        let cp = checkpoint
            .as_str()
            .ok_or_else(|| WorkflowError::builtin("TypeError", "checkpoint id must be a string"))?;
        let identity =
            || write_worktree_identity(git, temp, root, id, now, Path::new(WORKTREE_IDENTITY_PATH));
        if outcome == FRESH {
            identity()?;
            token = claim_checkpoint(git, temp, &SystemIds, root, id, cp, now)
                .map_err(claim_error)?["owner_token"]
                .clone();
        }
        let window = OwnerWindow {
            checkpoint_id: Some(cp),
            step: "1d",
            step_class: DESTRUCTIVE,
            now,
        };
        start_commit = with_locks(git, temp, root, None, |txn| {
            owner_mutation(
                git,
                temp,
                &SystemIds,
                root,
                id,
                token.as_str().expect("claim has an owner token"),
                &window,
                |_| {
                    identity()?;
                    let start_commit = head(ctx)?;
                    txn.publish(|state| {
                        transition_checkpoint_in_progress(state, id, cp, &start_commit, now)
                    })?;
                    Ok(Value::from(start_commit))
                },
            )
            .map_err(claim_error)
        })?;
    }
    Ok(Done {
        result: outcome,
        fields: vec![
            ("outcome", Value::from(outcome)),
            ("checkpoint_id", checkpoint),
            ("owner_token", token),
            ("start_commit", start_commit),
        ],
        commit: None,
    })
}

/// The implementation lifecycle steps.
pub static STEPS: &[StepDef] = &[
    StepDef {
        noun: "impl",
        verb: "entry-check",
        options: &[Opt::any("--work-item")],
        item: true,
        run: entry_check,
    },
    StepDef {
        noun: "checkpoint",
        verb: "start",
        options: &[Opt::any("--work-item")],
        item: true,
        run: start,
    },
];
