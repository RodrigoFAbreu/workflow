"""Slice A2a's reference steps: `bundle assert-not-rejected`, `bundle generate`, `bundle
inputs-context`, `gate check`, `gate satisfy --stage implementation` and `policy floor-commit`.

Each is composed of the frozen functions of `scripts/` in the order its command body calls them
(`satisfy-gate.md`, `approve-review.md` steps 0 to 2, `milestone-plan.md` and
`milestone-implement.md` for the inputs, `REVIEW_PROTOCOL.md`'s "Computing `review_content_id`").
Nothing here reimplements a frozen check; the glue only sequences, reads results and names
refusals the bodies name in prose.
"""
import subprocess
from pathlib import Path

import workflow_fingerprint as fp
import workflow_gate_policy as gp
import workflow_state as ws

from step import Opt, Refusal, Step

GOVERNING_VERSIONS = ("1", "2.1", "2.2")
STAGE = "--stage"
ITEM = "--work-item"


def check_governing_version(ctx):
    """approve-review step 0: any version other than "1", "2.1", "2.2" is refused, naming it."""
    gv = ctx.work_item.get("governing_workflow_version")
    if gv not in GOVERNING_VERSIONS:
        raise Refusal("UnsupportedGoverningVersion",
                      f"{ctx.work_item_id}: governing_workflow_version {gv!r} is not one of '1', '2.1', "
                      f"'2.2'; no branch of the command is guessed")


def feedback_fields(ctx):
    feedback = ws.read_review_feedback(ctx.repo_root, ctx.work_item_id)
    return fp.parse_review_feedback_binding_fields(feedback) if feedback is not None else None


def implementation_content_id(ctx):
    """REVIEW_PROTOCOL.md's implementation-stage entry point."""
    item = ctx.work_item
    return ws.approval_review_content_id(
        ctx.repo_root, stage="implementation", base_commit=item["base_commit"],
        work_item_type=item["work_item_type"], work_item_id=ctx.work_item_id, head="HEAD",
        artifacts_path=fp.artifacts_path_for_work_item(ctx.work_item_id))


def provenance_detail(ctx, status):
    """approve-review step 1: on `implementation_provenance_stale`, the verifier's own message."""
    if status["cause"] != "implementation_provenance_stale":
        return None
    try:
        ws.verify_implementation_provenance_interval(ctx.repo_root, ctx.work_item, ctx.work_item["base_commit"])
    except Exception as exc:
        return f"{type(exc).__name__}: {exc}"
    return None


# --------------------------------------------------------------------------- bundle


def bundle_assert_not_rejected(ctx):
    fp.assert_bundle_not_rejected(ctx.repo_root, ctx.work_item_id)
    marker = fp.resolve_rejected_marker_path(ctx.repo_root, ctx.work_item_id)
    return "not_rejected", {"marker": marker.as_posix()}, None


def bundle_generate(ctx):
    """Until the generator is ported (G2): the frozen script, run as the bodies run it."""
    stage = ctx.opts[STAGE]
    base = ctx.opts.get("--base") or ctx.work_item["base_commit"]
    argv = ["./scripts/prepare-ai-review.sh", base, stage, ctx.work_item_id]
    done = subprocess.run(argv, cwd=ctx.repo_root, capture_output=True, text=True)
    output = {"status": done.returncode, "stdout": done.stdout, "stderr": done.stderr}
    if done.returncode != 0:
        lines = [line for line in done.stderr.splitlines() if line.strip()]
        message = lines[-1] if lines else f"the generator exited with status {done.returncode}"
        raise Refusal("GeneratorFailed", message, evidence={"generator": output})
    bundle_dir = fp.resolve_bundle_dir(ctx.repo_root, ctx.work_item_id,
                                       stage="plan" if stage == "plan" else None)
    return "generated", {"stage": stage, "base": base, "bundle_dir": bundle_dir.as_posix(),
                         "generator": output}, None


def bundle_inputs_context(ctx):
    """The values the agent writes into the bundle's input files."""
    stage = ctx.opts[STAGE]
    head = ws._run(["git", "rev-parse", "HEAD"], cwd=ctx.repo_root).strip()
    if stage == "plan":
        content_id, _projection = fp.compute_review_content_id_plan_stage_for_work_item(
            ctx.repo_root, ctx.work_item_id)
        inputs_dir = fp.resolve_plan_review_inputs_dir(ctx.repo_root, ctx.work_item_id)
        revision = {"plan_revision": ctx.work_item.get("plan_revision")}
        gate_stage = "plan"
    else:
        content_id = implementation_content_id(ctx)
        inputs_dir = fp.resolve_bundle_dir(ctx.repo_root, ctx.work_item_id)
        revision = {"implementation_revision": ctx.work_item.get("implementation_revision")}
        gate_stage = "implementation"
    gate = ws.review_stage_gate_context(ctx.repo_root, ctx.state, ctx.work_item_id, gate_stage)
    fields = {"stage": stage, "review_content_id": content_id, "head": head,
              "inputs_dir": inputs_dir.as_posix(), "gate": gate}
    fields.update(revision)
    return "context", fields, None


