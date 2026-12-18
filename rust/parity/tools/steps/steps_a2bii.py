"""Slice A2b-ii's reference steps: the plan review and amendment steps `review context`, `review
record-local`, `review ingest-manual`, `review apply-check` (each `--stage plan`), `amendment
request`, `amendment clear-witness` and `amendment clear-resolution`.

Each is composed of the frozen functions of `scripts/` in the order its command body calls them
(`review-plan.md` steps 2 to 8, `record-manual-plan-review.md`'s one call, `apply-plan-review.md`
step 1, `request-plan-amendment.md` steps 0 to 3, and the two evidence-bound escapes those bodies
name). Nothing here reimplements a frozen check; the glue reads the step's input files, sequences
the calls, reads results and names the refusals the bodies name in prose (the amendment's literal
confirmation and reason, a missing feedback file, an open plan-approval journal).
"""
import workflow_fingerprint as fp
import workflow_state as ws

from step import InvalidRequest, Opt, Refusal, Step
from steps_a2a import commit_message_argv
from steps_a2b import public_status

ITEM = "--work-item"
STAGE = "--stage"
FEEDBACK_FILE = "REVIEW_FEEDBACK.md"


def with_evidence(exc):
    """A frozen refusal that carries `.evidence` (the lifecycle refusals, the witness escapes):
    the envelope's `evidence`, as the bodies report it."""
    evidence = getattr(exc, "evidence", None)
    if type(exc).__module__ == "workflow_state" and isinstance(evidence, dict):
        code = getattr(exc, "code", None)
        return Refusal(type(exc).__name__, str(exc), code=code if isinstance(code, str) else None,
                       evidence=evidence)
    return exc


def feedback_rel(ctx):
    """`<feedback_dir>/REVIEW_FEEDBACK.md`, repository-relative (`resolve_feedback_dir`)."""
    return (fp.resolve_feedback_dir(ctx.repo_root, ctx.work_item_id) / FEEDBACK_FILE).as_posix()


def read_text_input(ctx, name):
    """The text of an input file the step reads, relative to the repository root; absent is an
    invalid request."""
    given = ctx.opts[name]
    path = ctx.repo_root / given
    if not path.is_file():
        raise InvalidRequest(None, f"{name} {given!r} names no file")
    return path.read_text()


def feedback_missing(ctx):
    path = feedback_rel(ctx)
    return Refusal("FeedbackMissing", f"{ctx.work_item_id}: no review feedback at {path}; the reviewer's verdict "
                                      f"must be placed there. Nothing was written", evidence={"feedback_path": path})


def local_round(work_item, stage):
    """OQ6: the round a local review of `stage` records, `review_round_counts` plus one (1 while
    the counter is absent, malformed or not kept for the stage)."""
    counts = work_item.get(ws.REVIEW_ROUND_COUNTS_KEY)
    if ws.review_round_counts_errors(counts) or counts[stage] is None:
        return 1
    return counts[stage]["local"] + 1


# --------------------------------------------------------------------------- review


def plan_review_guards(ctx):
    """review-plan steps 2, 3 and 5: the version and phase guards, the recomputed bundle and content
    ids, the generation match, the first REJECTED refusal, the bound check. Returns the values
    step 7's header and step 8's write take."""
    repo_root, wi, item = ctx.repo_root, ctx.work_item_id, ctx.work_item
    ws.validate_local_plan_review_preconditions(item)
    bundle_dir = fp.resolve_bundle_dir(repo_root, wi, stage="plan")
    bundle_id, _ = fp.compute_bundle_id(repo_root / bundle_dir)
    content_id, _projection = fp.compute_review_content_id_plan_stage_for_work_item(repo_root, wi)
    fp.assert_local_generation_matches(repo_root, repo_root / bundle_dir / fp.MANIFEST_FILENAME)
    fp.assert_bundle_not_rejected(repo_root, wi)
    advisory = ws.validate_local_plan_review_preconditions_bound(repo_root, item)
    return {"bundle_dir": bundle_dir.as_posix(), "bundle_id": bundle_id, "review_content_id": content_id,
            "advisory": advisory}


def review_context(ctx):
    """review-plan steps 1 to 5 and step 7's inputs, read-only: what the agent needs to review and
    to write the verdict's header."""
    if ctx.opts[STAGE] == "implementation":  # slice A2d
        import steps_a2d
        return steps_a2d.review_context(ctx)
    repo_root, wi, item = ctx.repo_root, ctx.work_item_id, ctx.work_item
    guarded = plan_review_guards(ctx)
    gate = ws.review_stage_gate_context(repo_root, ctx.state, wi, "plan")
    changes = (repo_root / guarded["bundle_dir"]).parent / fp.CHANGES_SINCE_REVIEW_FILE
    feedback = feedback_rel(ctx)
    return "context", dict(guarded, **{
        "stage": "plan", "phase": item.get("phase"), "base_commit": item.get("base_commit"),
        "governing_workflow_version": item.get("governing_workflow_version"), "gate": gate,
        "requires_distinct": gate["requires_distinct"], "round": local_round(item, "plan"),
        "feedback_path": feedback, "prior_feedback": (repo_root / feedback).is_file(),
        "changes_since_review": changes.relative_to(repo_root).as_posix() if changes.is_file() else None}), None


