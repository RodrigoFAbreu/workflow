//! Slice A2b2's step subcommands (`docs/protocol/a2b2.md`): the plan-approval journal
//! transaction. `gate approve --stage plan` and `gate satisfy --stage plan` (the plan stage of
//! slice A2a's `gate satisfy`, which calls [`gate_satisfy_plan`]) run `approve-review.md` steps 0
//! to 7 for the plan stage in one process; `gate evidence` is step 4b's report and `gate
//! takeover` its recovery, resuming at step 6a. Each runs the ported frozen functions in the
//! order the body calls them, as the Python reference step
//! `rust/parity/tools/steps/steps_a2b2.py` does.
//!
//! The transaction holds no lock across its steps: each guarded window takes the plan-approval
//! guard for one call, each lifecycle call takes the lifecycle lock (9) alone, the state file is
//! never written before the commit (the journal pins the post-state; the commit carries it as a
//! whole-file blob pinned in the index) and the state lock is never taken. A failure from step 4d
//! to 6.3a is rolled back (6b) and reported as it is; a failed commit is classified from Git
//! (6a) like every other outcome.

use std::path::Path;

use serde_json::{json, Value};

use crate::constants::{
    DEFAULT_STATE_PATH, PLAN_APPROVAL_GUARD_PATH, PLAN_APPROVAL_JOURNAL_PATH,
    PLAN_APPROVAL_MATERIALIZE_WRITE, PLAN_APPROVAL_OUTCOME_AMBIGUOUS,
    PLAN_APPROVAL_OUTCOME_COMMITTED, PLAN_APPROVAL_OUTCOME_NOT_COMMITTED,
    PLAN_APPROVAL_STAGING_AMEND_RECOVERY, PLAN_APPROVAL_STAGING_FIRST_COMMIT,
    POST_COMMIT_FAILURE_TREE_CONTENT,
};
use crate::errors::WorkflowError;
use crate::fingerprint_git::{loads_value, resolve_plan_stage_metadata};
use crate::fingerprint_io::{assert_bundle_not_rejected, resolve_bundle_dir};
use crate::fingerprint_manifest::compute_bundle_id;
use crate::fingerprint_worktree::compute_review_content_id_plan_stage_for_work_item;
use crate::gate_policy_evidence_git::evaluate_gate;
use crate::gate_policy_history::Gp;
use crate::git::{run_text, GitEnv};
use crate::git_state::{pin_plan_approval_state_blob, verify_staged_plan_approval_state_blob};
use crate::git_transitions as t;
use crate::git_transitions_5b::head_sha_or_none;
use crate::git_transitions_5c::discover_plan_approval_commit;
use crate::git_transitions_5c_claims::rollback_plan_approval_transaction;
use crate::git_transitions_5d::classify_plan_approval_outcome;
use crate::git_transitions_5e_lifecycle::{
    advance_amendment_witness, assert_amendment_resolution_held, release_amendment_resolution,
    reserve_amendment_resolution,
};
use crate::git_transitions_5f::{
    assert_plan_approval_member_set_unchanged, load_pre_amendment_snapshot,
    prove_plan_approval_index_closure, resolve_fresh_plan_approval_members,
    stage_plan_approval_members,
};
use crate::git_transitions_5f_policy::{plan_approval_gate_status, NativeReviewGateStatus};
use crate::git_transitions_5g2::{
    open_plan_approval_journal, verify_plan_approval_commit, JournalArgs,
};
use crate::git_transitions_5h::{
    classify_plan_approval_materialize_target, classify_post_commit_verification_failure,
    plan_approval_state_matches_pre_transaction, plan_approval_takeover_authorization_literal,
    plan_approval_takeover_evidence, take_over_plan_approval_transaction, TakeoverArgs,
};
use crate::ids::SystemIds;
use crate::plan_guard::{
    acquire_plan_approval_guard, plan_approval_guard_release_authorization_literal,
    plan_approval_guarded_mutation, read_plan_approval_journal, release_plan_approval_guard,
    AcquireArgs, GuardedWindow,
};
use crate::policy_records_git::{assert_policy_still_satisfied, build_policy_approval_record};
use crate::pure_state::approval_basis::{resolve_approval_basis, ApprovalBasisInputs};
use crate::pure_state::legacy_items::{build_approval_record, ApprovalArgs};
use crate::pure_state::paths::close_plan_approval_journal;
use crate::pure_state::policy_records::gate_satisfied_by_trailer;
use crate::pyfmt::conv::py_b64decode;
use crate::pyfmt::ops::{py_get, py_subscript};
use crate::pyfmt::os::{py_is_file, py_join, read_text, ReadTextFail};
use crate::pyfmt::{py_repr_list, py_repr_str, py_repr_value, py_str_value, py_truthy, splitlines};
use crate::state_reader::load_json;
use crate::step_a2a::{check_governing_version, feedback_fields};
use crate::step_a2bii::with_evidence;
use crate::step_cli::{refusal, refusal_with, Ctx, Done, Opt, StepDef, StepError};
use crate::step_txn::{commit_argv, with_locks, Txn};
use crate::temp::TempRoot;
use crate::wferr::Error;

type S<T> = Result<T, StepError>;

const ITEM: &str = "--work-item";
const STAGE: &str = "--stage";
const ATTR: &str = "--attribution";
/// approve-review step 4c's fixed `quiescence_authorization` literal.
const QUIESCENCE: &str = "not required at the permanent site: steps 6.2/6c's own fresh whole-file \
compare-and-swap (plan_approval_state_matches_pre_transaction) closes the concurrent-writer race \
the bootstrap's quiescence window instead bridges by convention";
/// approve-review step 4a's interim scope guard.
const BOOTSTRAP_ITEM: &str = "workflow-v2-1-core";
const BOOTSTRAP_PLAN: &str = "docs/ai-workflow/WORKFLOW_V2_PLAN.md";
const BOOTSTRAP_HEADING: &str = "Bootstrap plan-approval procedure";
/// The text of the placeholder a guarded body hands the window for an error that is not a
/// [`WorkflowError`]; the error itself travels beside it.
const CARRIED: &str = "a step error carried through the guarded window";

