"""Slice A2d's reference steps: implementation review and technical approval. `bundle verify
--stage implementation`, `review write-advisory`, `review apply-begin --stage implementation`,
`review pin-block`, the implementation stage of `review context`, `review record-local` and `review
ingest-manual` (slice A2b-ii's steps, which dispatch here for `--stage implementation`) and of `gate
approve` (slice A2b2's step, likewise).

Each is composed of the frozen functions of `scripts/` in the order its command body calls them
(`review-implementation.md` steps 1 to 8 and A1 to A6, `record-manual-implementation-review.md`'s one
call, `apply-implementation-review.md`'s entry write and step 1, `approve-review.md` steps 0 to 4 and
its implementation half). Nothing here reimplements a frozen check; the glue reads the step's input
files, sequences the calls, reads results and names the refusals the bodies name in prose (a
terminal item, the advisory branch's phase guard, a missing feedback file).
"""
import workflow_fingerprint as fp
import workflow_state as ws

from step import InvalidRequest, Opt, Refusal, Step
from steps_a2a import (check_governing_version, commit_message_argv, feedback_fields, implementation_content_id,
                       unreachable_refusal)
from steps_a2bii import feedback_missing, feedback_rel, ingest_manual_call, local_round, read_text_input

ITEM = "--work-item"
STAGE = "--stage"
ATTR = "--attribution"
VERDICT_FILE = "--verdict-file"
IMPLEMENTATION = ("implementation",)
#: The one phase the advisory branch runs at (review-implementation step 2).
ADVISORY_PHASE = "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"
#: The body whose BLOCK pin `review pin-block` records on its own (approve-review step 1); apply-
#: implementation-review's pin is `review apply-begin`'s.
PIN_COMMANDS = ("approve-review",)


def attribution(ctx):
    return tuple(ctx.opts.get(ATTR, []))


def authoritative(item):
    """review-implementation step 0: the "2.2" authoritative branch, else the advisory one."""
    return (item.get("governing_workflow_version") == "2.2"
            and item.get("phase") == "AWAITING_LOCAL_IMPLEMENTATION_REVIEW")


def advisory_phase_guard(ctx):
    """review-implementation step 2: the advisory branch runs only at AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW,
    for every governing version."""
    phase = ctx.work_item.get("phase")
    if phase != ADVISORY_PHASE:
        raise Refusal("WrongPhaseForAdvisoryReview",
                      f"{ctx.work_item_id}: phase is {phase!r}, not {ADVISORY_PHASE!r} -- the advisory "
                      f"/review-implementation runs only there. Nothing was written")


def verified_bundle(ctx):
    """review-implementation step 4 (A3): the bundle verifier, the generation match over its manifest,
    then the first REJECTED-bundle refusal."""
    repo_root, wi = ctx.repo_root, ctx.work_item_id
    verified = ws.verify_implementation_review_bundle(repo_root, wi)
    bundle_dir = fp.resolve_bundle_dir(repo_root, wi)
    fp.assert_local_generation_matches(repo_root, repo_root / bundle_dir / fp.MANIFEST_FILENAME)
    fp.assert_bundle_not_rejected(repo_root, wi)
    return dict(verified, bundle_dir=bundle_dir.as_posix())


def binding_refusal(exc):
    """A binding refusal raised inside its `try` carries `binding` and `bundle_id`: the evidence."""
    if type(exc).__module__ in ("workflow_state", "workflow_fingerprint") and hasattr(exc, "binding"):
        code = getattr(exc, "code", None)
        return Refusal(type(exc).__name__, str(exc), code=code if isinstance(code, str) else None,
                       evidence={"binding": exc.binding, "bundle_id": getattr(exc, "bundle_id", None)})
    return exc


# --------------------------------------------------------------------------- bundle


def bundle_verify(ctx):
    """review-implementation step 4 and A3, record-manual-implementation-review's bundle check:
    read-only."""
    verified = verified_bundle(ctx)
    return "verified", {"stage": "implementation", "bundle_dir": verified["bundle_dir"],
                        "bundle_id": verified["bundle_id"], "review_content_id": verified["review_content_id"],
                        "base_commit": ctx.work_item.get("base_commit")}, None


# --------------------------------------------------------------------------- review


