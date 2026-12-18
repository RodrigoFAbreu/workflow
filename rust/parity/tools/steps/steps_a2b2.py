"""Slice A2b2's reference steps: the plan-approval journal transaction, `gate approve --stage
plan`, `gate satisfy --stage plan` (the plan stage of slice A2a's `gate satisfy`), `gate evidence`
and `gate takeover`.

Each is composed of the frozen functions of `scripts/` in the order `approve-review.md` calls them
(steps 0 to 4, then the plan stage's 4a to 6d and 7; 4b's recovery for the takeover), with
`satisfy-gate.md`'s replaced points for the policy path (its step 1 evaluation, the record of
`build_policy_approval_record`, `assert_policy_still_satisfied` inside the 6.2 window before the
compare-and-swap and inside the 6.4 window before the commit, the third trailer). Nothing here
reimplements a frozen check; the glue sequences the calls, reads results and names the stops the
body names in prose.
"""
import base64
import json
from pathlib import Path

import workflow_fingerprint as fp
import workflow_gate_policy as gp
import workflow_state as ws

from step import Opt, Refusal, Step
from steps_a2a import check_governing_version, commit_message_argv, feedback_fields
from steps_a2bii import with_evidence

ITEM = "--work-item"
STAGE = "--stage"
STATE = Path("docs/ai-workflow/WORKFLOW_STATE.json")
#: approve-review step 4c's fixed `quiescence_authorization` literal.
QUIESCENCE = ("not required at the permanent site: steps 6.2/6c's own fresh whole-file compare-and-swap "
              "(plan_approval_state_matches_pre_transaction) closes the concurrent-writer race the "
              "bootstrap's quiescence window instead bridges by convention")
#: approve-review step 4a's interim scope guard.
BOOTSTRAP_ITEM = "workflow-v2-1-core"
BOOTSTRAP_PLAN = "docs/ai-workflow/WORKFLOW_V2_PLAN.md"
BOOTSTRAP_HEADING = "Bootstrap plan-approval procedure"


# --------------------------------------------------------------------------- steps 0 to 4


def plan_unreachable(ctx, status):
    cause = status["cause"]
    return Refusal("GateNotSatisfiableError",
                   f"{ctx.work_item_id}: the plan_approval gate is not reachable ({cause})", code=cause,
                   evidence={"cause": cause, "inputs": status["inputs"]})


def plan_unsatisfied(ctx, evaluation):
    unmet = [f"{r['id']}: {r['detail']}" for r in evaluation["requirements"] if not r["met"]]
    mode = evaluation["mode"]
    return Refusal(
        "GateNotSatisfiableError",
        f"{ctx.work_item_id}/plan: the plan_approval gate is not satisfiable by policy "
        f"(mode {mode!r}); unmet: {unmet}. Nothing was written",
        code="human_gate" if mode != "automatic" else "requirement_unmet",
        evidence={"mode": mode, "source": evaluation["source"], "policy_digest": evaluation["policy_digest"],
                  "requirements": evaluation["requirements"]})


