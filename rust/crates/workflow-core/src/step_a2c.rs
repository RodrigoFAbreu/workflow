//! Implementation steps (A2c).
mod generation;
mod provenance;
mod resume;
use std::path::Path;

use serde_json::Value;

use crate::constants::{
    CONTINUE_CLAIM, DEFAULT_STATE_PATH, DESTRUCTIVE, FRESH, NO_CHECKPOINT, RESUME,
    WORKTREE_IDENTITY_PATH,
};
use crate::errors::{is_workflow_class, Attr, WorkflowError};
use crate::gate_policy_history::{assert_gate_policy_fields_unchanged_or_tightened, Gp};
use crate::git::{run_text, GitEnv, SystemGit};
use crate::git_state::read_json_at_commit_or_empty;
use crate::git_transitions::{committed_checkpoint_status, head_sha, system_python_program};
use crate::git_transitions_5c_claims::{resolve_claim, write_worktree_identity};
use crate::git_transitions_5d::{
    observe_checkpoint_start_release, owner_mutation, release_checkpoint, OwnerWindow,
};
use crate::git_transitions_5e_claims::{
    claim_checkpoint, ownership_evidence_of, release_checkpoint_start_confirmed,
    resolve_checkpoint_ownership, take_over_claim,
};
use crate::git_transitions_5f::implementing_entry_status;
use crate::ids::SystemIds;
use crate::pure_state::authorization::checkpoint_start_release_confirmation;
use crate::pure_state::checkpoint::select_next_checkpoint;
use crate::pure_state::checkpoint_transitions::{
    complete_checkpoint, enter_self_reviewing_implementation, transition_checkpoint_in_progress,
    CompletionPreFlight, SystemPreFlight,
};
use crate::pyfmt::ops::py_subscript;
use crate::state_reader::load_json;
use crate::step_cli::{refusal, refusal_with, Ctx, Done, Opt, StepDef, StepError};
use crate::step_txn::{commit_argv, pending_field_set, with_locks, Txn};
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

fn start(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let (git, temp, root, id, now) = (
        ctx.seams.git,
        ctx.seams.temp,
        &ctx.repo_root,
        &ctx.work_item_id,
        &ctx.now,
    );
    let selected = select_next_checkpoint(ctx.work_item(), &registry(ctx)?)?;
    let claim_existed = resolve_claim(git, root, id)?.is_some();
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
    let mut start_commit = checkpoint.as_str().map_or(Value::Null, |cp| {
        ctx.work_item()["checkpoints"][cp]["start_commit"].clone()
    });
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
                    let start_commit = head_sha(git, root)?;
                    txn.publish(|state| {
                        transition_checkpoint_in_progress(state, id, cp, &start_commit, now)
                    })?;
                    Ok(Value::from(start_commit))
                },
            )
            .map_err(claim_error)
        })?;
    }
    let mut fields = vec![
        ("outcome", Value::from(outcome)),
        ("checkpoint_id", checkpoint),
        ("owner_token", token),
        ("start_commit", start_commit),
    ];
    if outcome == RESUME && !claim_existed {
        fields.push(("adopted_claim", Value::Bool(true)));
    }
    if matches!(outcome, FRESH | NO_CHECKPOINT) && claim_existed {
        fields.push(("released_claim", Value::Bool(true)));
    }
    Ok(Done {
        result: outcome,
        fields,
        commit: None,
    })
}

fn gate_policy(ctx: &Ctx<'_>, commit: &str) -> Result<(), Error> {
    assert_gate_policy_fields_unchanged_or_tightened(
        Gp::new(ctx.seams.git, ctx.seams.cache),
        &ctx.repo_root,
        &Value::from(commit),
    )
}