def review_record_local(ctx):
    """review-plan steps 2 to 8: the guards again, the verdict's shape, the second REJECTED refusal,
    the ownership guard, then one transaction recording the verdict, whose `before_publish` stores
    the verdict file (A2-INV default D7)."""
    if ctx.opts[STAGE] == "implementation":  # slice A2d
        import steps_a2d
        return steps_a2d.review_record_local(ctx)
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    text = read_text_input(ctx, "--verdict-file")
    guarded = plan_review_guards(ctx)
    fp.assert_verdict_well_formed(text)
    fp.assert_bundle_not_rejected(repo_root, wi)
    existing = ws.read_review_feedback(repo_root, wi)
    fp.assert_feedback_not_owned_by_other_work_item(existing, work_item_id=wi, state=ctx.state)
    fp.ensure_feedback_dir(repo_root, wi)
    path = feedback_rel(ctx)
    verdict = fp.parse_review_feedback_binding_fields(text)["status"]
    out = {}

    def mutator(s):
        audit = (ws.local_review_audit(repo_root, s, wi, "plan", feedback_text=text, feedback_path=path)
                 if verdict == "APPROVE" else None)
        out["audit"], out["round"] = audit, local_round(s["work_items"][wi], "plan")
        return ws.record_local_plan_review(
            s, wi, verdict=verdict, bundle_id=guarded["bundle_id"], review_content_id=guarded["review_content_id"],
            round=out["round"], now=now, audit=audit, verdict_text=text)

    def before_publish(_new_state):
        ws._write_review_feedback_atomically(repo_root / path, text)

    new_state = ws.state_transaction(repo_root, mutator, before_publish=before_publish)
    return "recorded", {"stage": "plan", "verdict": verdict, "phase": new_state["work_items"][wi].get("phase"),
                        "bundle_id": guarded["bundle_id"], "review_content_id": guarded["review_content_id"],
                        "advisory": guarded["advisory"], "round": out["round"], "audit": out["audit"],
                        "feedback_path": path}, None


def ingest_manual_call(ctx, stage, two_stage_only, run_ref=None):
    """The one call of record-manual-plan-review and record-manual-implementation-review (shared by
    both stages): `ingest_manual_review_verdict` with the pasted file's text (or `--verdict-file`'s),
    the stage's `two_stage_only` and `run_ref` (`session:local` and the resolved paste path when None).
    Returns the outcome and the fields the step reports."""
    repo_root, wi = ctx.repo_root, ctx.work_item_id
    path = feedback_rel(ctx)
    if "--verdict-file" in ctx.opts:
        text = read_text_input(ctx, "--verdict-file")
    else:
        text = ws.read_review_feedback(repo_root, wi)
        if text is None:
            raise feedback_missing(ctx)
    run_ref = run_ref or f"{ws.LOCAL_RUN_REF_PREFIX} {path}"
    outcome = ws.ingest_manual_review_verdict(
        repo_root, wi, stage=stage, verdict_text=text, now=ctx.now, two_stage_only=two_stage_only, run_ref=run_ref)
    return outcome, dict(outcome, feedback_path=path, run_ref=run_ref)


def review_ingest_manual(ctx):
    """record-manual-plan-review's one call: `ingest_manual_review_verdict` with the pasted file's
    text (or `--verdict-file`'s), the body's governing-version guard (`--two-stage-only true`) and
    its `run_ref` (`session:local` and the resolved paste path)."""
    if ctx.opts[STAGE] == "implementation":  # slice A2d
        import steps_a2d
        return steps_a2d.review_ingest_manual(ctx)
    _, fields = ingest_manual_call(ctx, "plan", ctx.opts.get("--two-stage-only", "false") == "true",
                                   ctx.opts.get("--run-ref"))
    return "ingested", fields, None


def review_apply_check(ctx):
    """apply-plan-review step 1, read-only: the feedback present, the acceptance rule first (two-stage
    items), the binding when it answers `"bundle"` (and always for a `"1"` item), then the first
    REJECTED refusal."""
    repo_root, wi, item = ctx.repo_root, ctx.work_item_id, ctx.work_item
    content = ws.read_review_feedback(repo_root, wi)
    if content is None:
        raise feedback_missing(ctx)
    status = None
    acceptance = "bundle"
    if item.get("governing_workflow_version") in ws.TWO_STAGE_PLAN_REVIEW_VERSIONS:
        status = ws.plan_review_publication_status(repo_root, ctx.state, wi)
        acceptance = ws.assert_apply_plan_review_feedback(item, wi, feedback_content=content,
                                                          publication_status=status["status"])
    binding = None
    if acceptance == "bundle":
        try:
            binding = ws.assert_apply_review_feedback_binding(repo_root, item, wi, stage="plan",
                                                              feedback_content=content)
        except Exception as exc:
            if type(exc).__module__ in ("workflow_state", "workflow_fingerprint") and hasattr(exc, "binding"):
                raise Refusal(type(exc).__name__, str(exc),
                              evidence={"binding": exc.binding, "bundle_id": getattr(exc, "bundle_id", None)})
            raise
    fp.assert_bundle_not_rejected(repo_root, wi)
    return "applicable", {"stage": "plan", "acceptance": acceptance, "binding": binding,
                          "status": public_status(status) if status is not None else None,
                          "feedback_path": feedback_rel(ctx)}, None