def plan_record(ctx, policy):
    """approve-review steps 0 to 4 for the plan stage (satisfy-gate's replaced points when
    `policy`): the version branch, the one gate call, the recomputed ids and the first REJECTED
    refusal, then the basis and the record."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    check_governing_version(ctx)
    fields = feedback_fields(ctx)
    status = ws.plan_approval_gate_status(repo_root, ctx.state, wi)
    if not status["reachable"]:
        raise plan_unreachable(ctx, status)
    bundle_dir = fp.resolve_bundle_dir(repo_root, wi, stage="plan")
    bundle_id, _ = fp.compute_bundle_id(repo_root / bundle_dir)
    content_id, projection = fp.compute_review_content_id_plan_stage_for_work_item(repo_root, wi)
    fp.assert_bundle_not_rejected(repo_root, wi)
    if policy:
        evaluation = gp.evaluate_gate(repo_root, ctx.state, wi, "plan_approval")
        if evaluation["mode"] != "automatic" or not evaluation["satisfiable"]:
            raise plan_unsatisfied(ctx, evaluation)
        record = ws.build_policy_approval_record(repo_root, ctx.state, wi, "plan", now=now)
        return record, record["user_confirmation"]
    text = ctx.opts["--confirmation"]
    basis = ws.resolve_approval_basis(
        latest_round_status=fields["status"], feedback_bundle_id=fields["reviewed_bundle_id"],
        current_bundle_id=bundle_id, user_confirmation=text, work_item_id=wi, stage="plan")
    record = ws.build_approval_record(
        basis=basis, stage="plan", user_confirmation=text, now=now, reviewed_bundle_id=bundle_id,
        approved_review_content_id=content_id, review_content_manifest=projection["review_content_manifest"])
    return record, text


# --------------------------------------------------------------------------- 4a to 4d


def bootstrap_guard(ctx):
    """Step 4a's interim scope guard: `workflow-v2-1-core`'s own plan approvals go through
    `/bootstrap-workflow-v2` while its plan still holds the heading."""
    if ctx.work_item_id != BOOTSTRAP_ITEM:
        return
    path = ctx.repo_root / BOOTSTRAP_PLAN
    if path.is_file() and BOOTSTRAP_HEADING in path.read_text(encoding="utf-8"):
        raise Refusal("BootstrapPlanApprovalRequired",
                      f"{BOOTSTRAP_ITEM}'s own plan-stage approvals still go through /bootstrap-workflow-v2's own "
                      f"checklist while {BOOTSTRAP_PLAN} holds the heading {BOOTSTRAP_HEADING!r}. Nothing was written")


def journal_open_refusal(ctx, evidence):
    """Step 4b: an open journal stops the command, naming what the user needs for the recovery."""
    journal = evidence["journal"]
    owner = journal["work_item_id"]
    progress = evidence["progress"]
    guard = evidence["guard"]
    message = (f"a plan-approval transaction of {owner!r} is already open (owner_token "
               f"{evidence['owner_token']}, outcome {evidence['outcome']}); nothing was written. ")
    if owner != ctx.work_item_id:
        message += f"It is not {ctx.work_item_id!r}'s: re-run targeting {owner!r}; never take it over under this one"
    else:
        message += "Recover it with gate evidence, then gate takeover and the user's literal"
    return Refusal("PlanApprovalTransactionInProgressError", message, code=evidence["outcome"],
                   evidence={"journal_work_item_id": owner, "owner_token": evidence["owner_token"],
                             "outcome": evidence["outcome"],
                             "last_step": progress.get("step") if progress else None,
                             "guard_held": guard is not None, "target_matches": owner == ctx.work_item_id})


def open_journal(ctx, record, confirmation, plan, bundle_id, content_id):
    """Step 4c: the second REJECTED refusal, the pre-state and the reconciliation inputs read once,
    then the journal."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    fp.assert_bundle_not_rejected(repo_root, wi)
    pre_state = ws._load_json(repo_root / STATE)
    metadata = fp.resolve_plan_stage_metadata(repo_root, wi)
    post_plan_text = (repo_root / metadata.plan_path).read_text(encoding="utf-8")
    post_registry = json.loads((repo_root / metadata.registry_path).read_text(encoding="utf-8"))
    pre_plan_text = pre_registry = None
    history = pre_state["work_items"][wi].get("amendment_history") or []
    if history and history[-1].get("resolved_at_plan_revision") is None:
        pre_plan_text, pre_registry = ws.load_pre_amendment_snapshot(
            repo_root, wi, metadata.plan_path, metadata.registry_path, history[-1])
    journal = ws.open_plan_approval_journal(
        repo_root, work_item_id=wi, base_commit=ctx.work_item["base_commit"], pre_state=pre_state,
        record=record, approval_now=now, expected_bundle_id=bundle_id, expected_review_content_id=content_id,
        applicable_paths=plan.paths, removal_paths=plan.removal_paths,
        fifth_member_applies=plan.artifacts_declaration_path is not None,
        fifth_member_sha256=plan.artifacts_declaration_sha256, user_confirmation=confirmation,
        quiescence_authorization=QUIESCENCE, pre_registry=pre_registry, pre_plan_text=pre_plan_text,
        post_registry=post_registry, post_plan_text=post_plan_text)
    return journal


# --------------------------------------------------------------------------- 5 to 6.4


class StaleState(Exception):
    pass


def stale_state(wi):
    return Refusal("PlanApprovalStateStale",
                   f"{wi}: {STATE.as_posix()} changed since the plan-approval transaction opened; the "
                   f"transaction is rolled back and must be retried fresh")