/// A completion can follow an uncommitted start. Rebuild both transitions in that
/// case and compare the entire item before using the pending write.
fn pending_completion(
    ctx: &Ctx<'_>,
    state: &Value,
    checkpoint: &str,
    registry: &Value,
    preflight: &dyn CompletionPreFlight,
) -> Result<bool, Error> {
    let (git, root, id) = (ctx.seams.git, &ctx.repo_root, &ctx.work_item_id);
    let item = &state["work_items"][id];
    let entry = &item["checkpoints"][checkpoint];
    if entry["status"] != "COMPLETE" || item["last_completed_checkpoint_id"] != checkpoint {
        return Ok(false);
    }
    let Some(clock) = item["last_transition"].as_str() else {
        return Ok(false);
    };
    let head = read_json_at_commit_or_empty(git, root, "HEAD", DEFAULT_STATE_PATH)?;
    let parent = &head["work_items"][id];
    let status = parent["checkpoints"][checkpoint]["status"].as_str();
    if status == Some("COMPLETE")
        || !pending_field_set(
            Some(parent),
            item,
            &[
                "checkpoints",
                "phase",
                "current_checkpoint_id",
                "state_revision",
                "last_completed_checkpoint_id",
                "last_transition",
            ],
            &["checkpoints", "state_revision"],
        )
    {
        return Ok(false);
    }
    let start = if status == Some("IN_PROGRESS") {
        head
    } else {
        let Some(start_commit) = entry["start_commit"].as_str() else {
            return Ok(false);
        };
        match transition_checkpoint_in_progress(&head, id, checkpoint, start_commit, clock) {
            Ok(state) => state,
            Err(error) if error.class_name() == "IllegalCheckpointStartPhaseError" => {
                return Ok(false)
            }
            Err(error) => return Err(error),
        }
    };
    let rebuilt = complete_checkpoint(&start, id, checkpoint, registry, clock, root, preflight)?;
    Ok(rebuilt["work_items"][id] == *item)
}

fn checkpoint_complete(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let (git, temp, root, id, now) = (
        ctx.seams.git,
        ctx.seams.temp,
        &ctx.repo_root,
        &ctx.work_item_id,
        &ctx.now,
    );
    let cp = ctx.opts.get("--checkpoint").expect("required option");
    let token = ctx.opts.get("--owner-token").expect("required option");
    let registry = registry(ctx)?;
    let window = OwnerWindow {
        checkpoint_id: Some(cp),
        step: "1f-commit",
        step_class: DESTRUCTIVE,
        now,
    };
    let mut completion = None;
    owner_mutation(git, temp, &SystemIds, root, id, token, &window, |_| {
        completion = Some(with_locks(git, temp, root, None, |txn| {
            let paths = ctx.opts.all("--stage-path");
            let staged = run_text(
                git,
                &["git", "diff", "--cached", "--name-only", "-z", "HEAD"],
                root,
                GitEnv::Inherit,
            )?;
            let unrelated: Vec<_> = staged
                .split_terminator('\0')
                .filter(|path| {
                    *path != DEFAULT_STATE_PATH
                        && !paths.iter().any(|arg| {
                            let arg = arg.trim_start_matches("./").trim_end_matches('/');
                            *path == arg
                                || path
                                    .strip_prefix(arg)
                                    .is_some_and(|tail| tail.starts_with('/'))
                        })
                })
                .collect();
            if !unrelated.is_empty() {
                return Err(refusal(
                    "DirtyIndexBeforeStagingError",
                    format!(
                        "index contains paths outside checkpoint completion: {}",
                        unrelated.join(", ")
                    ),
                ));
            }
            let python = SystemGit::with_program(system_python_program());
            let preflight = SystemPreFlight {
                git,
                python: &python,
                temp,
            };
            let new_state = txn.publish_for_commit(|state| {
                if pending_completion(ctx, state, cp, &registry, &preflight)? {
                    return Ok(std::mem::take(state));
                }
                complete_checkpoint(state, id, cp, &registry, now, root, &preflight)
            })?;
            let mut add = vec![
                "git",
                "--literal-pathspecs",
                "add",
                "--",
                DEFAULT_STATE_PATH,
            ];
            add.extend(paths.iter().map(String::as_str));
            run_text(git, &add, root, GitEnv::Inherit)?;
            let argv = commit_argv(
                &format!("chore(workflow): checkpoint complete {id}"),
                &ctx.opts.all("--attribution"),
                &[
                    format!("Workflow-Checkpoint: {cp}"),
                    format!("Workflow-Work-Item: {id}"),
                ],
            );
            let commit = txn.commit(&argv)?;
            gate_policy(ctx, &commit)?;
            Ok((commit, new_state["work_items"][id]["phase"].clone()))
        }));
        Ok(())
    })
    .map_err(claim_error)?;
    let (commit, phase) = completion.expect("the owner window ran")?;
    if committed_checkpoint_status(git, root, id, cp, None)?
        .as_ref()
        .and_then(Value::as_str)
        != Some("COMPLETE")
    {
        return Err(refusal(
            "CompletionNotDurableError",
            format!("checkpoint {cp} of {id} is not COMPLETE in committed state"),
        ));
    }
    release_checkpoint(git, temp, &SystemIds, root, id, cp, token, now).map_err(claim_error)?;
    Ok(Done {
        result: "completed",
        fields: vec![
            ("checkpoint_id", Value::from(cp)),
            ("phase", phase),
            ("released", Value::Bool(true)),
        ],
        commit: Some(commit),
    })
}