# --------------------------------------------------------------------------- gate


def gate_check(ctx):
    """approve-review steps 0 to 2, read-only (the BLOCK pin is `review pin-block`'s)."""
    stage = ctx.opts[STAGE]
    check_governing_version(ctx)
    fields = feedback_fields(ctx)
    if stage == "plan":
        status = ws.plan_approval_gate_status(ctx.repo_root, ctx.state, ctx.work_item_id)
    else:
        status = ws.technical_approval_gate_status(ctx.repo_root, ctx.state, ctx.work_item_id)
    out = {"stage": stage, "feedback": fields, "cause": status["cause"], "inputs": status["inputs"]}
    if not status["reachable"]:
        out["detail"] = provenance_detail(ctx, status) if stage == "implementation" else None
        return "unreachable", out, None
    if stage == "plan":
        bundle_dir = fp.resolve_bundle_dir(ctx.repo_root, ctx.work_item_id, stage="plan")
        bundle_id, _ = fp.compute_bundle_id(ctx.repo_root / bundle_dir)
        content_id, _ = fp.compute_review_content_id_plan_stage_for_work_item(ctx.repo_root, ctx.work_item_id)
    else:
        bundle_id = status["inputs"]["bundle_id"]
        content_id = status["inputs"]["current_review_content_id"]
    fp.assert_bundle_not_rejected(ctx.repo_root, ctx.work_item_id)
    out.update(bundle_id=bundle_id, review_content_id=content_id)
    return "reachable", out, None


def unreachable_refusal(ctx, status):
    detail = provenance_detail(ctx, status)
    message = f"{ctx.work_item_id}: the technical_approval gate is not reachable ({status['cause']})"
    if detail is not None:
        message += f": {detail}"
    return Refusal("GateNotSatisfiableError", message, code=status["cause"],
                   evidence={"cause": status["cause"], "inputs": status["inputs"]})


def unsatisfied_refusal(ctx, evaluation):
    unmet = [f"{r['id']}: {r['detail']}" for r in evaluation["requirements"] if not r["met"]]
    mode = evaluation["mode"]
    return Refusal(
        "GateNotSatisfiableError",
        f"{ctx.work_item_id}/implementation: the technical_approval gate is not satisfiable by policy "
        f"(mode {mode!r}); unmet: {unmet}. Nothing was written",
        code="human_gate" if mode != "automatic" else "requirement_unmet",
        evidence={"mode": mode, "source": evaluation["source"], "policy_digest": evaluation["policy_digest"],
                  "requirements": evaluation["requirements"]})


def commit_message_argv(subject, trailers, attribution):
    """The commit writer: the subject, the attribution paragraph, the trailers as the last."""
    argv = ["git", "commit", "-q", "-m", subject]
    if attribution:
        argv += ["-m", "\n".join(attribution)]
    argv += ["-m", "\n".join(trailers)]
    return argv