def pin_state(ctx, journal):
    """6.2's compare-and-swap and pin (also 6a1's re-run)."""
    if not ws.plan_approval_state_matches_pre_transaction(ctx.repo_root, journal["pre_procedure_state_sha256"]):
        raise stale_state(ctx.work_item_id)
    ws.pin_plan_approval_state_blob(ctx.repo_root, base64.b64decode(journal["expected_post_state_b64"]))
    ws.verify_staged_plan_approval_state_blob(ctx.repo_root, journal["expected_post_state_sha256"])


def still_satisfied(ctx, record):
    ws.assert_policy_still_satisfied(ctx.repo_root, ws._load_json(ctx.repo_root / STATE), ctx.work_item_id,
                                     "plan", record)


def trailers_of(ctx, journal, record, policy):
    trailers = [f"Workflow-Plan-Approval: {journal['expected_review_content_id']}",
                f"Workflow-Work-Item: {ctx.work_item_id}"]
    if policy:
        trailers.append(f"Workflow-Gate-Satisfied-By: {ws.gate_satisfied_by_trailer(record)}")
    return trailers


def first_commit(ctx, journal, token, record, policy):
    """Steps 5 to 6.3a, each failure rolled back (6b) and reported as it is; then 6.4, whose failure
    is left to 6a's classification. Returns the 6.4 failure, or None."""
    repo_root, now = ctx.repo_root, ctx.now
    try:
        with ws.plan_approval_guarded_mutation(repo_root, owner_token=token, step="step-5-stage-and-pin", now=now):
            ws.assert_plan_approval_member_set_unchanged(repo_root, journal)
            ws.stage_plan_approval_members(repo_root, journal, mode=ws.PLAN_APPROVAL_STAGING_FIRST_COMMIT)
        with ws.plan_approval_guarded_mutation(repo_root, owner_token=token, step="step-6.1b-state-pin", now=now):
            if policy:
                still_satisfied(ctx, record)
            pin_state(ctx, journal)
        ws.assert_staged_path_set_within(repo_root, journal["applicable_paths"])
        ws.prove_plan_approval_index_closure(repo_root, journal)
    except Exception as exc:
        rollback_and_raise(ctx, token, exc)
    subject = f"chore(workflow): gate {'satisfy' if policy else 'approve'} {ctx.work_item_id}"
    try:
        with ws.plan_approval_guarded_mutation(repo_root, owner_token=token, step="step-6.5-commit", now=now):
            if policy:
                still_satisfied(ctx, record)
            ws._run(commit_message_argv(subject, trailers_of(ctx, journal, record, policy),
                                        ctx.opts.get("--attribution", [])), cwd=repo_root)
    except Exception as exc:
        return exc
    return None


# --------------------------------------------------------------------------- 6a to 6d


def rollback(ctx, token):
    """6b: the journal's tokens first, then the guarded rollback, then the release."""
    repo_root, now = ctx.repo_root, ctx.now
    journal = ws.read_plan_approval_journal(repo_root)
    tokens = [journal["owner_token"], *journal["previous_owner_tokens"]]
    lease = ws.acquire_plan_approval_guard(repo_root, holder_owner_token=token, step="rollback-index-reset", now=now)
    try:
        ws.rollback_plan_approval_transaction(repo_root, owner_token=token)
    finally:
        ws.release_plan_approval_guard(repo_root, lease)
    ws.release_amendment_resolution(repo_root, ctx.work_item_id, tokens)


def rollback_and_raise(ctx, token, exc):
    """6b on a failure from 4d to 6.4, then the original failure (a failed rollback is reported
    instead: the journal stays)."""
    try:
        rollback(ctx, token)
    except Exception as failed:
        raise with_evidence(failed)
    raise with_evidence(exc)


def ambiguous(ctx, journal, failure):
    head = ws._head_sha_or_none(ctx.repo_root)
    found = None
    try:
        found = ws.discover_plan_approval_commit(ctx.repo_root, journal["work_item_id"],
                                                 journal["expected_review_content_id"], journal["base_commit"],
                                                 head="HEAD")
    except Exception as exc:
        found = f"{type(exc).__name__}: {exc}"
    return Refusal(
        "PlanApprovalOutcomeAmbiguous",
        f"{journal['work_item_id']}: the plan-approval outcome is AMBIGUOUS; nothing is guessed, rolled back or "
        f"completed, and the journal stays open for a person",
        code=ws.PLAN_APPROVAL_OUTCOME_AMBIGUOUS,
        evidence={"pre_procedure_head": journal["pre_procedure_head"], "base_commit": journal["base_commit"],
                  "expected_review_content_id": journal["expected_review_content_id"], "head": head,
                  "approval_commit": found,
                  "failure": None if failure is None else f"{type(failure).__name__}: {failure}"})