fn explicit_item(ctx: &Ctx<'_>) -> Result<Value, StepError> {
    if ctx.opts.get("--work-item").is_none() {
        return Err(refusal(
            "WorkItemRequired",
            "an explicit --work-item is required",
        ));
    }
    Ok(Value::from(ctx.work_item_id.as_str()))
}

fn option_value(ctx: &Ctx<'_>, name: &str) -> Value {
    ctx.opts.get(name).map_or(Value::Null, Value::from)
}

fn checkpoint_takeover(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let item = explicit_item(ctx)?;
    let checkpoint = ctx.opts.get("--checkpoint").expect("required option");
    let claim = take_over_claim(
        ctx.seams.git,
        ctx.seams.temp,
        &SystemIds,
        &ctx.repo_root,
        &item,
        checkpoint,
        &ctx.now,
        &option_value(ctx, "--authorization"),
        None,
        &option_value(ctx, "--guard-release-authorization"),
    )
    .map_err(claim_error)?;
    Ok(Done {
        result: "taken_over",
        fields: vec![("claim", claim)],
        commit: None,
    })
}

fn checkpoint_observation(observed: &Value) -> Vec<(&'static str, Value)> {
    ["kind", "claim", "claim_ref", "guard", "running"]
        .into_iter()
        .map(|key| (key, observed[key].clone()))
        .collect()
}

fn checkpoint_observe_start(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let item = explicit_item(ctx)?;
    let checkpoint = ctx.opts.get("--checkpoint").expect("required option");
    let observed =
        observe_checkpoint_start_release(ctx.seams.git, &ctx.repo_root, &item, checkpoint)?;
    let mut fields = checkpoint_observation(&observed);
    if !observed["claim_ref"].is_null() {
        fields.push((
            "confirmation_sentence",
            Value::from(checkpoint_start_release_confirmation(
                &item,
                &Value::from(checkpoint),
                &observed["claim_ref"],
            )),
        ));
    }
    Ok(Done {
        result: "observed",
        fields,
        commit: None,
    })
}

fn checkpoint_release_start(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let item = explicit_item(ctx)?;
    let checkpoint = ctx.opts.get("--checkpoint").expect("required option");
    let observed = release_checkpoint_start_confirmed(
        ctx.seams.git,
        ctx.seams.temp,
        &SystemIds,
        &ctx.repo_root,
        &item,
        checkpoint,
        &option_value(ctx, "--confirmation"),
        &ctx.now,
    )
    .map_err(claim_error)?;
    let mut fields = checkpoint_observation(&observed);
    fields.push(("released", Value::Bool(true)));
    Ok(Done {
        result: "released",
        fields,
        commit: None,
    })
}

