use serde_json::{json, Value};

use super::generation::{generation_trailers, stage_item};
use super::{explicit_item, option_value};

use crate::fingerprint_io::resolve_bundle_dir;
use crate::fingerprint_manifest::read_manifest_generation_metadata;
use crate::git::{run_text, GitEnv};
use crate::git_transitions::head_sha;
use crate::git_transitions_5b::generation_record_interval_first_parent_members;
use crate::git_transitions_5c::validate_bundle_generation_record_commit;
use crate::git_transitions_5f::{
    resolve_bundle_generation_outcome, verify_implementation_provenance_recovery,
};
use crate::pure_state::impl_review_recording::{
    apply_implementation_provenance_recovery,
    validate_implementation_provenance_recovery_confirmation,
};
use crate::pyfmt::ops::py_subscript;
use crate::pyfmt::py_strip;
use crate::step_cli::{Ctx, Done, StepError};
use crate::step_txn::{commit_argv, with_locks};
use crate::trailers::commit_trailers;
use crate::wferr::Error;

fn verify(ctx: &Ctx<'_>, item: &Value, head: &str) -> Result<String, Error> {
    verify_implementation_provenance_recovery(
        ctx.seams.git,
        &ctx.repo_root,
        item,
        py_subscript(item, "base_commit")?,
        head,
    )
}

fn stale_recovered_bundle(ctx: &Ctx<'_>, head: &str) -> Result<bool, Error> {
    let (git, root, id) = (ctx.seams.git, &ctx.repo_root, &ctx.work_item_id);
    let trailers = commit_trailers(git, root, head)?;
    if trailers.get("Workflow-Supersedes").is_none() {
        return Ok(false);
    }
    let manifest = root
        .join(resolve_bundle_dir(root, id, None)?)
        .join("MANIFEST.md");
    let stale = read_manifest_generation_metadata(&manifest)?
        .iter()
        .any(|(key, value)| *key == "generation_head" && value != head);
    if !stale {
        return Ok(false);
    }
    let item = ctx.work_item();
    let (outcome, tip) = resolve_bundle_generation_outcome(
        git,
        root,
        item,
        py_subscript(item, "base_commit")?,
        head,
    )?;
    if outcome != "same_content" || tip.as_deref() != Some(head) {
        return Ok(false);
    }
    validate_bundle_generation_record_commit(git, root, head, id)?;
    Ok(true)
}

pub(super) fn diagnose(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let (git, root) = (ctx.seams.git, &ctx.repo_root);
    let item = ctx.work_item();
    let head = head_sha(git, root)?;
    let (result, superseded) = match verify(ctx, item, &head) {
        Ok(superseded) => ("recoverable", superseded),
        Err(error)
            if error.class_name() == "ImplementationProvenanceRecoveryNotApplicableError"
                && stale_recovered_bundle(ctx, &head)? =>
        {
            ("recovered_bundle_stale", head.clone())
        }
        Err(error) => return Err(error.into()),
    };
    let mut commits = Vec::new();
    for sha in generation_record_interval_first_parent_members(git, root, &superseded, &head)? {
        let subject = run_text(
            git,
            &["git", "log", "-1", "--format=%s", &sha],
            root,
            GitEnv::Inherit,
        )?;
        commits.push(json!({"sha": sha, "subject": py_strip(&subject)}));
    }
    Ok(Done {
        result,
        fields: vec![
            ("t", Value::from(superseded)),
            ("head", Value::from(head)),
            ("excluded_commits", Value::Array(commits)),
            (
                "reviewed_implementation_head",
                item["reviewed_implementation_head"].clone(),
            ),
            (
                "implementation_revision",
                item["implementation_revision"].clone(),
            ),
        ],
        commit: None,
    })
}

pub(super) fn recover(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let item = explicit_item(ctx)?;
    let id = &ctx.work_item_id;
    let (git, temp, root) = (ctx.seams.git, ctx.seams.temp, &ctx.repo_root);
    let supplied = ctx.opts.get("--superseded").expect("required option");
    let observed = verify(ctx, ctx.work_item(), &head_sha(git, root)?)?;
    validate_implementation_provenance_recovery_confirmation(
        &option_value(ctx, "--confirmation"),
        &item,
        &Value::from(observed.as_str()),
    )?;
    with_locks(git, temp, root, None, |txn| {
        let state = txn.publish_for_commit(|state| {
            let current = verify(ctx, &state["work_items"][id], &head_sha(git, root)?)?;
            if supplied != current || current != observed {
                return Err(Error::workflow(
                    "ImplementationProvenanceRecoveryNotApplicableError",
                    format!(
                        "{id}: confirmed superseded commit {supplied} does not match the live record {current}"
                    ),
                ));
            }
            apply_implementation_provenance_recovery(state, id, &ctx.now)
        })?;
        let revision = &state["work_items"][id]["implementation_revision"];
        stage_item(txn, id)?;
        let argv = commit_argv(
            &format!("chore(workflow): impl provenance-recover {id}"),
            &ctx.opts.all("--attribution"),
            &generation_trailers(ctx, revision, Some(supplied)),
        );
        let commit = txn.commit(&argv)?;
        Ok(Done {
            result: "recovered",
            fields: vec![
                ("recovery_commit", Value::from(commit.as_str())),
                ("superseded", Value::from(supplied)),
                ("implementation_revision", revision.clone()),
            ],
            commit: Some(commit),
        })
    })
}