def amend_recovery(ctx, journal, token):
    """6a1: the held check, the re-staging and pin, the amend, the verification once more."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    try:
        proof = ws.assert_amendment_resolution_held(repo_root, wi, journal)
    except Exception as exc:
        raise with_evidence(exc)
    with ws.plan_approval_guarded_mutation(repo_root, owner_token=token, step="step-7b-amend-stage", now=now):
        ws.stage_plan_approval_members(repo_root, journal, mode=ws.PLAN_APPROVAL_STAGING_AMEND_RECOVERY,
                                       resolution_held=proof)
        pin_state(ctx, journal)
    with ws.plan_approval_guarded_mutation(repo_root, owner_token=token, step="step-7d-amend-commit", now=now):
        ws._run(["git", "commit", "--amend", "--no-edit", "-q"], cwd=repo_root)
    commit = ws._head_sha(repo_root)
    ws.verify_plan_approval_commit(repo_root, journal, commit)
    return commit


def materialize(ctx, journal, token, commit):
    """6c: the target-scoped classification, then the write behind a fresh compare-and-swap."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    with ws.plan_approval_guarded_mutation(repo_root, owner_token=token, step="step-8b-materialize", now=now):
        pre_state = json.loads(base64.b64decode(journal["pre_procedure_state_b64"]))
        post_state = json.loads(base64.b64decode(journal["expected_post_state_b64"]))
        target = ws.classify_plan_approval_materialize_target(repo_root, wi, pre_state, post_state)
        if target == ws.PLAN_APPROVAL_MATERIALIZE_WRITE:
            if not ws.plan_approval_state_matches_pre_transaction(repo_root, journal["pre_procedure_state_sha256"]):
                raise Refusal(
                    "PlanApprovalMaterializeDeferred",
                    f"{wi}: the approval commit landed at {commit}, but {STATE.as_posix()} changed since the "
                    f"transaction opened, so it is not overwritten; the journal stays open. Re-run gate takeover "
                    f"to retry, or apply {wi}'s entry from the commit by hand first", code=target,
                    evidence={"commit": commit})
            ws.materialize_plan_approval_state(repo_root, commit, journal["expected_post_state_sha256"])
    return target


def leftover(ctx, journal):
    """6d's confirmation: the staged paths, and the members that are not clean."""
    staged = ws._run(["git", "diff", "--name-only", "--cached", "HEAD"], cwd=ctx.repo_root)
    members = ws._run(["git", "--literal-pathspecs", "status", "--porcelain", "--", *journal["applicable_paths"]],
                      cwd=ctx.repo_root)
    return {"staged": staged.splitlines(), "members": members.splitlines()}


def complete(ctx, journal, token, failure, resumed):
    """6a, then 6a1, 6b, 6c, 6c1 and 6d as the outcome says; returns `(result, fields)`."""
    repo_root, wi = ctx.repo_root, ctx.work_item_id
    outcome = ws.classify_plan_approval_outcome(repo_root, journal)
    if outcome == ws.PLAN_APPROVAL_OUTCOME_NOT_COMMITTED:
        if failure is not None:
            rollback_and_raise(ctx, token, failure)
        try:
            rollback(ctx, token)
        except Exception as exc:
            raise with_evidence(exc)
        return "rolled_back", {"stage": "plan", "outcome": outcome, "resumed": resumed}
    if outcome != ws.PLAN_APPROVAL_OUTCOME_COMMITTED:
        raise ambiguous(ctx, journal, failure)
    commit = ws.discover_plan_approval_commit(repo_root, wi, journal["expected_review_content_id"],
                                              journal["base_commit"], head="HEAD")
    amended = False
    try:
        ws.verify_plan_approval_commit(repo_root, journal, commit)
    except Exception as exc:
        if ws.classify_post_commit_verification_failure(exc) != ws.POST_COMMIT_FAILURE_TREE_CONTENT:
            raise
        commit = amend_recovery(ctx, journal, token)
        amended = True
    target = materialize(ctx, journal, token, commit)
    try:
        ws.advance_amendment_witness(repo_root, wi, journal=journal, commit=commit)
    except Exception as exc:
        raise with_evidence(exc)
    with ws.plan_approval_guarded_mutation(repo_root, owner_token=token, step="step-8a-close-journal", now=ctx.now):
        ws.close_plan_approval_journal(repo_root)
    post = json.loads(base64.b64decode(journal["expected_post_state_b64"]))["work_items"][wi]
    approval = post["plan_approval"]
    history = post.get("amendment_history") or []
    reconciliation = history[-1].get("reconciliation_outcome") if history else None
    return commit, {"stage": "plan", "outcome": outcome, "phase": post["phase"], "basis": approval["basis"],
                    "record": approval, "review_content_id": journal["expected_review_content_id"],
                    "bundle_id": journal["expected_bundle_id"], "reconciliation_outcome": reconciliation,
                    "approval_commit": commit, "materialize": target, "amended": amended, "resumed": resumed,
                    "journal_closed": True,
                    "leftover": leftover(ctx, journal)}