# --------------------------------------------------------------------------- amendment


def amendment_guard(ctx):
    """request-plan-amendment's user-only guard: the literal names the exact work item and the word
    `amendment`, with `validate_user_confirmation`'s matching (the authority shape the body says it
    shares with /approve-review), and the reason is not blank."""
    wi, text, reason = ctx.work_item_id, ctx.opts["--confirmation"], ctx.opts["--reason"]
    if not text.strip():
        raise ws.UserConfirmationRejectedError(
            f"user_confirmation is empty -- must name work_item_id {wi!r} and the word 'amendment' explicitly")
    if wi not in text:
        raise ws.UserConfirmationRejectedError(f"user_confirmation does not name work_item_id {wi!r}: {text!r}")
    if "amendment" not in text:
        raise ws.UserConfirmationRejectedError(f"user_confirmation does not name 'amendment': {text!r}")
    if not reason.strip():
        raise Refusal("AmendmentReasonRequired",
                      f"{wi!r}: an amendment needs a non-empty reason, recorded verbatim in amendment_history. "
                      f"Nothing was written")
    return reason


def amendment_request(ctx):
    """request-plan-amendment steps 0 to 3: the guard, the open-journal stop, the one entry point
    (the lifecycle lock (9), then the state transaction publishing the witness first), the state
    file staged whole and committed alone, then the gate-policy content check."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    reason = amendment_guard(ctx)
    evidence = ws.plan_approval_takeover_evidence(repo_root)
    if evidence["journal"] is not None:
        owner = evidence["journal"].get("work_item_id")
        raise ws.PlanApprovalInProgressError(
            f"an open plan-approval journal names {owner!r} -- an amendment never races an in-flight approval "
            f"commit; resume or take it over through /approve-review plan {owner} first. Nothing was written")
    try:
        new_state = ws.request_plan_amendment_transaction(repo_root, wi, reason, now=now)
    except Exception as exc:
        raise with_evidence(exc)
    ws._run(["git", "add", "--", ws.DEFAULT_STATE_PATH.as_posix()], cwd=repo_root)
    ws._run(commit_message_argv(f"chore(workflow): amendment request {wi}", [f"Workflow-Work-Item: {wi}"],
                                ctx.opts.get("--attribution", [])), cwd=repo_root)
    commit = ws._head_sha(repo_root)
    ws.assert_gate_policy_fields_unchanged_or_tightened(repo_root, commit)
    item = new_state["work_items"][wi]
    entry = item["amendment_history"][-1]
    return "requested", {"phase": item["phase"], "amendment_id": entry["amendment_id"],
                         "amendment_seq": len(item["amendment_history"]),
                         "amendment_base_commit": item["amendment_base_commit"],
                         "pre_amendment_approval_commit": entry["pre_amendment_approval_commit"],
                         "recovered": False}, commit


def amendment_clear(fn):
    def run(ctx):
        try:
            witness = fn(ctx.repo_root, ctx.work_item_id, user_authorization=ctx.opts["--authorization"])
        except Exception as exc:
            raise with_evidence(exc)
        return "cleared", {"witness": witness}, None
    return run


#: The stages the review steps admit; slice A2d added the implementation stage (`steps_a2d`).
REVIEW_STAGES = ("plan", "implementation")
STEPS = (
    Step("review", "context", {ITEM: Opt(), STAGE: Opt(True, choices=REVIEW_STAGES)}, review_context),
    Step("review", "record-local", {ITEM: Opt(), STAGE: Opt(True, choices=REVIEW_STAGES), "--verdict-file": Opt(True),
                                    "--attribution": Opt(repeat=True, only_stage="implementation")},
         review_record_local),
    Step("review", "ingest-manual", {ITEM: Opt(), STAGE: Opt(True, choices=REVIEW_STAGES), "--verdict-file": Opt(),
                                     "--two-stage-only": Opt(choices=("true", "false")), "--run-ref": Opt(),
                                     "--attribution": Opt(repeat=True, only_stage="implementation")},
         review_ingest_manual),
    Step("review", "apply-check", {ITEM: Opt(), STAGE: Opt(True, choices=("plan",))}, review_apply_check),
    Step("amendment", "request", {ITEM: Opt(True), "--confirmation": Opt(True), "--reason": Opt(True),
                                  "--attribution": Opt(repeat=True)}, amendment_request),
    Step("amendment", "clear-witness", {ITEM: Opt(True), "--authorization": Opt(True)},
         amendment_clear(ws.clear_amendment_witness)),
    Step("amendment", "clear-resolution", {ITEM: Opt(True), "--authorization": Opt(True)},
         amendment_clear(ws.clear_amendment_resolution)),
)