fn s(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn opt_s(text: Option<&str>) -> Value {
    text.map_or(Value::Null, s)
}

fn journal_path() -> &'static Path {
    Path::new(PLAN_APPROVAL_JOURNAL_PATH)
}

fn guard_path() -> &'static Path {
    Path::new(PLAN_APPROVAL_GUARD_PATH)
}

/// `str(exc)` of a step error, with its class: `"Class: message"`.
fn described(e: &StepError) -> String {
    match e {
        StepError::Raised(e) => format!("{}: {}", e.class_name(), e.message()),
        StepError::Refusal(r) => format!("{}: {}", r.name, r.message),
        StepError::Invalid(m) => format!("invalid_request: {m}"),
    }
}

/// A failure reported as it is: a frozen lifecycle refusal carries its `evidence`.
fn reported(e: StepError) -> StepError {
    match e {
        StepError::Raised(e) => with_evidence(e),
        other => other,
    }
}

/// `with plan_approval_guarded_mutation(repo_root, owner_token=, step=, now=): body()`: the
/// guard, the owner assertion, the body, the progress record, the release on every exit. A body
/// error that is not a frozen class travels beside the window's own error, so a release that
/// fails still replaces it, as the `finally` does.
fn guarded<T>(
    root: &Path,
    temp: &dyn TempRoot,
    token: &str,
    step: &str,
    now: &str,
    body: impl FnOnce() -> S<T>,
) -> S<T> {
    let mut carried: Option<StepError> = None;
    let window = GuardedWindow::new(token, step, now);
    let out = plan_approval_guarded_mutation(root, &window, &SystemIds, temp, |_lease| {
        body().map_err(|e| match e {
            StepError::Raised(Error::Workflow(w)) => w,
            other => {
                carried = Some(other);
                WorkflowError::builtin("RuntimeError", CARRIED)
            }
        })
    });
    match out {
        Ok(v) => Ok(v),
        Err(w) => match carried {
            Some(e) if w.class() == "RuntimeError" && w.message() == CARRIED => Err(e),
            _ => Err(StepError::Raised(Error::Workflow(w))),
        },
    }
}

// ----------------------------------------------------------------------------- steps 0 to 4

fn plan_unreachable(ctx: &Ctx<'_>, status: &Value) -> StepError {
    let cause = py_str_value(&status["cause"]);
    refusal_with(
        "GateNotSatisfiableError",
        format!(
            "{}: the plan_approval gate is not reachable ({cause})",
            ctx.work_item_id
        ),
        Some(cause),
        Some(json!({"cause": status["cause"], "inputs": status["inputs"]})),
    )
}

fn plan_unsatisfied(ctx: &Ctx<'_>, evaluation: &Value) -> StepError {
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
    let code = if mode == &s("automatic") {
        "requirement_unmet"
    } else {
        "human_gate"
    };
    refusal_with(
        "GateNotSatisfiableError",
        format!(
            "{}/plan: the plan_approval gate is not satisfiable by policy (mode {}); unmet: {}. \
             Nothing was written",
            ctx.work_item_id,
            py_repr_value(mode),
            py_repr_list(&unmet)
        ),
        Some(code.into()),
        Some(json!({
            "mode": mode,
            "source": evaluation["source"],
            "policy_digest": evaluation["policy_digest"],
            "requirements": evaluation["requirements"],
        })),
    )
}

/// approve-review steps 0 to 4 for the plan stage (satisfy-gate's replaced points when
/// `policy`): the version branch, the one gate call, the recomputed ids and the first REJECTED
/// refusal, then the basis and the record. Returns the record and the journal's
/// `user_confirmation`.
fn plan_record(ctx: &Ctx<'_>, policy: bool) -> S<(Value, String)> {
    let (git, root, wi, now) = (
        ctx.seams.git,
        &ctx.repo_root,
        ctx.work_item_id.as_str(),
        ctx.now.as_str(),
    );
    check_governing_version(ctx)?;
    let fields = feedback_fields(ctx)?.unwrap_or(Value::Null);
    let status = plan_approval_gate_status(git, ctx.seams.temp, root, &ctx.state, &s(wi))?;
    if !py_truthy(&status["reachable"]) {
        return Err(plan_unreachable(ctx, &status));
    }
    let dir = resolve_bundle_dir(root, wi, Some("plan"))?;
    let (bundle_id, _) = compute_bundle_id(&py_join(root, &dir), None)?;
    let (content_id, projection) =
        compute_review_content_id_plan_stage_for_work_item(git, root, wi, None)?;
    assert_bundle_not_rejected(root, wi)?;
    if policy {
        let cx = Gp::new(git, ctx.seams.cache);
        let seam = NativeReviewGateStatus {
            git,
            temp: ctx.seams.temp,
        };
        let evaluation = evaluate_gate(cx, &seam, root, &ctx.state, &s(wi), &s("plan_approval"))?;
        if evaluation["mode"] != s("automatic") || !py_truthy(&evaluation["satisfiable"]) {
            return Err(plan_unsatisfied(ctx, &evaluation));
        }
        let record = build_policy_approval_record(cx, &seam, root, &ctx.state, wi, "plan", now)?;
        let confirmation = py_str_value(py_subscript(&record, "user_confirmation")?);
        return Ok((record, confirmation));
    }
    let text = ctx
        .opts
        .get("--confirmation")
        .unwrap_or_default()
        .to_owned();
    let basis = resolve_approval_basis(&ApprovalBasisInputs {
        latest_round_status: &fields["status"],
        feedback_bundle_id: &fields["reviewed_bundle_id"],
        current_bundle_id: &s(&bundle_id),
        user_confirmation: &s(&text),
        work_item_id: &s(wi),
        stage: &s("plan"),
        pinned_block: &Value::Bool(false),
    })?;
    let record = build_approval_record(&ApprovalArgs {
        basis: &s(basis),
        stage: &s("plan"),
        user_confirmation: &s(&text),
        now: &s(now),
        reviewed_bundle_id: &s(&bundle_id),
        approved_review_content_id: &s(&content_id),
        review_content_manifest: py_subscript(&projection, "review_content_manifest")?,
        reviewed_content_commit: &Value::Null,
        legacy_evidence: &Value::Null,
        waived_guarantees: &[],
        policy_evidence: &Value::Null,
    })?;
    Ok((record, text))
}