def gate_satisfy(ctx):
    """satisfy-gate's implementation stage (`/approve-review implementation` steps 0 to 2 and
    its implementation branch of step 6, with satisfy-gate's replaced points). The plan stage is
    slice A2b2's plan-approval transaction (`steps_a2b2.gate_satisfy_plan`)."""
    if ctx.opts[STAGE] == "plan":
        from steps_a2b2 import gate_satisfy_plan
        return gate_satisfy_plan(ctx)
    wi, repo_root, now = ctx.work_item_id, ctx.repo_root, ctx.now
    check_governing_version(ctx)
    # step 1: the durable BLOCK pin, then the one gate call on the state re-read after it
    fields = feedback_fields(ctx)
    pinned = False
    if fields is not None and fields["status"] == "BLOCK":
        bundle_dir = fp.resolve_bundle_dir(repo_root, wi)
        bundle_id, _ = fp.compute_bundle_id(repo_root / bundle_dir)
        content_id = implementation_content_id(ctx)
        ws.state_transaction(repo_root, lambda state: ws.record_technical_review_block_pin(
            state, wi, bundle_id=bundle_id, review_content_id=content_id, now=now))
        pinned = True
    state = ws._load_json(repo_root / ws.DEFAULT_STATE_PATH)
    status = ws.technical_approval_gate_status(repo_root, state, wi)
    if not status["reachable"]:
        ctx.state = state
        raise unreachable_refusal(ctx, status)
    # step 2: the first REJECTED-bundle refusal
    fp.assert_bundle_not_rejected(repo_root, wi)
    # the policy evaluation: human or not satisfiable stops here, writing nothing
    evaluation = gp.evaluate_gate(repo_root, state, wi, "technical_approval")
    if evaluation["mode"] != "automatic" or not evaluation["satisfiable"]:
        raise unsatisfied_refusal(ctx, evaluation)
    # the one transaction: the record is built from the state re-read under the lock
    new_state = ws.state_transaction(repo_root, lambda s: ws.apply_technical_approval(
        s, wi, ws.build_policy_approval_record(repo_root, s, wi, "implementation", now=now), now))
    item = new_state["work_items"][wi]
    record = item["technical_approval"]
    ws._stage_state_for_commit(repo_root, wi)
    trailers = [f"Workflow-Technical-Approval: {record['approved_review_content_id']}",
                f"Workflow-Work-Item: {wi}",
                f"Workflow-Gate-Satisfied-By: {ws.gate_satisfied_by_trailer(record)}"]
    ws._run(commit_message_argv(f"chore(workflow): gate satisfy {wi}", trailers,
                                ctx.opts.get("--attribution", [])), cwd=repo_root)
    commit = ws._head_sha(repo_root)
    ws.validate_technical_approval_commit(repo_root, commit, wi)
    ws.verify_post_approval_manifest_match(repo_root, item, stage="implementation",
                                           base_commit=item["base_commit"], commit=commit)
    return "satisfied", {"stage": "implementation", "phase": item["phase"], "record": record,
                         "pin_recorded": pinned, "recovered": False}, commit


# --------------------------------------------------------------------------- policy


def policy_floor_commit(ctx):
    """satisfy-gate step 5 (all stages): `commit_gate_policy_floor`, then, when it answers None,
    `commit_pending_gate_policy_floor`, as `--commit-gate-policy-floor` calls them; the
    acceptance stage first runs that command's two preflights."""
    repo_root, wi = ctx.repo_root, ctx.work_item_id
    if ctx.opts[STAGE] == "acceptance":
        item = ctx.work_item
        phase = item.get("phase")
        if phase != "MILESTONE_COMPLETE":
            raise ws.FloorCommitPreflightError(
                "work_item_not_complete",
                f"{wi} is at phase {phase!r}; the floor is committed after the completion commit (MILESTONE_COMPLETE)")
        head_item = None
        if ws._head_sha_or_none(repo_root) is not None:
            head_item = ws._read_json_at_commit_or_empty(
                repo_root, "HEAD", ws.DEFAULT_STATE_PATH.as_posix()).get("work_items", {}).get(wi)
        if head_item != item:
            raise ws.FloorCommitPreflightError(
                "completion_not_committed",
                f"HEAD does not hold {wi}'s completed copy; commit the completion first (step 4)")
    commit = ws.commit_gate_policy_floor(repo_root, now=ctx.now)
    recovered = False
    if commit is None:
        commit = ws.commit_pending_gate_policy_floor(repo_root)
        recovered = commit is not None
    result = "nothing_to_commit" if commit is None else ("recovered" if recovered else "committed")
    return result, {"stage": ctx.opts[STAGE], "recovered": recovered}, commit


IMPL_STAGES = ("implementation", "post-fix")
STEPS = (
    Step("bundle", "assert-not-rejected", {ITEM: Opt()}, bundle_assert_not_rejected),
    Step("bundle", "generate", {ITEM: Opt(), STAGE: Opt(True, choices=("plan",) + IMPL_STAGES),
                                "--base": Opt()}, bundle_generate),
    Step("bundle", "inputs-context", {ITEM: Opt(), STAGE: Opt(True, choices=("plan",) + IMPL_STAGES)},
         bundle_inputs_context),
    Step("gate", "check", {ITEM: Opt(), STAGE: Opt(True, choices=("plan", "implementation"))}, gate_check),
    Step("gate", "satisfy", {ITEM: Opt(), STAGE: Opt(True, choices=("plan", "implementation")),
                             "--attribution": Opt(repeat=True)}, gate_satisfy),
    Step("policy", "floor-commit", {ITEM: Opt(), STAGE: Opt(True, choices=("plan", "implementation",
                                                                              "acceptance"))},
         policy_floor_commit),
)
