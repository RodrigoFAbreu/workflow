use serde_json::Value;

use super::generation::stage_item;
use super::{claim_error, explicit_item, gate_policy, item_trailer, option_value};
use crate::constants::{DEFAULT_STATE_PATH, RESUME_IMPLEMENTATION_FIELDS};
use crate::git_state::read_json_at_commit_or_empty;
use crate::git_transitions_5c_claims::lifecycle_lock;
use crate::git_transitions_5e_lifecycle::enforce_claim_lifecycle;
use crate::pure_state::completion::resume_implementation_state;
use crate::pure_state::confirmation::validate_user_only_confirmation;
use crate::step_cli::{Ctx, Done, StepError};
use crate::step_txn::{commit_argv, pending_field_set, with_locks};

pub(super) fn run(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let item = explicit_item(ctx)?;
    let confirmation = option_value(ctx, "--confirmation");
    validate_user_only_confirmation(&confirmation, &item, &Value::from("resumption"))?;
    let text = confirmation.as_str().expect("confirmation was validated");
    if text.contains(['\n', '\r']) {
        return Err(StepError::Invalid(
            "--confirmation must be one line".to_owned(),
        ));
    }
    let id = &ctx.work_item_id;
    let (git, temp, root) = (ctx.seams.git, ctx.seams.temp, &ctx.repo_root);
    with_locks(git, temp, root, None, |txn| {
        lifecycle_lock(git, root, id, || {
            txn.publish_for_commit(|state| {
                enforce_claim_lifecycle(git, temp, root, id)?;
                let working = &state["work_items"][id];
                if working["phase"] == "IMPLEMENTING" {
                    if let Ok(head) =
                        read_json_at_commit_or_empty(git, root, "HEAD", DEFAULT_STATE_PATH)
                    {
                        let committed = &head["work_items"][id];
                        if committed["phase"] == "AWAITING_FUNCTIONAL_REVIEW"
                            && pending_field_set(
                                Some(committed),
                                working,
                                RESUME_IMPLEMENTATION_FIELDS,
                                &["phase", "state_revision"],
                            )
                        {
                            if let Some(clock) = working["last_transition"].as_str() {
                                if let Ok(rebuilt) = resume_implementation_state(
                                    git,
                                    &head,
                                    root,
                                    id,
                                    clock,
                                    &confirmation,
                                ) {
                                    if rebuilt["work_items"][id] == *working {
                                        return Ok(std::mem::take(state));
                                    }
                                }
                            }
                        }
                    }
                }
                resume_implementation_state(git, state, root, id, &ctx.now, &confirmation)
            })
        })
        .map_err(claim_error)?;
        stage_item(txn, id)?;
        let mut argv = commit_argv(
            &format!("chore(workflow): impl resume {id}"),
            &ctx.opts.all("--attribution"),
            &[item_trailer(ctx)],
        );
        argv.splice(
            5..5,
            ["-m".to_owned(), format!("Resume-Confirmation: {text}")],
        );
        let commit = txn.commit(&argv)?;
        gate_policy(ctx, &commit)?;
        Ok(Done {
            result: "resumed",
            fields: vec![
                ("from", Value::from("AWAITING_FUNCTIONAL_REVIEW")),
                ("to", Value::from("IMPLEMENTING")),
                ("technical_approval", Value::from("STALE")),
            ],
            commit: Some(commit),
        })
    })
}