// ----------------------------------------------------------------------------- 4a to 4c

/// Step 4a's interim scope guard: `workflow-v2-1-core`'s own plan approvals go through
/// `/bootstrap-workflow-v2` while its plan still holds the heading.
fn bootstrap_guard(ctx: &Ctx<'_>) -> S<()> {
    if ctx.work_item_id != BOOTSTRAP_ITEM {
        return Ok(());
    }
    let path = py_join(&ctx.repo_root, Path::new(BOOTSTRAP_PLAN));
    if py_is_file(&path) && read_file(&path)?.contains(BOOTSTRAP_HEADING) {
        return Err(refusal(
            "BootstrapPlanApprovalRequired",
            format!(
                "{BOOTSTRAP_ITEM}'s own plan-stage approvals still go through \
                 /bootstrap-workflow-v2's own checklist while {BOOTSTRAP_PLAN} holds the heading \
                 {}. Nothing was written",
                py_repr_str(BOOTSTRAP_HEADING)
            ),
        ));
    }
    Ok(())
}

/// `Path.read_text(encoding="utf-8")`.
fn read_file(path: &Path) -> S<String> {
    read_text(path).map_err(|f| {
        StepError::Raised(match f {
            ReadTextFail::Os(f) => Error::Workflow(f.exception(path)),
            ReadTextFail::Decode(e) => Error::builtin("UnicodeDecodeError", e.to_string()),
        })
    })
}

