use serde_json::{Map, Value};

use super::item_trailer;
use crate::constants::{
    DEFAULT_STATE_PATH, ORDINARY_BUNDLE_GENERATION_RECORD_FIELDS,
    RECOVERED_BUNDLE_GENERATION_RECORD_FIELDS,
};
use crate::fingerprint_io::assert_bundle_not_rejected;
use crate::git_state::{read_json_at_commit_or_empty, Scope};
use crate::git_transitions::{head_sha, stage_state_for_commit};
use crate::git_transitions_5c::validate_bundle_generation_record_commit;
use crate::git_transitions_5d::discover_current_bundle_generation_record_commit;
use crate::git_transitions_5f::{
    resolve_bundle_generation_outcome, verify_implementation_provenance_interval,
};
use crate::pure_state::bundle_generation::bundle_generation_target_phase;
use crate::pure_state::impl_review_recording::record_bundle_generation;
use crate::pure_state::policy_records::mark_pr_key_applied;
use crate::pyfmt::ops::py_subscript;
use crate::pyfmt::{py_repr_str, py_repr_value};
use crate::pyfmt::{py_str_value, py_truthy};
use crate::state_reader::load_json;
use crate::step_cli::{refusal, Ctx, Done, StepError};
use crate::step_txn::{commit_argv, pending_field_set, with_locks, Txn};
use crate::wferr::Error;

pub(super) fn stage_item(txn: &Txn<'_>, id: &str) -> Result<(), Error> {
    stage_state_for_commit(txn.git, &txn.repo_root, &Scope::WorkItem(id.to_owned()))
}

pub(super) fn generation_trailers(
    ctx: &Ctx<'_>,
    revision: &Value,
    superseded: Option<&str>,
) -> Vec<String> {
    let mut trailers = vec![
        format!(
            "Workflow-Bundle-Generation-Record: {}/{}",
            ctx.work_item_id,
            py_str_value(revision),
        ),
        item_trailer(ctx),
    ];
    if let Some(superseded) = superseded {
        trailers.push(format!("Workflow-Supersedes: {superseded}"));
    }
    trailers
}

// The milestone implementation body also supports work items with no state entry.
fn select_generation_item(ctx: &mut Ctx<'_>) -> Result<bool, StepError> {
    let path = ctx.repo_root.join(DEFAULT_STATE_PATH);
    ctx.state = match load_json(&path)? {
        None if !path.exists() => Value::Object(Map::new()),
        Some(value) if value["work_items"].is_object() => value,
        Some(_) => {
            return Err(refusal(
                "StateMalformed",
                format!("{DEFAULT_STATE_PATH} is not an object holding a work_items object"),
            ));
        }
        _ => {
            return Err(refusal(
                "StateMalformed",
                format!("{DEFAULT_STATE_PATH} holds JSON null, not an object holding a work_items object; restore it from Git"),
            ));
        }
    };
    let (id, source) = if let Some(id) = ctx.opts.get("--work-item") {
        (id, "argument")
    } else {
        match &ctx.state["active_work_item_id"] {
            Value::String(id) => (id.as_str(), "active"),
            Value::Null => return Ok(false),
            other => {
                return Err(refusal(
                    "StateMalformed",
                    format!(
                        "active_work_item_id is {}, not a work item id",
                        py_repr_value(other)
                    ),
                ));
            }
        }
    };
    ctx.work_item_id = id.to_owned();
    ctx.work_item_source = source;
    match ctx.state["work_items"].get(id) {
        None => Ok(false),
        Some(value) if value.is_object() => Ok(true),
        Some(_) => Err(refusal(
            "StateMalformed",
            format!("work_items[{}] is not an object", py_repr_str(id)),
        )),
    }
}

fn generation_outcome(
    ctx: &Ctx<'_>,
    stage: &str,
    item: &Value,
    head: &str,
) -> Result<(&'static str, Option<String>), Error> {
    // The PR remediation body always creates an ordinary round.
    if stage != "post-fix" || ctx.opts.get("--applied-pr-key").is_some() {
        return Ok(("ordinary", None));
    }
    resolve_bundle_generation_outcome(
        ctx.seams.git,
        &ctx.repo_root,
        item,
        py_subscript(item, "base_commit")?,
        head,
    )
}

fn transition(
    ctx: &Ctx<'_>,
    state: &Value,
    stage: &str,
    head: &str,
    now: &str,
    outcome: &str,
) -> Result<Value, Error> {
    let id = &ctx.work_item_id;
    let new_state = record_bundle_generation(
        state,
        id,
        &Value::from(stage),
        &Value::from(head),
        now,
        &Value::from(outcome),
    )?;
    match ctx.opts.get("--applied-pr-key") {
        Some(key) => Ok(mark_pr_key_applied(&new_state, id, key, now)?.into_owned()),
        None => Ok(new_state),
    }
}