def review_context(ctx):
    """review-implementation steps 0 to 4 (advisory) or A1 to A3 (authoritative), read-only: what the
    agent needs to review and to write the verdict's header."""
    repo_root, wi, item = ctx.repo_root, ctx.work_item_id, ctx.work_item
    mode = "authoritative" if authoritative(item) else "advisory"
    if mode == "authoritative":
        ws.validate_local_implementation_review_preconditions(item)
    else:
        advisory_phase_guard(ctx)
    verified = verified_bundle(ctx)
    gate = ws.review_stage_gate_context(repo_root, ctx.state, wi, "implementation")
    changes = (repo_root / verified["bundle_dir"]).parent / fp.CHANGES_SINCE_REVIEW_FILE
    feedback = feedback_rel(ctx)
    return "context", {
        "stage": "implementation", "mode": mode, "phase": item.get("phase"), "base_commit": item.get("base_commit"),
        "governing_workflow_version": item.get("governing_workflow_version"), "plan_path": item.get("plan_path"),
        "bundle_dir": verified["bundle_dir"], "bundle_id": verified["bundle_id"],
        "review_content_id": verified["review_content_id"], "gate": gate,
        "requires_distinct": gate["requires_distinct"],
        "round": local_round(item, "implementation") if mode == "authoritative" else None,
        "feedback_path": feedback, "prior_feedback": (repo_root / feedback).is_file(),
        "changes_since_review": changes.relative_to(repo_root).as_posix() if changes.is_file() else None}, None


def review_write_advisory(ctx):
    """review-implementation steps 1, 2, 4 and 7 (the "1"/"2.1" advisory branch): the phase guard,
    the bundle check, the second REJECTED refusal, the ownership guard, the self-check of the
    composed text, then the write of REVIEW_FEEDBACK.md as the body writes it (nothing else)."""
    repo_root, wi, item = ctx.repo_root, ctx.work_item_id, ctx.work_item
    advisory_phase_guard(ctx)
    verified = verified_bundle(ctx)
    text = read_text_input(ctx, VERDICT_FILE)
    fp.assert_bundle_not_rejected(repo_root, wi)
    existing = ws.read_review_feedback(repo_root, wi)
    fp.assert_feedback_not_owned_by_other_work_item(existing, work_item_id=wi, state=ctx.state)
    fields = fp.parse_review_feedback_binding_fields(text)
    fp.assert_feedback_matches_bundle(fields, bundle_id=verified["bundle_id"], base_commit=item["base_commit"],
                                      work_item_id=wi)
    fp.ensure_feedback_dir(repo_root, wi)
    path = feedback_rel(ctx)
    ws._write_review_feedback_atomically(repo_root / path, text)
    return "written", {"verdict": fields["status"], "bundle_id": verified["bundle_id"],
                       "review_content_id": verified["review_content_id"], "feedback_path": path}, None