/// Step 4b: an open journal stops the command, naming what the user needs for the recovery.
fn journal_open_refusal(ctx: &Ctx<'_>, evidence: &Value) -> S<StepError> {
    let journal = &evidence["journal"];
    let owner = py_str_value(py_subscript(journal, "work_item_id")?);
    let progress = &evidence["progress"];
    let mut message = format!(
        "a plan-approval transaction of {} is already open (owner_token {}, outcome {}); nothing \
         was written. ",
        py_repr_str(&owner),
        py_str_value(&evidence["owner_token"]),
        py_str_value(&evidence["outcome"])
    );
    if owner != ctx.work_item_id {
        message.push_str(&format!(
            "It is not {}'s: re-run targeting {}; never take it over under this one",
            py_repr_str(&ctx.work_item_id),
            py_repr_str(&owner)
        ));
    } else {
        message
            .push_str("Recover it with gate evidence, then gate takeover and the user's literal");
    }
    let last_step = if py_truthy(progress) {
        py_get(progress, "step")?.cloned().unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    Ok(refusal_with(
        "PlanApprovalTransactionInProgressError",
        message,
        Some(py_str_value(&evidence["outcome"])),
        Some(json!({
            "journal_work_item_id": owner,
            "owner_token": evidence["owner_token"],
            "outcome": evidence["outcome"],
            "last_step": last_step,
            "guard_held": !evidence["guard"].is_null(),
            "target_matches": owner == ctx.work_item_id,
        })),
    ))
}

/// Step 4c: the second REJECTED refusal, the pre-state and the reconciliation inputs read once,
/// then the journal.
fn open_journal(
    ctx: &Ctx<'_>,
    record: &Value,
    confirmation: &str,
    plan: &crate::fingerprint_git::PlanApprovalCommitPlan,
) -> S<Value> {
    let (git, root, wi) = (ctx.seams.git, &ctx.repo_root, ctx.work_item_id.as_str());
    assert_bundle_not_rejected(root, wi)?;
    let pre_state =
        load_json(&py_join(root, Path::new(DEFAULT_STATE_PATH)))?.unwrap_or(Value::Null);
    let metadata = resolve_plan_stage_metadata(git, root, wi, None)?;
    let post_plan_text = read_file(&py_join(root, Path::new(&metadata.plan_path)))?;
    let registry_text = read_file(&py_join(root, Path::new(&metadata.registry_path)))?;
    let post_registry = crate::pyjson::loads(&registry_text).map_err(Error::from)?;
    let item = py_subscript(py_subscript(&pre_state, "work_items")?, wi)?;
    let history = py_get(item, "amendment_history")?
        .filter(|h| py_truthy(h))
        .cloned()
        .unwrap_or(Value::Array(Vec::new()));
    let mut pre: Option<(String, Value)> = None;
    if let Some(last) = history.as_array().and_then(|h| h.last()) {
        if py_get(last, "resolved_at_plan_revision")?.is_none_or(Value::is_null) {
            pre = Some(load_pre_amendment_snapshot(
                git,
                root,
                &s(wi),
                &s(&metadata.plan_path),
                &s(&metadata.registry_path),
                last,
            )?);
        }
    }
    let removals: Vec<Value> = plan.removal_paths.iter().map(|p| s(p)).collect();
    let args = JournalArgs {
        work_item_id: wi,
        base_commit: py_subscript(ctx.work_item(), "base_commit")?,
        pre_state: &pre_state,
        record,
        approval_now: &ctx.now,
        expected_bundle_id: py_subscript(record, "reviewed_bundle_id")?,
        expected_review_content_id: py_subscript(record, "approved_review_content_id")?,
        applicable_paths: &plan.paths,
        fifth_member_applies: &Value::Bool(plan.artifacts_declaration_path.is_some()),
        fifth_member_sha256: &opt_s(plan.artifacts_declaration_sha256.as_deref()),
        user_confirmation: &s(confirmation),
        quiescence_authorization: &s(QUIESCENCE),
        path: journal_path(),
        pre_registry: pre.as_ref().map(|(_, r)| r),
        pre_plan_text: pre.as_ref().map(|(t, _)| t.as_str()),
        post_registry: Some(&post_registry),
        post_plan_text: Some(&post_plan_text),
        removal_paths: &removals,
    };
    Ok(open_plan_approval_journal(
        git,
        &SystemIds,
        ctx.seams.temp,
        root,
        &args,
    )?)
}

// ----------------------------------------------------------------------------- 5 to 6.4

/// 6.2's compare-and-swap and pin (also 6a1's re-run).
fn pin_state(ctx: &Ctx<'_>, journal: &Value) -> S<()> {
    let (git, root) = (ctx.seams.git, &ctx.repo_root);
    if !plan_approval_state_matches_pre_transaction(
        root,
        py_subscript(journal, "pre_procedure_state_sha256")?,
        Path::new(DEFAULT_STATE_PATH),
    )? {
        return Err(refusal(
            "PlanApprovalStateStale",
            format!(
                "{}: {DEFAULT_STATE_PATH} changed since the plan-approval transaction opened; the \
                 transaction is rolled back and must be retried fresh",
                ctx.work_item_id
            ),
        ));
    }
    let bytes = py_b64decode(py_subscript(journal, "expected_post_state_b64")?)?;
    pin_plan_approval_state_blob(git, root, &bytes, DEFAULT_STATE_PATH)?;
    verify_staged_plan_approval_state_blob(
        git,
        root,
        &py_str_value(py_subscript(journal, "expected_post_state_sha256")?),
        DEFAULT_STATE_PATH,
    )?;
    Ok(())
}

/// `assert_policy_still_satisfied(repo_root, <the freshly read state>, wi, "plan", record)`.
fn still_satisfied(ctx: &Ctx<'_>, record: &Value) -> S<()> {
    let root = &ctx.repo_root;
    let state = load_json(&py_join(root, Path::new(DEFAULT_STATE_PATH)))?.unwrap_or(Value::Null);
    let seam = NativeReviewGateStatus {
        git: ctx.seams.git,
        temp: ctx.seams.temp,
    };
    let cx = Gp::new(ctx.seams.git, ctx.seams.cache);
    assert_policy_still_satisfied(cx, &seam, root, &state, &ctx.work_item_id, "plan", record)?;
    Ok(())
}

fn trailers_of(ctx: &Ctx<'_>, journal: &Value, record: &Value, policy: bool) -> S<Vec<String>> {
    let mut trailers = vec![
        format!(
            "Workflow-Plan-Approval: {}",
            py_str_value(py_subscript(journal, "expected_review_content_id")?)
        ),
        format!("Workflow-Work-Item: {}", ctx.work_item_id),
    ];
    if policy {
        trailers.push(format!(
            "Workflow-Gate-Satisfied-By: {}",
            gate_satisfied_by_trailer(record)?
        ));
    }
    Ok(trailers)
}

/// Steps 5 to 6.3a, each failure rolled back (6b) and reported as it is; then 6.4, whose failure
/// is left to 6a's classification. Returns the 6.4 failure, if any.
fn first_commit(
    ctx: &Ctx<'_>,
    txn: &mut Txn<'_>,
    journal: &Value,
    token: &str,
    record: &Value,
    policy: bool,
) -> S<Option<StepError>> {
    let (git, root, now, temp) = (
        ctx.seams.git,
        &ctx.repo_root,
        ctx.now.as_str(),
        ctx.seams.temp,
    );
    let staged = (|| -> S<()> {
        guarded(root, temp, token, "step-5-stage-and-pin", now, || {
            assert_plan_approval_member_set_unchanged(git, root, journal, DEFAULT_STATE_PATH)?;
            stage_plan_approval_members(
                git,
                root,
                journal,
                PLAN_APPROVAL_STAGING_FIRST_COMMIT,
                None,
            )?;
            Ok(())
        })?;
        guarded(root, temp, token, "step-6.1b-state-pin", now, || {
            if policy {
                still_satisfied(ctx, record)?;
            }
            pin_state(ctx, journal)
        })?;
        t::assert_staged_path_set_within(git, root, py_subscript(journal, "applicable_paths")?)?;
        prove_plan_approval_index_closure(git, root, journal)?;
        Ok(())
    })();
    if let Err(e) = staged {
        return Err(rollback_and_raise(ctx, token, e));
    }
    let verb = if policy { "satisfy" } else { "approve" };
    let subject = format!("chore(workflow): gate {verb} {}", ctx.work_item_id);
    let argv = commit_argv(
        &subject,
        &ctx.opts.all(ATTR),
        &trailers_of(ctx, journal, record, policy)?,
    );
    let committed = guarded(root, temp, token, "step-6.5-commit", now, || {
        if policy {
            still_satisfied(ctx, record)?;
        }
        txn.commit(&argv)?;
        Ok(())
    });
    Ok(committed.err())
}

// ----------------------------------------------------------------------------- 6a to 6d

/// 6b: the journal's tokens first, then the guarded rollback, then the release.
fn rollback(ctx: &Ctx<'_>, token: &str) -> S<()> {
    let (git, root, now, temp) = (
        ctx.seams.git,
        &ctx.repo_root,
        ctx.now.as_str(),
        ctx.seams.temp,
    );
    let journal = read_plan_approval_journal(root, journal_path())?.unwrap_or(Value::Null);
    let mut tokens = vec![py_subscript(&journal, "owner_token")?.clone()];
    if let Value::Array(previous) = py_subscript(&journal, "previous_owner_tokens")? {
        tokens.extend(previous.iter().cloned());
    }
    let lease = acquire_plan_approval_guard(
        root,
        &AcquireArgs::new(token, "rollback-index-reset", now),
        &SystemIds,
        temp,
    )?;
    let rolled = rollback_plan_approval_transaction(
        git,
        root,
        token,
        Path::new(DEFAULT_STATE_PATH),
        journal_path(),
    );
    release_plan_approval_guard(root, &lease, guard_path())?;
    rolled?;
    release_amendment_resolution(git, temp, root, &ctx.work_item_id, &Value::Array(tokens))?;
    Ok(())
}

/// 6b on a failure from 4d to 6.4, then the original failure (a failed rollback is reported
/// instead: the journal stays).
fn rollback_and_raise(ctx: &Ctx<'_>, token: &str, failure: StepError) -> StepError {
    match rollback(ctx, token) {
        Err(failed) => reported(failed),
        Ok(()) => reported(failure),
    }
}

fn ambiguous(ctx: &Ctx<'_>, journal: &Value, failure: Option<&StepError>) -> S<StepError> {
    let (git, root) = (ctx.seams.git, &ctx.repo_root);
    let head = head_sha_or_none(git, Some(root));
    let found = match discover_plan_approval_commit(
        git,
        root,
        py_subscript(journal, "work_item_id")?,
        py_subscript(journal, "expected_review_content_id")?,
        &py_str_value(py_subscript(journal, "base_commit")?),
        "HEAD",
    ) {
        Ok(c) => opt_s(c.as_deref()),
        Err(e) => s(&format!("{}: {}", e.class_name(), e.message())),
    };
    Ok(refusal_with(
        "PlanApprovalOutcomeAmbiguous",
        format!(
            "{}: the plan-approval outcome is AMBIGUOUS; nothing is guessed, rolled back or \
             completed, and the journal stays open for a person",
            py_str_value(py_subscript(journal, "work_item_id")?)
        ),
        Some(PLAN_APPROVAL_OUTCOME_AMBIGUOUS.into()),
        Some(json!({
            "pre_procedure_head": py_subscript(journal, "pre_procedure_head")?,
            "base_commit": py_subscript(journal, "base_commit")?,
            "expected_review_content_id": py_subscript(journal, "expected_review_content_id")?,
            "head": head,
            "approval_commit": found,
            "failure": failure.map(described),
        })),
    ))
}

/// 6a1: the held check, the re-staging and pin, the amend, the verification once more.
fn amend_recovery(ctx: &Ctx<'_>, txn: &mut Txn<'_>, journal: &Value, token: &str) -> S<String> {
    let (git, root, now, temp) = (
        ctx.seams.git,
        &ctx.repo_root,
        ctx.now.as_str(),
        ctx.seams.temp,
    );
    let proof = assert_amendment_resolution_held(git, root, &s(&ctx.work_item_id), journal)
        .map_err(with_evidence)?;
    guarded(root, temp, token, "step-7b-amend-stage", now, || {
        stage_plan_approval_members(
            git,
            root,
            journal,
            PLAN_APPROVAL_STAGING_AMEND_RECOVERY,
            Some(&proof),
        )?;
        pin_state(ctx, journal)
    })?;
    let argv: Vec<String> = ["git", "commit", "--amend", "--no-edit", "-q"]
        .iter()
        .map(|a| (*a).to_owned())
        .collect();
    guarded(root, temp, token, "step-7d-amend-commit", now, || {
        txn.commit(&argv)?;
        Ok(())
    })?;
    let commit = t::head_sha(git, root)?;
    let cx = Gp::new(git, ctx.seams.cache);
    verify_plan_approval_commit(cx, root, journal, &commit, DEFAULT_STATE_PATH)?;
    Ok(commit)
}

/// 6c: the target-scoped classification, then the write behind a fresh compare-and-swap.
fn materialize(ctx: &Ctx<'_>, journal: &Value, token: &str, commit: &str) -> S<&'static str> {
    let (git, root, now, temp) = (
        ctx.seams.git,
        &ctx.repo_root,
        ctx.now.as_str(),
        ctx.seams.temp,
    );
    let wi = ctx.work_item_id.as_str();
    guarded(root, temp, token, "step-8b-materialize", now, || {
        let pre = loads_value(&py_b64decode(py_subscript(
            journal,
            "pre_procedure_state_b64",
        )?)?)?;
        let post = loads_value(&py_b64decode(py_subscript(
            journal,
            "expected_post_state_b64",
        )?)?)?;
        let target = classify_plan_approval_materialize_target(
            root,
            &s(wi),
            &pre,
            &post,
            Path::new(DEFAULT_STATE_PATH),
        )?;
        if target == PLAN_APPROVAL_MATERIALIZE_WRITE {
            if !plan_approval_state_matches_pre_transaction(
                root,
                py_subscript(journal, "pre_procedure_state_sha256")?,
                Path::new(DEFAULT_STATE_PATH),
            )? {
                return Err(refusal_with(
                    "PlanApprovalMaterializeDeferred",
                    format!(
                        "{wi}: the approval commit landed at {commit}, but {DEFAULT_STATE_PATH} \
                         changed since the transaction opened, so it is not overwritten; the \
                         journal stays open. Re-run gate takeover to retry, or apply {wi}'s entry \
                         from the commit by hand first"
                    ),
                    Some(target.into()),
                    Some(json!({"commit": commit})),
                ));
            }
            t::materialize_plan_approval_state(
                git,
                temp,
                root,
                commit,
                &py_str_value(py_subscript(journal, "expected_post_state_sha256")?),
                DEFAULT_STATE_PATH,
            )?;
        }
        Ok(target)
    })
}

/// 6d's confirmation: the staged paths, and the members that are not clean.
fn leftover(ctx: &Ctx<'_>, journal: &Value) -> S<Value> {
    let (git, root) = (ctx.seams.git, &ctx.repo_root);
    let staged = run_text(
        git,
        &["git", "diff", "--name-only", "--cached", "HEAD"],
        root,
        GitEnv::Inherit,
    )?;
    let mut argv: Vec<String> = ["git", "--literal-pathspecs", "status", "--porcelain", "--"]
        .iter()
        .map(|a| (*a).to_owned())
        .collect();
    for p in py_subscript(journal, "applicable_paths")?
        .as_array()
        .into_iter()
        .flatten()
    {
        argv.push(py_str_value(p));
    }
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let members = run_text(git, &refs, root, GitEnv::Inherit)?;
    let lines = |text: &str| Value::Array(splitlines(text, false).into_iter().map(s).collect());
    Ok(json!({"staged": lines(&staged), "members": lines(&members)}))
}

/// What 6a and the branches after it end in.
enum Completed {
    RolledBack(Vec<(&'static str, Value)>),
    Done(Option<String>, Vec<(&'static str, Value)>),
}

/// 6a, then 6a1, 6b, 6c, 6c1 and 6d as the outcome says.
fn complete(
    ctx: &Ctx<'_>,
    txn: &mut Txn<'_>,
    journal: &Value,
    token: &str,
    failure: Option<StepError>,
    resumed: bool,
) -> S<Completed> {
    let (git, root, wi) = (ctx.seams.git, &ctx.repo_root, ctx.work_item_id.as_str());
    let outcome = classify_plan_approval_outcome(git, root, journal)?;
    if outcome == PLAN_APPROVAL_OUTCOME_NOT_COMMITTED {
        if let Some(failure) = failure {
            return Err(rollback_and_raise(ctx, token, failure));
        }
        rollback(ctx, token).map_err(reported)?;
        return Ok(Completed::RolledBack(vec![
            ("stage", s("plan")),
            ("outcome", s(outcome)),
            ("resumed", Value::Bool(resumed)),
        ]));
    }
    if outcome != PLAN_APPROVAL_OUTCOME_COMMITTED {
        return Err(ambiguous(ctx, journal, failure.as_ref())?);
    }
    let found = discover_plan_approval_commit(
        git,
        root,
        &s(wi),
        py_subscript(journal, "expected_review_content_id")?,
        &py_str_value(py_subscript(journal, "base_commit")?),
        "HEAD",
    )?;
    // Python carries `None` here; the git argument it would format is "None".
    let mut commit = found;
    let named = |c: &Option<String>| c.clone().unwrap_or_else(|| "None".to_owned());
    let mut amended = false;
    let cx = Gp::new(git, ctx.seams.cache);
    if let Err(e) =
        verify_plan_approval_commit(cx, root, journal, &named(&commit), DEFAULT_STATE_PATH)
    {
        if classify_post_commit_verification_failure(&e) != POST_COMMIT_FAILURE_TREE_CONTENT {
            return Err(StepError::Raised(e));
        }
        commit = Some(amend_recovery(ctx, txn, journal, token)?);
        amended = true;
    }
    let target = materialize(ctx, journal, token, &named(&commit))?;
    advance_amendment_witness(
        git,
        ctx.seams.temp,
        root,
        &s(wi),
        Some(journal),
        commit.as_deref(),
    )
    .map_err(with_evidence)?;
    guarded(
        root,
        ctx.seams.temp,
        token,
        "step-8a-close-journal",
        &ctx.now,
        || Ok(close_plan_approval_journal(root, journal_path())?),
    )?;
    let post = loads_value(&py_b64decode(py_subscript(
        journal,
        "expected_post_state_b64",
    )?)?)?;
    let item = py_subscript(py_subscript(&post, "work_items")?, wi)?.clone();
    let approval = py_subscript(&item, "plan_approval")?.clone();
    let history = py_get(&item, "amendment_history")?
        .cloned()
        .unwrap_or(Value::Null);
    let reconciliation = match history.as_array().and_then(|h| h.last()) {
        Some(last) if py_truthy(&history) => py_get(last, "reconciliation_outcome")?
            .cloned()
            .unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let fields = vec![
        ("stage", s("plan")),
        ("outcome", s(outcome)),
        ("phase", py_subscript(&item, "phase")?.clone()),
        ("basis", py_subscript(&approval, "basis")?.clone()),
        ("record", approval.clone()),
        (
            "review_content_id",
            py_subscript(journal, "expected_review_content_id")?.clone(),
        ),
        (
            "bundle_id",
            py_subscript(journal, "expected_bundle_id")?.clone(),
        ),
        ("reconciliation_outcome", reconciliation),
        ("approval_commit", commit.as_deref().map_or(Value::Null, s)),
        ("materialize", s(target)),
        ("amended", Value::Bool(amended)),
        ("resumed", Value::Bool(resumed)),
        ("journal_closed", Value::Bool(true)),
        ("leftover", leftover(ctx, journal)?),
    ];
    Ok(Completed::Done(commit, fields))
}

// ----------------------------------------------------------------------------- the steps

/// approve-review plan, steps 0 to 7, in one process (satisfy-gate's plan stage when `policy`).
fn plan_transaction(ctx: &mut Ctx<'_>, policy: bool) -> S<Done> {
    let seams = ctx.seams;
    let root = ctx.repo_root.clone();
    let ctx: &Ctx<'_> = ctx;
    with_locks(seams.git, seams.temp, &root, None, |txn| {
        let (git, wi) = (seams.git, ctx.work_item_id.as_str());
        let (record, confirmation) = plan_record(ctx, policy)?;
        bootstrap_guard(ctx)?;
        let plan = resolve_fresh_plan_approval_members(git, &root, &s(wi), DEFAULT_STATE_PATH)?;
        let evidence = plan_approval_takeover_evidence(git, &root, journal_path(), guard_path())?;
        if !evidence["journal"].is_null() {
            return Err(journal_open_refusal(ctx, &evidence)?);
        }
        let journal = open_journal(ctx, &record, &confirmation, &plan)?;
        let token = py_str_value(py_subscript(&journal, "owner_token")?);
        if let Err(e) =
            reserve_amendment_resolution(git, seams.temp, &root, &s(wi), &journal, &ctx.now)
        {
            return Err(rollback_and_raise(ctx, &token, StepError::Raised(e)));
        }
        let failure = first_commit(ctx, txn, &journal, &token, &record, policy)?;
        Ok(
            match complete(ctx, txn, &journal, &token, failure, false)? {
                Completed::RolledBack(fields) => Done {
                    result: "rolled_back",
                    fields,
                    commit: None,
                },
                Completed::Done(commit, fields) => Done {
                    result: if policy { "satisfied" } else { "approved" },
                    fields,
                    commit,
                },
            },
        )
    })
}

fn gate_approve(ctx: &mut Ctx<'_>) -> S<Done> {
    if ctx.opts.get(STAGE) == Some("implementation") {
        return crate::step_a2d::gate_approve(ctx); // slice A2d
    }
    plan_transaction(ctx, false)
}

/// `gate satisfy --stage plan` (slice A2a's step, its plan stage).
pub(crate) fn gate_satisfy_plan(ctx: &mut Ctx<'_>) -> S<Done> {
    plan_transaction(ctx, true)
}

/// approve-review 4b's report, read-only: the open journal's evidence and the two literals the
/// user would supply (for display only).
fn gate_evidence(ctx: &mut Ctx<'_>) -> S<Done> {
    let evidence = plan_approval_takeover_evidence(
        ctx.seams.git,
        &ctx.repo_root,
        journal_path(),
        guard_path(),
    )?;
    let journal = &evidence["journal"];
    if journal.is_null() {
        return Ok(Done {
            result: "no_transaction",
            fields: vec![("journal", Value::Null)],
            commit: None,
        });
    }
    let guard = &evidence["guard"];
    let owner = py_subscript(journal, "work_item_id")?;
    let release = if guard.is_null() {
        Value::Null
    } else {
        s(&plan_approval_guard_release_authorization_literal(guard)?)
    };
    Ok(Done {
        result: "open",
        fields: vec![
            ("journal_work_item_id", owner.clone()),
            (
                "target_matches",
                Value::Bool(owner == &s(&ctx.work_item_id)),
            ),
            ("owner_token", evidence["owner_token"].clone()),
            ("outcome", evidence["outcome"].clone()),
            ("progress", evidence["progress"].clone()),
            ("guard", guard.clone()),
            (
                "takeover_count",
                py_subscript(journal, "takeover_count")?.clone(),
            ),
            (
                "takeover_literal",
                s(&plan_approval_takeover_authorization_literal(&evidence)?),
            ),
            ("guard_release_literal", release),
        ],
        commit: None,
    })
}

/// approve-review 4b's recovery: the takeover with the user's literal (and the guard-release
/// literal when a guard is held), then 6a onward with the fresh token.
fn gate_takeover(ctx: &mut Ctx<'_>) -> S<Done> {
    let seams = ctx.seams;
    let root = ctx.repo_root.clone();
    let ctx: &Ctx<'_> = ctx;
    with_locks(seams.git, seams.temp, &root, None, |txn| {
        let authorization = s(ctx.opts.get("--authorization").unwrap_or_default());
        let release = opt_s(ctx.opts.get("--guard-release"));
        let token = take_over_plan_approval_transaction(
            seams.git,
            &SystemIds,
            seams.temp,
            &root,
            &TakeoverArgs {
                work_item_id: &ctx.work_item_id,
                now: &ctx.now,
                user_authorization: &authorization,
                evidence: None,
                guard_release_authorization: &release,
                journal_path: journal_path(),
                guard_path: guard_path(),
            },
        )?;
        let journal = read_plan_approval_journal(&root, journal_path())?.unwrap_or(Value::Null);
        Ok(match complete(ctx, txn, &journal, &token, None, true)? {
            Completed::RolledBack(fields) => Done {
                result: "rolled_back",
                fields,
                commit: None,
            },
            Completed::Done(commit, fields) => {
                let amended = fields
                    .iter()
                    .any(|(k, v)| *k == "amended" && v == &Value::Bool(true));
                Done {
                    result: "completed",
                    fields,
                    commit: if amended { commit } else { None },
                }
            }
        })
    })
}

/// Slice A2b2's steps (its `gate satisfy --stage plan` is slice A2a's step).
pub static STEPS: [StepDef; 3] = [
    StepDef {
        noun: "gate",
        verb: "approve",
        options: &[
            Opt::required_any(ITEM),
            Opt::required(STAGE, &["plan", "implementation"]),
            Opt::required_any("--confirmation"),
            Opt::repeated(ATTR),
        ],
        item: true,
        run: gate_approve,
    },
    StepDef {
        noun: "gate",
        verb: "evidence",
        options: &[Opt::any(ITEM)],
        item: true,
        run: gate_evidence,
    },
    StepDef {
        noun: "gate",
        verb: "takeover",
        options: &[
            Opt::required_any(ITEM),
            Opt::required_any("--authorization"),
            Opt::any("--guard-release"),
        ],
        item: true,
        run: gate_takeover,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FixedClock;
    use crate::gate_policy_history::GpCache;
    use crate::git::{GitError, SystemGit};
    use crate::step_cli::{Opts, StepSeams};
    use crate::temp::SystemTempRoot;
    use crate::testdir::TestDir;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn the_steps_are_named_once_and_take_the_user_literal() {
        assert!(STEPS.iter().all(|s| crate::step_cli::is_step_noun(s.noun)));
        for verb in ["approve", "takeover"] {
            let step = STEPS.iter().find(|s| s.verb == verb).unwrap();
            assert!(step.options.iter().any(|o| o.name == ITEM && o.required));
        }
        // `gate satisfy` records no person's decision: it is slice A2a's step, with no literal
        let satisfy = crate::step_a2a::STEPS
            .iter()
            .find(|s| s.noun == "gate" && s.verb == "satisfy")
            .unwrap();
        assert!(!satisfy.options.iter().any(|o| o.name == "--confirmation"));
    }

    /// A directory holding an open journal owned by `TOKEN` (the fields the owner check reads).
    fn with_journal(tag: &str) -> TestDir {
        let dir = TestDir::new(tag);
        let runtime = dir.join(".ai-review/runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        let mut journal = serde_json::Map::new();
        for f in [
            "quiescence_authorization",
            "stage",
            "repo_root",
            "git_common_dir",
            "worktree_root",
            "pre_procedure_head",
            "pre_procedure_state_b64",
            "pre_procedure_state_sha256",
            "base_commit",
            "expected_bundle_id",
            "expected_review_content_id",
            "user_confirmation",
            "approval_now",
            "expected_post_state_b64",
            "expected_post_state_sha256",
            "created_at",
        ] {
            journal.insert(f.into(), s("x"));
        }
        let extra = json!({"schema_version": 3, "owner_token": TOKEN, "work_item_id": "wi",
            "applicable_paths": [], "removal_paths": [], "fifth_member_applies": false,
            "takeover_count": 0, "previous_owner_tokens": []});
        journal.extend(extra.as_object().unwrap().clone());
        std::fs::write(
            runtime.join("PLAN_APPROVAL_JOURNAL.json"),
            serde_json::to_string(&Value::Object(journal)).unwrap(),
        )
        .unwrap();
        dir
    }

    /// The window hands back the body's own error whatever its kind, advances the progress
    /// record only on success, and releases the guard on every exit.
    #[test]
    fn a_guarded_window_carries_every_body_error_and_releases_the_guard() {
        let dir = with_journal("a2b2-guarded");
        let temp = SystemTempRoot;
        let refused = guarded(
            &dir,
            &temp,
            TOKEN,
            "step-5-stage-and-pin",
            "t",
            || -> S<()> { Err(refusal("PlanApprovalStateStale", "stale")) },
        );
        assert!(
            matches!(refused, Err(StepError::Refusal(r)) if r.name == "PlanApprovalStateStale")
        );
        let git_error = guarded(
            &dir,
            &temp,
            TOKEN,
            "step-5-stage-and-pin",
            "t",
            || -> S<()> {
                Err(StepError::Raised(Error::Git(GitError::Runtime(
                    "boom".into(),
                ))))
            },
        );
        assert!(matches!(git_error, Err(StepError::Raised(Error::Git(_)))));
        let frozen = guarded(
            &dir,
            &temp,
            TOKEN,
            "step-5-stage-and-pin",
            "t",
            || -> S<()> {
                Err(StepError::Raised(Error::workflow(
                    "StagedBlobMismatchError",
                    "m",
                )))
            },
        );
        assert!(
            matches!(frozen, Err(StepError::Raised(e)) if e.class_name() == "StagedBlobMismatchError")
        );
        let runtime = dir.join(".ai-review/runtime");
        assert!(!runtime.join("PLAN_APPROVAL_MUTATION.lease").exists());
        assert!(!runtime
            .join(format!("PLAN_APPROVAL_OWNER.{TOKEN}.json"))
            .exists());
        let done = guarded(&dir, &temp, TOKEN, "step-5-stage-and-pin", "t", || Ok(7));
        assert_eq!(done.ok(), Some(7));
        assert!(runtime
            .join(format!("PLAN_APPROVAL_OWNER.{TOKEN}.json"))
            .exists());
        // another owner's window refuses before the body runs
        let other = guarded(
            &dir,
            &temp,
            &"f".repeat(32),
            "step-5-stage-and-pin",
            "t",
            || -> S<()> { panic!("the body must not run") },
        );
        assert!(
            matches!(other, Err(StepError::Raised(e)) if e.class_name() == "PlanApprovalOwnershipError")
        );
    }

    fn ctx_for<'a>(seams: &'a StepSeams<'a>, root: &Path, wi: &str) -> Ctx<'a> {
        Ctx {
            seams,
            repo_root: root.to_path_buf(),
            now: "t".into(),
            opts: Opts::default(),
            state: Value::Null,
            work_item_id: wi.into(),
            work_item_source: "argument",
            acceptance_forge: None,
        }
    }

    /// Step 4a's interim scope guard, which no lifecycle fixture reaches (the item would have to be
    /// `workflow-v2-1-core` with a reachable plan gate): it stops that item only, and only while
    /// its plan still holds the heading.
    #[test]
    fn the_bootstrap_guard_stops_only_workflow_v2_1_core_while_the_heading_stands() {
        let dir = TestDir::new("a2b2-bootstrap");
        let git = SystemGit::default();
        let cache = GpCache::new();
        let seams = StepSeams {
            git: &git,
            temp: &SystemTempRoot,
            clock: &FixedClock(0),
            cache: &cache,
        };
        let plan = dir.join(BOOTSTRAP_PLAN);
        std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
        std::fs::write(&plan, "# Plan\n\n## Bootstrap plan-approval procedure\n").unwrap();
        assert!(bootstrap_guard(&ctx_for(&seams, &dir, "wi")).is_ok());
        let stopped = bootstrap_guard(&ctx_for(&seams, &dir, BOOTSTRAP_ITEM));
        assert!(
            matches!(stopped, Err(StepError::Refusal(r)) if r.name == "BootstrapPlanApprovalRequired")
        );
        std::fs::write(&plan, "# Plan\n").unwrap();
        assert!(bootstrap_guard(&ctx_for(&seams, &dir, BOOTSTRAP_ITEM)).is_ok());
        std::fs::remove_file(&plan).unwrap();
        assert!(bootstrap_guard(&ctx_for(&seams, &dir, BOOTSTRAP_ITEM)).is_ok());
    }
}