fn already_recorded(ctx: &Ctx<'_>, stage: &str) -> Result<Option<String>, Error> {
    let item = ctx.work_item();
    let revision = &item["implementation_revision"];
    let Some(base) = item["base_commit"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let target =
        bundle_generation_target_phase(&Value::from(stage), &item["governing_workflow_version"])?;
    if item["phase"] != target || !py_truthy(revision) {
        return Ok(None);
    }
    let git = ctx.seams.git;
    let root = &ctx.repo_root;
    let id = &ctx.work_item_id;
    let head = head_sha(git, root)?;
    let committed = read_json_at_commit_or_empty(git, root, &head, DEFAULT_STATE_PATH)?;
    if committed["work_items"][id] != *item {
        return Ok(None);
    }
    let commit = discover_current_bundle_generation_record_commit(
        git,
        root,
        &Value::from(id.as_str()),
        base,
        &head,
        revision,
    )?;
    let Some(commit) = commit else {
        return Ok(None);
    };
    let parent =
        read_json_at_commit_or_empty(git, root, &format!("{commit}^"), DEFAULT_STATE_PATH)?;
    let parent_phase = parent["work_items"][id]["phase"].as_str();
    let same_stage = match stage {
        "implementation" => matches!(
            parent_phase,
            Some("IMPLEMENTING" | "SELF_REVIEWING_IMPLEMENTATION")
        ),
        _ => matches!(
            parent_phase,
            Some("APPLYING_REVIEW_FEEDBACK" | "AWAITING_FUNCTIONAL_REVIEW")
        ),
    };
    let key_applied = ctx.opts.get("--applied-pr-key").is_none_or(|key| {
        item["gate_evidence"]["pr_keys"]["applied"]
            .as_array()
            .is_some_and(|keys| keys.iter().any(|value| value == key))
    });
    if !same_stage || !key_applied {
        return Ok(None);
    }
    // The rule of the implementation-stage gates: HEAD is the record itself.
    match verify_implementation_provenance_interval(git, root, item, &item["base_commit"], &head) {
        Ok(record) => Ok(Some(record)),
        // HEAD is the record, and nothing declares which paths are protected.
        Err(error) if error.class_name() == "MissingWorkItemArtifactsDeclarationError" => {
            validate_bundle_generation_record_commit(git, root, &commit, id)?;
            Ok(Some(commit))
        }
        Err(error) => Err(error),
    }
}

fn pending_generation(
    ctx: &Ctx<'_>,
    working: &Value,
    stage: &str,
    head: &str,
) -> Result<Option<(&'static str, Option<String>)>, Error> {
    let id = &ctx.work_item_id;
    let item = &working["work_items"][id];
    let target =
        bundle_generation_target_phase(&Value::from(stage), &item["governing_workflow_version"])?;
    let Some(clock) = item["last_transition"].as_str() else {
        return Ok(None);
    };
    if item["phase"] != target {
        return Ok(None);
    }
    let parent =
        read_json_at_commit_or_empty(ctx.seams.git, &ctx.repo_root, head, DEFAULT_STATE_PATH)?;
    let head_item = &parent["work_items"][id];
    if !pending_field_set(
        Some(head_item),
        item,
        ORDINARY_BUNDLE_GENERATION_RECORD_FIELDS,
        &["phase", "state_revision"],
    ) {
        return Ok(None);
    }
    let Ok((outcome, superseded)) = generation_outcome(ctx, stage, head_item, head) else {
        return Ok(None);
    };
    if outcome == "same_content"
        && !pending_field_set(
            Some(head_item),
            item,
            RECOVERED_BUNDLE_GENERATION_RECORD_FIELDS,
            &["phase", "state_revision"],
        )
    {
        return Ok(None);
    }
    let rebuilt = match transition(ctx, &parent, stage, head, clock, outcome) {
        Ok(rebuilt) => rebuilt,
        Err(_) => return Ok(None),
    };
    Ok((rebuilt["work_items"][id] == *item).then_some((outcome, superseded)))
}

fn fields(item: &Value) -> Vec<(&'static str, Value)> {
    [
        "implementation_revision",
        "phase",
        "reviewed_implementation_head",
    ]
    .into_iter()
    .map(|field| (field, item[field].clone()))
    .collect()
}

pub(super) fn run(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    if !select_generation_item(ctx)? {
        return Ok(Done {
            result: "skipped",
            fields: vec![("skipped", Value::from("no_state_entry"))],
            commit: None,
        });
    }
    let id = &ctx.work_item_id;
    let stage = ctx.opts.get("--stage").expect("required option");
    let (git, temp, root) = (ctx.seams.git, ctx.seams.temp, &ctx.repo_root);
    assert_bundle_not_rejected(root, id)?;
    if let Some(record) = already_recorded(ctx, stage).unwrap_or(None) {
        return Ok(Done {
            result: "already_recorded",
            fields: fields(ctx.work_item()),
            commit: Some(record),
        });
    }
    let observed_head = head_sha(git, root)?;
    let observed_resolution =
        match pending_generation(ctx, &ctx.state, stage, &observed_head).unwrap_or(None) {
            Some(pending) => pending,
            None => generation_outcome(ctx, stage, ctx.work_item(), &observed_head)?,
        };
    with_locks(git, temp, root, None, |txn| {
        let mut resolution = observed_resolution.clone();
        let state = txn.publish_for_commit(|state| {
            if let Some(pending) =
                pending_generation(ctx, state, stage, &observed_head).unwrap_or(None)
            {
                resolution = pending;
                return Ok(std::mem::take(state));
            }
            transition(ctx, state, stage, &observed_head, &ctx.now, resolution.0)
        })?;
        let (outcome, superseded) = resolution;
        let item = &state["work_items"][id];
        stage_item(txn, id)?;
        let argv = commit_argv(
            &format!("chore(workflow): bundle record-generation {id}"),
            &ctx.opts.all("--attribution"),
            &generation_trailers(ctx, &item["implementation_revision"], superseded.as_deref()),
        );
        let commit = txn.commit(&argv)?;
        validate_bundle_generation_record_commit(git, root, &commit, id)?;
        let mut fields = fields(item);
        fields.extend([
            ("outcome", Value::from(outcome)),
            ("superseded", superseded.map_or(Value::Null, Value::from)),
        ]);
        Ok(Done {
            result: "recorded",
            fields,
            commit: Some(commit),
        })
    })
}