# --------------------------------------------------------------------------- the steps


def plan_transaction(ctx, policy):
    """approve-review plan, steps 0 to 7, in one process (satisfy-gate's plan stage when
    `policy`)."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    record, confirmation = plan_record(ctx, policy)
    bootstrap_guard(ctx)
    plan = ws.resolve_fresh_plan_approval_members(repo_root, wi, state_path=STATE)
    evidence = ws.plan_approval_takeover_evidence(repo_root)
    if evidence["journal"] is not None:
        raise journal_open_refusal(ctx, evidence)
    journal = open_journal(ctx, record, confirmation, plan, record["reviewed_bundle_id"],
                           record["approved_review_content_id"])
    token = journal["owner_token"]
    try:
        ws.reserve_amendment_resolution(repo_root, wi, journal, now=now)
    except Exception as exc:
        rollback_and_raise(ctx, token, exc)
    failure = first_commit(ctx, journal, token, record, policy)
    done = complete(ctx, journal, token, failure, False)
    if done[0] == "rolled_back":
        return "rolled_back", done[1], None
    commit, fields = done
    return ("satisfied" if policy else "approved"), fields, commit


def gate_approve(ctx):
    if ctx.opts[STAGE] == "implementation":  # slice A2d
        import steps_a2d
        return steps_a2d.gate_approve(ctx)
    return plan_transaction(ctx, policy=False)


def gate_satisfy_plan(ctx):
    return plan_transaction(ctx, policy=True)


def gate_evidence(ctx):
    """approve-review 4b's report, read-only: the open journal's evidence and the two literals the
    user would supply (for display only)."""
    evidence = ws.plan_approval_takeover_evidence(ctx.repo_root)
    journal = evidence["journal"]
    if journal is None:
        return "no_transaction", {"journal": None}, None
    guard = evidence["guard"]
    return "open", {
        "journal_work_item_id": journal["work_item_id"], "target_matches": journal["work_item_id"] == ctx.work_item_id,
        "owner_token": evidence["owner_token"], "outcome": evidence["outcome"], "progress": evidence["progress"],
        "guard": guard, "takeover_count": journal["takeover_count"],
        "takeover_literal": ws.plan_approval_takeover_authorization_literal(evidence),
        "guard_release_literal": (ws.plan_approval_guard_release_authorization_literal(guard)
                                  if guard is not None else None)}, None


def gate_takeover(ctx):
    """approve-review 4b's recovery: the takeover with the user's literal (and the guard-release
    literal when a guard is held), then 6a onward with the fresh token."""
    repo_root, wi = ctx.repo_root, ctx.work_item_id
    token = ws.take_over_plan_approval_transaction(
        repo_root, work_item_id=wi, now=ctx.now, user_authorization=ctx.opts["--authorization"],
        guard_release_authorization=ctx.opts.get("--guard-release"))
    journal = ws.read_plan_approval_journal(repo_root)
    done = complete(ctx, journal, token, None, True)
    if done[0] == "rolled_back":
        return "rolled_back", done[1], None
    commit, fields = done
    return "completed", fields, commit if fields["amended"] else None


ATTR = "--attribution"
STEPS = (
    Step("gate", "approve", {ITEM: Opt(True), STAGE: Opt(True, choices=("plan", "implementation")),
                             "--confirmation": Opt(True),
                             ATTR: Opt(repeat=True)}, gate_approve),
    Step("gate", "evidence", {ITEM: Opt()}, gate_evidence),
    Step("gate", "takeover", {ITEM: Opt(True), "--authorization": Opt(True), "--guard-release": Opt()},
         gate_takeover),
)