fn stage_whole_state(txn: &Txn<'_>) -> Result<(), Error> {
    run_text(
        txn.git,
        &["git", "add", "--", DEFAULT_STATE_PATH],
        &txn.repo_root,
        GitEnv::Inherit,
    )?;
    Ok(())
}

fn item_trailer(ctx: &Ctx<'_>) -> String {
    format!("Workflow-Work-Item: {}", ctx.work_item_id)
}

fn enter_self_review(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let (git, temp, root, id) = (
        ctx.seams.git,
        ctx.seams.temp,
        &ctx.repo_root,
        &ctx.work_item_id,
    );
    let registry = registry(ctx)?;
    with_locks(git, temp, root, None, |txn| {
        let mut transitioned = false;
        let mut pending = false;
        txn.publish_for_commit(|state| {
            let entered = enter_self_reviewing_implementation(state, id, &registry, &ctx.now)?;
            transitioned = matches!(entered, std::borrow::Cow::Owned(_));
            if !transitioned {
                let committed =
                    read_json_at_commit_or_empty(git, root, "HEAD", DEFAULT_STATE_PATH)?;
                let head_item = &committed["work_items"][id];
                let working = &state["work_items"][id];
                if head_item["phase"] == "IMPLEMENTING"
                    && pending_field_set(
                        Some(head_item),
                        working,
                        &["phase", "state_revision", "last_transition"],
                        &["phase", "state_revision"],
                    )
                {
                    let clock = py_subscript(working, "last_transition")?
                        .as_str()
                        .unwrap_or_default();
                    pending =
                        enter_self_reviewing_implementation(&committed, id, &registry, clock)?
                            ["work_items"][id]
                            == *working;
                }
            }
            Ok(entered.into_owned())
        })?;
        let commit = if transitioned || pending {
            stage_whole_state(txn)?;
            let argv = commit_argv(
                &format!("chore(workflow): impl enter-self-review {id}"),
                &ctx.opts.all("--attribution"),
                &[item_trailer(ctx)],
            );
            let commit = txn.commit(&argv)?;
            gate_policy(ctx, &commit)?;
            Some(commit)
        } else {
            None
        };
        Ok(Done {
            result: if commit.is_some() { "entered" } else { "noop" },
            fields: vec![("transitioned", Value::Bool(transitioned))],
            commit,
        })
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
    StepDef {
        noun: "checkpoint",
        verb: "complete",
        options: &[
            Opt::any("--work-item"),
            Opt::required_any("--checkpoint"),
            Opt::required_any("--owner-token"),
            Opt::repeated("--stage-path"),
            Opt::repeated("--attribution"),
        ],
        item: true,
        run: checkpoint_complete,
    },
    StepDef {
        noun: "checkpoint",
        verb: "takeover",
        options: &[
            Opt::any("--work-item"),
            Opt::required_any("--checkpoint"),
            Opt::any("--authorization"),
            Opt::any("--guard-release-authorization"),
        ],
        item: true,
        run: checkpoint_takeover,
    },
    StepDef {
        noun: "checkpoint",
        verb: "observe-start",
        options: &[Opt::any("--work-item"), Opt::required_any("--checkpoint")],
        item: true,
        run: checkpoint_observe_start,
    },
    StepDef {
        noun: "checkpoint",
        verb: "release-start",
        options: &[
            Opt::any("--work-item"),
            Opt::required_any("--checkpoint"),
            Opt::any("--confirmation"),
        ],
        item: true,
        run: checkpoint_release_start,
    },
    StepDef {
        noun: "impl",
        verb: "enter-self-review",
        options: &[Opt::any("--work-item"), Opt::repeated("--attribution")],
        item: true,
        run: enter_self_review,
    },
    StepDef {
        noun: "bundle",
        verb: "record-generation",
        options: &[
            Opt::any("--work-item"),
            Opt::required("--stage", &["implementation", "post-fix"]),
            Opt::any("--applied-pr-key"),
            Opt::repeated("--attribution"),
        ],
        item: false,
        run: generation::run,
    },
    StepDef {
        noun: "impl",
        verb: "resume",
        options: &[
            Opt::any("--work-item"),
            Opt::any("--confirmation"),
            Opt::repeated("--attribution"),
        ],
        item: true,
        run: resume::run,
    },
    StepDef {
        noun: "impl",
        verb: "provenance-diagnose",
        options: &[Opt::any("--work-item")],
        item: true,
        run: provenance::diagnose,
    },
    StepDef {
        noun: "impl",
        verb: "provenance-recover",
        options: &[
            Opt::any("--work-item"),
            Opt::required_any("--superseded"),
            Opt::any("--confirmation"),
            Opt::repeated("--attribution"),
        ],
        item: true,
        run: provenance::recover,
    },
];

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::clock::FixedClock;
    use crate::gate_policy_history::GpCache;
    use crate::git_transitions_5b::claim_path;
    use crate::git_transitions_5c_claims::lifecycle_lock;
    use crate::step_cli::{run, StepSeams, EXIT_REFUSED};
    use crate::temp::SystemTempRoot;
    use crate::testdir::TestDir;

    #[test]
    fn checkpoint_start_refuses_a_lifecycle_lock_held_by_the_caller() {
        // Use a separate process because the lock-order registry is shared by all threads.
        const CHILD: &str = "WORKFLOW_A2C_LOCK_ORDER_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "step_a2c::tests::checkpoint_start_refuses_a_lifecycle_lock_held_by_the_caller",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "{}",
                String::from_utf8_lossy(&child.stdout)
            );
            return;
        }
        let root = TestDir::new("a2c-start-lifecycle-order");
        let git = SystemGit::default();
        let temp = SystemTempRoot;
        run_text(
            &git,
            &["git", "init", "-q", "-b", "main"],
            &root,
            GitEnv::Inherit,
        )
        .unwrap();
        let registry = root.join("docs/ai-workflow/registry/wi-registry.json");
        std::fs::create_dir_all(registry.parent().unwrap()).unwrap();
        std::fs::write(registry, r#"{"checkpoints":[{"id":"CP1"}]}"#).unwrap();
        let state = json!({
            "active_work_item_id": "wi",
            "work_items": {"wi": {"phase": "IMPLEMENTING", "checkpoints": {}}},
        });
        let state_path = root.join(DEFAULT_STATE_PATH);
        let before = state.to_string();
        std::fs::write(&state_path, &before).unwrap();
        run_text(&git, &["git", "add", "--", "."], &root, GitEnv::Inherit).unwrap();
        run_text(
            &git,
            &[
                "git",
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-qm",
                "base",
            ],
            &root,
            GitEnv::Inherit,
        )
        .unwrap();
        let seams = StepSeams {
            git: &git,
            temp: &temp,
            clock: &FixedClock(0),
            cache: &GpCache::new(),
        };

        let result = lifecycle_lock(&git, &root, "wi", || {
            Ok(run(
                &seams,
                ["checkpoint", "start"]
                    .into_iter()
                    .map(Into::into)
                    .collect(),
                Some(&root),
            ))
        })
        .unwrap();
        let stdout: Value = serde_json::from_str(&result.stdout).unwrap();
        assert_eq!(result.status, EXIT_REFUSED, "{}", result.stderr);
        assert_eq!(stdout["refusal"], "LifecycleLockOrderError");
        assert_eq!(stdout["state_changed"], false);
        assert!(!claim_path(&git, &root, "wi").unwrap().exists());
        assert_eq!(std::fs::read_to_string(state_path).unwrap(), before);
    }
}