def review_record_local(ctx):
    """review-implementation A1 to A6 ("2.2", authoritative): the guards, the verdict's shape, the
    second REJECTED refusal, the ownership guard, one transaction recording the verdict whose
    `before_publish` stores the verdict file (A2-INV default D7), then a REVISE's commit alone."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    ws.validate_local_implementation_review_preconditions(ctx.work_item)
    verified = verified_bundle(ctx)
    text = read_text_input(ctx, VERDICT_FILE)
    fp.assert_verdict_well_formed(text)
    fp.assert_bundle_not_rejected(repo_root, wi)
    existing = ws.read_review_feedback(repo_root, wi)
    fp.assert_feedback_not_owned_by_other_work_item(existing, work_item_id=wi, state=ctx.state)
    fp.ensure_feedback_dir(repo_root, wi)
    path = feedback_rel(ctx)
    verdict = fp.parse_review_feedback_binding_fields(text)["status"]
    out = {}

    def mutator(s):
        audit = (ws.local_review_audit(repo_root, s, wi, "implementation", feedback_text=text, feedback_path=path)
                 if verdict == "APPROVE" else None)
        out["audit"], out["round"] = audit, local_round(s["work_items"][wi], "implementation")
        return ws.record_local_implementation_review(
            s, wi, verdict=verdict, bundle_id=verified["bundle_id"], review_content_id=verified["review_content_id"],
            round=out["round"], now=now, audit=audit, verdict_text=text)

    def before_publish(_new_state):
        ws._write_review_feedback_atomically(repo_root / path, text)

    new_state = ws.state_transaction(repo_root, mutator, before_publish=before_publish)
    commit = None
    if verdict == "REVISE":
        commit = ws.commit_pending_applying_review_feedback_entry(repo_root, wi, attribution=attribution(ctx))
    return "recorded", {"stage": "implementation", "verdict": verdict,
                        "phase": new_state["work_items"][wi].get("phase"), "bundle_id": verified["bundle_id"],
                        "review_content_id": verified["review_content_id"], "round": out["round"],
                        "audit": out["audit"], "feedback_path": path}, commit


def review_ingest_manual(ctx):
    """record-manual-implementation-review's one call, `ingest_manual_review_verdict(stage=
    "implementation", two_stage_only=True, run_ref=<session:local and the resolved paste path>)`, then
    a REVISE's commit alone. The body passes both values, so neither is the caller's to change."""
    if ctx.opts.get("--two-stage-only") == "false":
        raise InvalidRequest(None, "--two-stage-only 'false' is not admitted by review ingest-manual at the "
                                   "implementation stage")
    if "--run-ref" in ctx.opts:
        raise InvalidRequest(None, "--run-ref is not admitted by review ingest-manual at the implementation stage")
    outcome, fields = ingest_manual_call(ctx, "implementation", True)
    commit = None
    if outcome["verdict"] == "REVISE":
        commit = ws.commit_pending_applying_review_feedback_entry(ctx.repo_root, ctx.work_item_id,
                                                                  attribution=attribution(ctx))
    return "ingested", fields, commit


def pin(ctx, bundle_id, content_id, commit):
    """The durable BLOCK pin (`record_technical_review_block_pin` in one transaction), compared with
    the state read immediately before; for apply-implementation-review a new pin is committed alone
    (the state file whole, `Workflow-Work-Item`)."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    before = ws._load_json(repo_root / ws.DEFAULT_STATE_PATH)
    new_state = ws.state_transaction(repo_root, lambda s: ws.record_technical_review_block_pin(
        s, wi, bundle_id=bundle_id, review_content_id=content_id, now=now))
    recorded = new_state != before
    sha = None
    if commit and recorded:
        ws._run(["git", "add", "--", ws.DEFAULT_STATE_PATH.as_posix()], cwd=repo_root)
        ws._run(commit_message_argv(f"chore(workflow): review pin-block {wi}", [f"Workflow-Work-Item: {wi}"],
                                    attribution(ctx)), cwd=repo_root)
        sha = ws._head_sha(repo_root)
    return recorded, sha


def terminal_guard(ctx):
    """apply-implementation-review step 0: a terminal item is refused, naming it."""
    phase = ctx.work_item.get("phase")
    if phase in ws.TERMINAL_PHASES:
        raise Refusal("TerminalWorkItem", f"{ctx.work_item_id!r} is at terminal phase {phase!r}; "
                                          f"/apply-implementation-review never applies feedback to a completed "
                                          f"work item. Nothing was written")


def review_pin_block(ctx):
    """approve-review step 1's durable BLOCK pin, on its own (no commit: the residue, as frozen). The
    apply-implementation-review pin is written only by `review apply-begin`, after the entry's binding,
    REJECTED and pending-entry steps, as the frozen flow does."""
    repo_root, wi = ctx.repo_root, ctx.work_item_id
    command = ctx.opts["--command"]
    check_governing_version(ctx)
    content = ws.read_review_feedback(repo_root, wi)
    if content is None:
        raise feedback_missing(ctx)
    status = fp.parse_review_feedback_binding_fields(content)["status"]
    fields = {"command": command, "status": status, "pin_recorded": False, "committed": False, "recovered": False}
    if status != "BLOCK":
        return "not_block", fields, None
    bundle_dir = fp.resolve_bundle_dir(repo_root, wi)
    bundle_id, _ = fp.compute_bundle_id(repo_root / bundle_dir)
    content_id = implementation_content_id(ctx)
    recorded, sha = pin(ctx, bundle_id, content_id, commit=False)
    fields.update(pin_recorded=recorded, committed=sha is not None, bundle_id=bundle_id, review_content_id=content_id)
    return ("pinned" if recorded else "already_pinned"), fields, sha


def review_apply_begin(ctx):
    """apply-implementation-review's entry write and step 1: step 0's refusals, the entry into
    APPLYING_REVIEW_FEEDBACK (skipped at that phase), the feedback, the binding (on the state the entry
    published: its mode depends on the phase), the first REJECTED refusal, the pending entry or
    REVISE write committed alone, then a BLOCK's pin, committed alone."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    terminal_guard(ctx)
    check_governing_version(ctx)
    entered = False
    if ctx.work_item.get("phase") != "APPLYING_REVIEW_FEEDBACK":
        ctx.state = ws.state_transaction(repo_root, lambda s: ws.enter_applying_review_feedback(s, wi, now=now))
        entered = True
    content = ws.read_review_feedback(repo_root, wi)
    path = feedback_rel(ctx)
    if content is None:
        raise Refusal("FeedbackMissing", f"{wi}: no review feedback at {path}; the reviewer's verdict must be "
                                         f"placed there", evidence={"feedback_path": path})
    try:
        binding = ws.assert_apply_review_feedback_binding(repo_root, ctx.work_item, wi, stage="implementation",
                                                          feedback_content=content)
    except Exception as exc:
        raise binding_refusal(exc)
    fp.assert_bundle_not_rejected(repo_root, wi)
    entry_commit = ws.commit_pending_applying_review_feedback_entry(repo_root, wi, attribution=attribution(ctx))
    status = fp.parse_review_feedback_binding_fields(content)["status"]
    recorded, pin_commit = False, None
    if status == "BLOCK":
        recorded, pin_commit = pin(ctx, binding["bundle_id"], implementation_content_id(ctx), commit=True)
    return "begun", {"stage": "implementation", "entered": entered, "binding": binding, "status": status,
                     "entry_commit": entry_commit, "pin_recorded": recorded, "pin_commit": pin_commit,
                     "recovered": False, "feedback_path": path}, pin_commit or entry_commit


# --------------------------------------------------------------------------- gate


def gate_approve(ctx):
    """approve-review implementation: steps 0 to 4 (the BLOCK pin first, then the one gate call on the
    state re-read after it), then one transaction `apply_technical_approval`, the item-scoped staging,
    one commit and the two post-commit validators."""
    wi, repo_root, now = ctx.work_item_id, ctx.repo_root, ctx.now
    check_governing_version(ctx)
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
    fp.assert_bundle_not_rejected(repo_root, wi)
    item = state["work_items"][wi]
    classification = fp.load_implementation_stage_classification(repo_root, fp.artifacts_path_for_work_item(wi))
    content_id, projection = fp.compute_review_content_id_implementation_stage_at_commit(
        repo_root, item["base_commit"], "HEAD", item["work_item_type"], wi, *classification)
    bundle_id = status["inputs"]["bundle_id"]
    text = ctx.opts["--confirmation"]
    basis = ws.resolve_approval_basis(
        latest_round_status=fields["status"], feedback_bundle_id=fields["reviewed_bundle_id"],
        current_bundle_id=bundle_id, user_confirmation=text, work_item_id=wi, stage="implementation",
        pinned_block=status["inputs"]["pinned_block"])
    record = ws.build_approval_record(
        basis=basis, stage="implementation", user_confirmation=text, now=now, reviewed_bundle_id=bundle_id,
        approved_review_content_id=content_id, review_content_manifest=projection["review_content_manifest"],
        reviewed_content_commit=item.get("reviewed_implementation_head"))
    new_state = ws.state_transaction(repo_root, lambda s: ws.apply_technical_approval(s, wi, record, now))
    item = new_state["work_items"][wi]
    record = item["technical_approval"]
    ws._stage_state_for_commit(repo_root, wi)
    trailers = [f"Workflow-Technical-Approval: {record['approved_review_content_id']}", f"Workflow-Work-Item: {wi}"]
    ws._run(commit_message_argv(f"chore(workflow): gate approve {wi}", trailers, attribution(ctx)), cwd=repo_root)
    commit = ws._head_sha(repo_root)
    ws.validate_technical_approval_commit(repo_root, commit, wi)
    ws.verify_post_approval_manifest_match(repo_root, item, stage="implementation",
                                           base_commit=item["base_commit"], commit=commit)
    return "approved", {"stage": "implementation", "phase": item["phase"], "basis": basis, "record": record,
                        "bundle_id": bundle_id, "review_content_id": content_id, "pin_recorded": pinned,
                        "recovered": False}, commit


STEPS = (
    Step("bundle", "verify", {ITEM: Opt(), STAGE: Opt(True, choices=IMPLEMENTATION)}, bundle_verify),
    Step("review", "write-advisory", {ITEM: Opt(), VERDICT_FILE: Opt(True)}, review_write_advisory),
    Step("review", "apply-begin", {ITEM: Opt(), STAGE: Opt(True, choices=IMPLEMENTATION), ATTR: Opt(repeat=True)},
         review_apply_begin),
    Step("review", "pin-block", {ITEM: Opt(), "--command": Opt(True, choices=PIN_COMMANDS), ATTR: Opt(repeat=True)},
         review_pin_block),
)
