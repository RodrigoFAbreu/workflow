//! Slice A2a's step subcommands (`docs/protocol/a2a.md`): `bundle assert-not-rejected`,
//! `bundle generate`, `bundle inputs-context`, `gate check`, `gate satisfy --stage
//! implementation` and `policy floor-commit`. Each runs the ported frozen functions in the order
//! its command body calls them, as the Python reference step
//! `rust/parity/tools/steps/steps_a2a.py` does; the two committing steps run inside
//! [`crate::step_txn::with_locks`], with OQ2's restore and, for `gate satisfy`, its pending-write
//! recogniser.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

use crate::constants::{
    DEFAULT_STATE_PATH, GATE_POLICY_FLOOR_KEY, GATE_POLICY_FLOOR_SCOPE, GATE_POLICY_FLOOR_TRAILER,
    TECHNICAL_APPROVAL_COMMIT_FIELDS,
};
use crate::errors::WorkflowError;
use crate::feedback::parse_review_feedback_binding_fields;
use crate::fingerprint::{artifacts_path_for_work_item, resolve_plan_review_inputs_dir};
use crate::fingerprint_io::{
    assert_bundle_not_rejected, resolve_bundle_dir, resolve_rejected_marker_path,
};
use crate::fingerprint_manifest::compute_bundle_id;
use crate::fingerprint_worktree::compute_review_content_id_plan_stage_for_work_item;
use crate::gate_policy::GatePolicy;
use crate::gate_policy_evidence_git::evaluate_gate;
use crate::gate_policy_history::{record_gate_policy_floor, Gp};
use crate::git::{run_text, GitEnv};
use crate::git_state::{read_json_at_commit_or_empty, Scope};
use crate::git_transitions as t;
use crate::git_transitions_5b::{head_sha_or_none, validate_technical_approval_commit};
use crate::git_transitions_5f::verify_implementation_provenance_interval;
use crate::git_transitions_5f_policy::{
    commit_pending_gate_policy_floor, plan_approval_gate_status, technical_approval_gate_status,
    validate_gate_policy_floor_commit, NativeReviewGateStatus,
};
use crate::policy_records_git::build_policy_approval_record;
use crate::pure_state::approval::{
    approval_review_content_id, verify_post_approval_manifest_match,
};
use crate::pure_state::approval_basis::{
    apply_technical_approval, record_technical_review_block_pin,
};
use crate::pure_state::policy_records::gate_satisfied_by_trailer;
use crate::pure_state::review_audit::review_stage_gate_context;
use crate::pure_state::review_bundles::read_review_feedback;
use crate::pyfmt::ops::py_subscript;
use crate::pyfmt::os::{path_text, py_join};
use crate::pyfmt::{
    decode_text_mode, py_eq, py_repr_value, py_str_value, py_strip, py_truthy, splitlines,
};
use crate::state_reader::load_json;
use crate::step_cli::{refusal, refusal_with, Ctx, Done, Opt, StepDef, StepError};
use crate::step_txn::{commit_argv, nothing_staged, pending_field_set, with_locks, Txn};
use crate::wferr::Error;

type S<T> = Result<T, StepError>;

const STAGE: &str = "--stage";
const ITEM: &str = "--work-item";
const GOVERNING_VERSIONS: [&str; 3] = ["1", "2.1", "2.2"];

fn s(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn opt_s(text: Option<&str>) -> Value {
    text.map_or(Value::Null, s)
}

/// `dict.get(key)` of the resolved work item (an object).
fn item_get(item: &Value, key: &str) -> Value {
    item.get(key).cloned().unwrap_or(Value::Null)
}

/// approve-review step 0: a `governing_workflow_version` other than "1", "2.1", "2.2" is refused,
/// naming it.
fn check_governing_version(ctx: &Ctx<'_>) -> S<()> {
    let gv = item_get(ctx.work_item(), "governing_workflow_version");
    if !matches!(&gv, Value::String(v) if GOVERNING_VERSIONS.contains(&v.as_str())) {
        return Err(refusal(
            "UnsupportedGoverningVersion",
            format!(
                "{}: governing_workflow_version {} is not one of '1', '2.1', '2.2'; no branch of \
                 the command is guessed",
                ctx.work_item_id,
                py_repr_value(&gv)
            ),
        ));
    }
    Ok(())
}

fn feedback_fields(ctx: &Ctx<'_>) -> S<Option<Value>> {
    Ok(read_review_feedback(&ctx.repo_root, &ctx.work_item_id)?
        .map(|text| parse_review_feedback_binding_fields(&text).to_value()))
}

/// REVIEW_PROTOCOL.md's implementation-stage entry point (`approval_review_content_id`).
fn implementation_content_id(ctx: &Ctx<'_>, item: &Value) -> S<String> {
    let artifacts = artifacts_path_for_work_item(&ctx.work_item_id)?;
    Ok(approval_review_content_id(
        ctx.seams.git,
        &ctx.repo_root,
        &s("implementation"),
        py_subscript(item, "base_commit")?,
        py_subscript(item, "work_item_type")?,
        &s(&ctx.work_item_id),
        "HEAD",
        &artifacts,
    )?)
}

/// approve-review step 1: on `implementation_provenance_stale`, the verifier's own message.
fn provenance_detail(ctx: &Ctx<'_>, item: &Value, status: &Value) -> S<Option<String>> {
    if status.get("cause") != Some(&s("implementation_provenance_stale")) {
        return Ok(None);
    }
    let base = py_subscript(item, "base_commit")?;
    Ok(
        match verify_implementation_provenance_interval(
            ctx.seams.git,
            &ctx.repo_root,
            item,
            base,
            "HEAD",
        ) {
            Ok(_) => None,
            Err(e) => Some(format!("{}: {}", e.class_name(), e.message())),
        },
    )
}

// ------------------------------------------------------------------------------- bundle

fn bundle_assert_not_rejected(ctx: &mut Ctx<'_>) -> S<Done> {
    assert_bundle_not_rejected(&ctx.repo_root, &ctx.work_item_id)?;
    let marker = resolve_rejected_marker_path(&ctx.repo_root, &ctx.work_item_id)?;
    Ok(Done {
        result: "not_rejected",
        fields: vec![("marker", s(&path_text(&marker)))],
        commit: None,
    })
}

/// The frozen generator, run as the bodies run it, until slice G2 ports it.
fn bundle_generate(ctx: &mut Ctx<'_>) -> S<Done> {
    let stage = ctx.opts.get(STAGE).unwrap_or_default().to_owned();
    let base = match ctx.opts.get("--base") {
        Some(b) if !b.is_empty() => s(b),
        _ => py_subscript(ctx.work_item(), "base_commit")?.clone(),
    };
    let Value::String(base_text) = &base else {
        return Err(Error::builtin(
            "TypeError",
            format!(
                "expected str, bytes or os.PathLike object, not {}",
                crate::pyfmt::py_type_name(&base)
            ),
        )
        .into());
    };
    let program = "./scripts/prepare-ai-review.sh";
    let output = Command::new(program)
        .args([
            base_text.as_str(),
            stage.as_str(),
            ctx.work_item_id.as_str(),
        ])
        .current_dir(&ctx.repo_root)
        .output()
        .map_err(|e| {
            // `subprocess` names the program as given (`./scripts/...`, not normalised).
            let errno = e.raw_os_error().unwrap_or(0);
            Error::Workflow(WorkflowError::builtin(
                crate::pyfmt::os::oserror_class(errno),
                format!(
                    "[Errno {errno}] {}: {}",
                    crate::pyfmt::os::strerror(errno),
                    crate::pyfmt::py_repr_str(program)
                ),
            ))
        })?;
    let status = output.status.code().unwrap_or_else(|| {
        use std::os::unix::process::ExitStatusExt;
        -output.status.signal().unwrap_or(0)
    });
    let stdout = decode_text_mode(&output.stdout).map_err(Error::from)?;
    let stderr = decode_text_mode(&output.stderr).map_err(Error::from)?;
    let generator = serde_json::json!({"status": status, "stdout": stdout, "stderr": stderr});
    if status != 0 {
        let lines: Vec<&str> = splitlines(&stderr, false)
            .into_iter()
            .filter(|l| !py_strip(l).is_empty())
            .collect();
        let message = match lines.last() {
            Some(line) => (*line).to_owned(),
            None => format!("the generator exited with status {status}"),
        };
        return Err(refusal_with(
            "GeneratorFailed",
            message,
            None,
            Some(serde_json::json!({ "generator": generator })),
        ));
    }
    let bundle_dir = resolve_bundle_dir(
        &ctx.repo_root,
        &ctx.work_item_id,
        if stage == "plan" { Some("plan") } else { None },
    )?;
    Ok(Done {
        result: "generated",
        fields: vec![
            ("stage", s(&stage)),
            ("base", base),
            ("bundle_dir", s(&path_text(&bundle_dir))),
            ("generator", generator),
        ],
        commit: None,
    })
}

/// The values the agent writes into the bundle's input files.
fn bundle_inputs_context(ctx: &mut Ctx<'_>) -> S<Done> {
    let stage = ctx.opts.get(STAGE).unwrap_or_default().to_owned();
    let git = ctx.seams.git;
    let head = py_strip(&run_text(
        git,
        &["git", "rev-parse", "HEAD"],
        &ctx.repo_root,
        GitEnv::Inherit,
    )?)
    .to_owned();
    let item = ctx.work_item().clone();
    let (content_id, inputs_dir, revision, gate_stage) = if stage == "plan" {
        let (digest, _) = compute_review_content_id_plan_stage_for_work_item(
            git,
            &ctx.repo_root,
            &ctx.work_item_id,
            None,
        )?;
        let dir = resolve_plan_review_inputs_dir(&ctx.work_item_id)?;
        (
            digest,
            dir,
            ("plan_revision", item_get(&item, "plan_revision")),
            "plan",
        )
    } else {
        let digest = implementation_content_id(ctx, &item)?;
        let dir = path_text(&resolve_bundle_dir(
            &ctx.repo_root,
            &ctx.work_item_id,
            None,
        )?);
        (
            digest,
            dir,
            (
                "implementation_revision",
                item_get(&item, "implementation_revision"),
            ),
            "implementation",
        )
    };
    let gate = review_stage_gate_context(
        &GatePolicy::new(git),
        &ctx.repo_root,
        &ctx.state,
        &ctx.work_item_id,
        gate_stage,
    )?;
    Ok(Done {
        result: "context",
        fields: vec![
            ("stage", s(&stage)),
            ("review_content_id", s(&content_id)),
            ("head", s(&head)),
            ("inputs_dir", s(&inputs_dir)),
            ("gate", gate.to_value()),
            revision,
        ],
        commit: None,
    })
}

// --------------------------------------------------------------------------------- gate

/// approve-review steps 0 to 2, read-only (the BLOCK pin is `review pin-block`'s).
fn gate_check(ctx: &mut Ctx<'_>) -> S<Done> {
    let stage = ctx.opts.get(STAGE).unwrap_or_default().to_owned();
    check_governing_version(ctx)?;
    let feedback = feedback_fields(ctx)?;
    let wi = s(&ctx.work_item_id);
    let git = ctx.seams.git;
    let status = if stage == "plan" {
        plan_approval_gate_status(git, ctx.seams.temp, &ctx.repo_root, &ctx.state, &wi)?
    } else {
        technical_approval_gate_status(git, &ctx.repo_root, &ctx.state, &wi)?
    };
    let mut fields = vec![
        ("stage", s(&stage)),
        ("feedback", feedback.unwrap_or(Value::Null)),
        ("cause", status["cause"].clone()),
        ("inputs", status["inputs"].clone()),
    ];
    if !py_truthy(&status["reachable"]) {
        let detail = if stage == "implementation" {
            let item = ctx.work_item().clone();
            provenance_detail(ctx, &item, &status)?
        } else {
            None
        };
        fields.push(("detail", opt_s(detail.as_deref())));
        return Ok(Done {
            result: "unreachable",
            fields,
            commit: None,
        });
    }
    let (bundle_id, content_id) = if stage == "plan" {
        let dir = resolve_bundle_dir(&ctx.repo_root, &ctx.work_item_id, Some("plan"))?;
        let (bundle_id, _) = compute_bundle_id(&py_join(&ctx.repo_root, &dir), None)?;
        let (digest, _) = compute_review_content_id_plan_stage_for_work_item(
            git,
            &ctx.repo_root,
            &ctx.work_item_id,
            None,
        )?;
        (s(&bundle_id), s(&digest))
    } else {
        (
            status["inputs"]["bundle_id"].clone(),
            status["inputs"]["current_review_content_id"].clone(),
        )
    };
    assert_bundle_not_rejected(&ctx.repo_root, &ctx.work_item_id)?;
    fields.push(("bundle_id", bundle_id));
    fields.push(("review_content_id", content_id));
    Ok(Done {
        result: "reachable",
        fields,
        commit: None,
    })
}

fn unreachable_refusal(ctx: &Ctx<'_>, item: &Value, status: &Value) -> S<StepError> {
    let cause = py_str_value(&status["cause"]);
    let mut message = format!(
        "{}: the technical_approval gate is not reachable ({cause})",
        ctx.work_item_id
    );
    if let Some(detail) = provenance_detail(ctx, item, status)? {
        message.push_str(&format!(": {detail}"));
    }
    Ok(refusal_with(
        "GateNotSatisfiableError",
        message,
        Some(cause.clone()),
        Some(serde_json::json!({"cause": status["cause"], "inputs": status["inputs"]})),
    ))
}

fn unsatisfied_refusal(ctx: &Ctx<'_>, evaluation: &Value) -> S<StepError> {
    let mut unmet = Vec::new();
    for r in evaluation["requirements"].as_array().into_iter().flatten() {
        if !py_truthy(&r["met"]) {
            unmet.push(format!(
                "{}: {}",
                py_str_value(&r["id"]),
                py_str_value(&r["detail"])
            ));
        }
    }
    let mode = &evaluation["mode"];
    let message = format!(
        "{}/implementation: the technical_approval gate is not satisfiable by policy (mode {}); \
         unmet: {}. Nothing was written",
        ctx.work_item_id,
        py_repr_value(mode),
        crate::pyfmt::py_repr_list(&unmet)
    );
    let code = if mode == &s("automatic") {
        "requirement_unmet"
    } else {
        "human_gate"
    };
    Ok(refusal_with(
        "GateNotSatisfiableError",
        message,
        Some(code.into()),
        Some(serde_json::json!({
            "mode": mode,
            "source": evaluation["source"],
            "policy_digest": evaluation["policy_digest"],
            "requirements": evaluation["requirements"],
        })),
    ))
}

/// OQ2, row 8 of A2-INV section 6: the working state holds this step's own write, uncommitted.
fn pending_own_approval(head_item: Option<&Value>, item: &Value, evaluation: &Value) -> bool {
    if !pending_field_set(
        head_item,
        item,
        TECHNICAL_APPROVAL_COMMIT_FIELDS,
        &["technical_approval", "phase"],
    ) {
        return false;
    }
    let record = &item["technical_approval"];
    let digest = &record["policy_evidence"]["policy_digest"];
    item["phase"] == s("AWAITING_FUNCTIONAL_REVIEW")
        && record["status"] == s("CURRENT")
        && record["basis"] == s("POLICY_SATISFIED")
        && digest.is_string()
        && py_eq(digest, &evaluation["policy_digest"])
        && record["approved_review_content_id"].is_string()
        && py_eq(
            &record["approved_review_content_id"],
            &evaluation["evidence"]["review_content_id"],
        )
        && record["reviewed_bundle_id"].is_string()
        && py_eq(&record["reviewed_bundle_id"], &evaluation["bundle_id"])
}

/// satisfy-gate's implementation stage: `/approve-review implementation` steps 0 to 2 and its
/// implementation branch of step 6, with satisfy-gate's replaced points, under one lock.
fn gate_satisfy(ctx: &mut Ctx<'_>) -> S<Done> {
    check_governing_version(ctx)?;
    let seams = ctx.seams;
    let root = ctx.repo_root.clone();
    let wi = ctx.work_item_id.clone();
    let now = ctx.now.clone();
    let attribution = ctx.opts.all("--attribution");
    with_locks(seams.git, seams.temp, &root, None, |txn| {
        let cx = Gp::new(seams.git, seams.cache);
        let status_seam = NativeReviewGateStatus {
            git: seams.git,
            temp: seams.temp,
        };
        // step 1: the durable BLOCK pin, then the one gate call on the state re-read after it
        let fields = feedback_fields(ctx)?;
        let mut pinned = false;
        if matches!(&fields, Some(f) if f["status"] == s("BLOCK")) {
            let dir = resolve_bundle_dir(&root, &wi, None)?;
            let (bundle_id, _) = compute_bundle_id(&py_join(&root, &dir), None)?;
            let item = ctx.work_item().clone();
            let content_id = implementation_content_id(ctx, &item)?;
            txn.publish(|state| {
                Ok(
                    record_technical_review_block_pin(state, &wi, &bundle_id, &content_id, &now)?
                        .into_owned(),
                )
            })?;
            pinned = true;
        }
        let state =
            load_json(&py_join(&root, Path::new(DEFAULT_STATE_PATH)))?.unwrap_or(Value::Null);
        let wi_v = s(&wi);
        let status = technical_approval_gate_status(seams.git, &root, &state, &wi_v)?;
        if !py_truthy(&status["reachable"]) {
            ctx.state = state;
            let item = ctx.work_item().clone();
            return Err(unreachable_refusal(ctx, &item, &status)?);
        }
        // step 2: the first REJECTED-bundle refusal
        assert_bundle_not_rejected(&root, &wi)?;
        // the evaluation: human or not satisfiable stops here, writing nothing
        let evaluation = evaluate_gate(
            cx,
            &status_seam,
            &root,
            &state,
            &wi_v,
            &s("technical_approval"),
        )?;
        if evaluation["mode"] != s("automatic") || !py_truthy(&evaluation["satisfiable"]) {
            return Err(unsatisfied_refusal(ctx, &evaluation)?);
        }
        let head_state =
            read_json_at_commit_or_empty(seams.git, &root, "HEAD", DEFAULT_STATE_PATH)?;
        let head_item = head_state
            .get("work_items")
            .and_then(|items| items.get(wi.as_str()));
        let current = &state["work_items"][wi.as_str()];
        let recovered = pending_own_approval(head_item, current, &evaluation);
        let item = if recovered {
            current.clone()
        } else {
            // the one transaction: the record is built from the state re-read under the lock
            let new_state = txn.publish_for_commit(|state| {
                let record = build_policy_approval_record(
                    cx,
                    &status_seam,
                    &root,
                    state,
                    &wi,
                    "implementation",
                    &now,
                )?;
                apply_technical_approval(state, &wi, &record, &now)
            })?;
            new_state["work_items"][wi.as_str()].clone()
        };
        let record = item["technical_approval"].clone();
        t::stage_state_for_commit(seams.git, &root, &Scope::WorkItem(wi.clone()))?;
        let trailers = vec![
            format!(
                "Workflow-Technical-Approval: {}",
                py_str_value(py_subscript(&record, "approved_review_content_id")?)
            ),
            format!("Workflow-Work-Item: {wi}"),
            format!(
                "Workflow-Gate-Satisfied-By: {}",
                gate_satisfied_by_trailer(&record)?
            ),
        ];
        let commit = txn.commit(&commit_argv(
            &format!("chore(workflow): gate satisfy {wi}"),
            &attribution,
            &trailers,
        ))?;
        validate_technical_approval_commit(seams.git, &root, &commit, &wi)?;
        verify_post_approval_manifest_match(
            seams.git,
            &root,
            &item,
            &s("implementation"),
            py_subscript(&item, "base_commit")?,
            &commit,
            None,
        )?;
        Ok(Done {
            result: "satisfied",
            fields: vec![
                ("stage", s("implementation")),
                ("phase", item["phase"].clone()),
                ("record", record),
                ("pin_recorded", Value::Bool(pinned)),
                ("recovered", Value::Bool(recovered)),
            ],
            commit: Some(commit),
        })
    })
}

// ------------------------------------------------------------------------------- policy

/// `commit_gate_policy_floor(repo_root, now=)` under the held lock, its write through
/// [`Txn::publish_for_commit`]: `None` when nothing is new.
fn commit_floor_locked(txn: &mut Txn<'_>, cx: Gp<'_>, root: &Path, now: &str) -> S<Option<String>> {
    let now_v = s(now);
    let current = txn.read_state()?;
    if record_gate_policy_floor(cx, root, &current, &now_v)?.is_none() {
        return Ok(None);
    }
    t::assert_index_clean_apart_from_state(cx.git, root)?;
    let new_state = txn.publish_for_commit(|state| {
        Ok(match record_gate_policy_floor(cx, root, state, &now_v)? {
            Some(v) => v,
            None => state.clone(),
        })
    })?;
    let floor = py_subscript(&new_state, GATE_POLICY_FLOOR_KEY)?.clone();
    let scope = Scope::TopLevel(
        GATE_POLICY_FLOOR_SCOPE
            .iter()
            .map(|k| k.to_string())
            .collect(),
    );
    t::stage_state_for_commit(cx.git, root, &scope)?;
    if nothing_staged(cx.git, root)? {
        return Ok(None);
    }
    let digest = py_str_value(py_subscript(&floor, "digest")?);
    let short: String = digest.chars().take(12).collect();
    let argv: Vec<String> = vec![
        "git".into(),
        "commit".into(),
        "-q".into(),
        "-m".into(),
        format!("chore: record gate policy floor {short}"),
        "-m".into(),
        format!("{GATE_POLICY_FLOOR_TRAILER}: {digest}"),
    ];
    let commit = txn.commit(&argv)?;
    validate_gate_policy_floor_commit(cx, root, &commit)?;
    cx.cache.clear();
    Ok(Some(commit))
}

/// satisfy-gate step 5 (all stages): `commit_gate_policy_floor`, then, when it answers None,
/// `commit_pending_gate_policy_floor`, as `--commit-gate-policy-floor` calls them; the
/// acceptance stage first runs that command's two preflights.
fn policy_floor_commit(ctx: &mut Ctx<'_>) -> S<Done> {
    let stage = ctx.opts.get(STAGE).unwrap_or_default().to_owned();
    let seams = ctx.seams;
    let root = ctx.repo_root.clone();
    let wi = ctx.work_item_id.clone();
    if stage == "acceptance" {
        let item = ctx.work_item();
        let phase = item_get(item, "phase");
        if phase != s("MILESTONE_COMPLETE") {
            return Err(WorkflowError::floor_commit_preflight(
                "work_item_not_complete",
                format!(
                    "{wi} is at phase {}; the floor is committed after the completion commit \
                     (MILESTONE_COMPLETE)",
                    py_repr_value(&phase)
                ),
            )
            .into());
        }
        let mut head_item = Value::Null;
        if head_sha_or_none(seams.git, Some(&root)).is_some() {
            let at_head =
                read_json_at_commit_or_empty(seams.git, &root, "HEAD", DEFAULT_STATE_PATH)?;
            if let Some(found) = at_head
                .get("work_items")
                .and_then(|items| items.get(wi.as_str()))
            {
                head_item = found.clone();
            }
        }
        if !py_eq(&head_item, item) {
            return Err(WorkflowError::floor_commit_preflight(
                "completion_not_committed",
                format!("HEAD does not hold {wi}'s completed copy; commit the completion first (step 4)"),
            )
            .into());
        }
    }
    let now = ctx.now.clone();
    let (commit, recovered) = with_locks(seams.git, seams.temp, &root, None, |txn| {
        let cx = Gp::new(seams.git, seams.cache);
        let commit = commit_floor_locked(txn, cx, &root, &now)?;
        if commit.is_some() {
            return Ok((commit, false));
        }
        let commit = commit_pending_gate_policy_floor(cx, &root)?;
        let recovered = commit.is_some();
        Ok((commit, recovered))
    })?;
    let result = match (&commit, recovered) {
        (None, _) => "nothing_to_commit",
        (Some(_), true) => "recovered",
        (Some(_), false) => "committed",
    };
    Ok(Done {
        result,
        fields: vec![("stage", s(&stage)), ("recovered", Value::Bool(recovered))],
        commit,
    })
}

const PLAN_AND_IMPL: &[&str] = &["plan", "implementation", "post-fix"];

/// Slice A2a's steps.
pub static STEPS: [StepDef; 6] = [
    StepDef {
        noun: "bundle",
        verb: "assert-not-rejected",
        options: &[Opt::any(ITEM)],
        item: true,
        run: bundle_assert_not_rejected,
    },
    StepDef {
        noun: "bundle",
        verb: "generate",
        options: &[
            Opt::any(ITEM),
            Opt::required(STAGE, PLAN_AND_IMPL),
            Opt::any("--base"),
        ],
        item: true,
        run: bundle_generate,
    },
    StepDef {
        noun: "bundle",
        verb: "inputs-context",
        options: &[Opt::any(ITEM), Opt::required(STAGE, PLAN_AND_IMPL)],
        item: true,
        run: bundle_inputs_context,
    },
    StepDef {
        noun: "gate",
        verb: "check",
        options: &[
            Opt::any(ITEM),
            Opt::required(STAGE, &["plan", "implementation"]),
        ],
        item: true,
        run: gate_check,
    },
    StepDef {
        noun: "gate",
        verb: "satisfy",
        options: &[
            Opt::any(ITEM),
            Opt::required(STAGE, &["implementation"]),
            Opt::repeated("--attribution"),
        ],
        item: true,
        run: gate_satisfy,
    },
    StepDef {
        noun: "policy",
        verb: "floor-commit",
        options: &[
            Opt::any(ITEM),
            Opt::required(STAGE, &["plan", "implementation", "acceptance"]),
        ],
        item: true,
        run: policy_floor_commit,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn evaluation() -> Value {
        json!({"policy_digest": "p", "bundle_id": "b", "evidence": {"review_content_id": "c"}})
    }

    fn pending_item() -> Value {
        json!({"phase": "AWAITING_FUNCTIONAL_REVIEW", "state_revision": 2, "technical_approval": {
            "status": "CURRENT", "basis": "POLICY_SATISFIED", "approved_review_content_id": "c",
            "reviewed_bundle_id": "b", "policy_evidence": {"policy_digest": "p"}}})
    }

    #[test]
    fn the_pending_approval_is_recognised_only_when_it_is_this_steps_own() {
        let head = json!({"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "state_revision": 1,
                          "technical_approval": null});
        assert!(pending_own_approval(
            Some(&head),
            &pending_item(),
            &evaluation()
        ));
        for (path, value) in [
            (
                "/technical_approval/policy_evidence/policy_digest",
                json!("other"),
            ),
            ("/technical_approval/reviewed_bundle_id", json!("other")),
            (
                "/technical_approval/approved_review_content_id",
                json!("other"),
            ),
            ("/technical_approval/basis", json!("EXTERNAL_APPROVE")),
            ("/technical_approval/status", json!("STALE")),
            ("/phase", json!("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW")),
        ] {
            let mut item = pending_item();
            *item.pointer_mut(path).unwrap() = value;
            assert!(
                !pending_own_approval(Some(&head), &item, &evaluation()),
                "{path}"
            );
        }
        let mut stray = pending_item();
        stray["functional_review_round"] = json!(7);
        assert!(!pending_own_approval(Some(&head), &stray, &evaluation()));
        assert!(!pending_own_approval(None, &pending_item(), &evaluation()));
    }

    #[test]
    fn the_steps_are_named_once() {
        let mut names: Vec<String> = STEPS.iter().map(StepDef::name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), STEPS.len());
        assert!(STEPS.iter().all(|s| crate::step_cli::is_step_noun(s.noun)));
    }
}
