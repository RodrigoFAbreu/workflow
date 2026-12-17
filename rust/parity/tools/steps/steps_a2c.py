"""Reference implementation steps for slice A2c."""
from step import Opt, Refusal, Step, ws
from steps_a2a import commit_message_argv


def entry_check(ctx):
    status = ws.implementing_entry_status(ctx.repo_root, ctx.work_item, ctx.work_item["base_commit"])
    return "checked", {"status": status}, None


def registry(ctx):
    return ws._load_json(
        ctx.repo_root / f"docs/ai-workflow/registry/{ctx.work_item_id}-registry.json"
    )


def start(ctx):
    root, item, now = ctx.repo_root, ctx.work_item_id, ctx.now
    selected = ws.select_next_checkpoint(ctx.work_item, registry(ctx))
    try:
        outcome, checkpoint, token = ws.resolve_checkpoint_ownership(
            root, ctx.work_item, item, selected, now=now
        )
        start_commit = ctx.work_item.get("checkpoints", {}).get(checkpoint, {}).get("start_commit")
        if outcome in (ws.FRESH, ws.CONTINUE_CLAIM):
            if outcome == ws.FRESH:
                ws.write_worktree_identity(root, item, now=now)
                token = ws.claim_checkpoint(root, item, checkpoint, now=now)["owner_token"]
            with ws.owner_mutation(
                root, item, token, checkpoint_id=checkpoint,
                step="1d", step_class=ws.DESTRUCTIVE, now=now
            ):
                ws.write_worktree_identity(root, item, now=now)
                start_commit = ws._run(["git", "rev-parse", "HEAD"], cwd=root).strip()
                ws.state_transaction(root, lambda state: ws.transition_checkpoint_in_progress(
                    state, item, checkpoint, start_commit=start_commit, now=now
                ))
    except Exception as exc:
        evidence = getattr(exc, "ownership_evidence", getattr(exc, "evidence", None))
        if evidence is not None and type(exc).__module__ == ws.__name__:
            raise Refusal(type(exc).__name__, str(exc), getattr(exc, "code", None), evidence) from exc
        raise
    return outcome, {
        "outcome": outcome, "checkpoint_id": checkpoint, "owner_token": token,
        "start_commit": start_commit,
    }, None


def commit(ctx, subject, trailers, body=None):
    argv = commit_message_argv(subject, trailers, ctx.opts.get("--attribution", []))
    if body is not None:
        argv[5:5] = ["-m", body]
    ws._run(argv, cwd=ctx.repo_root)
    return ws._head_sha(ctx.repo_root)


def checkpoint_complete(ctx):
    root, item, now = ctx.repo_root, ctx.work_item_id, ctx.now
    checkpoint, token = ctx.opts["--checkpoint"], ctx.opts["--owner-token"]
    reg = registry(ctx)
    with ws.owner_mutation(
        root, item, token, checkpoint_id=checkpoint,
        step="1f-commit", step_class=ws.DESTRUCTIVE, now=now
    ):
        state = ws.state_transaction(root, lambda state: ws.complete_checkpoint(
            state, item, checkpoint, reg, now=now, repo_root=root
        ))
        ws._run(["git", "--literal-pathspecs", "add", "--", ws.DEFAULT_STATE_PATH.as_posix(),
                 *ctx.opts.get("--stage-path", [])], cwd=root)
        sha = commit(ctx, f"chore(workflow): checkpoint complete {item}", [
            f"Workflow-Checkpoint: {checkpoint}", f"Workflow-Work-Item: {item}",
        ])
        ws.assert_gate_policy_fields_unchanged_or_tightened(root, sha)
    if ws.committed_checkpoint_status(root, item, checkpoint) != "COMPLETE":
        raise Refusal("CompletionNotDurableError",
                      f"checkpoint {checkpoint} of {item} is not COMPLETE in committed state")
    ws.release_checkpoint(root, item, checkpoint, owner_token=token, now=now)
    return "completed", {
        "checkpoint_id": checkpoint, "released": True, "phase": state["work_items"][item]["phase"],
    }, sha


def explicit_item(ctx):
    if "--work-item" not in ctx.opts:
        raise Refusal("WorkItemRequired", "an explicit --work-item is required")
    return ctx.work_item_id


def checkpoint_takeover(ctx):
    item = explicit_item(ctx)
    try:
        claim = ws.take_over_claim(
            ctx.repo_root, item, ctx.opts["--checkpoint"], now=ctx.now,
            user_authorization=ctx.opts.get("--authorization"),
            guard_release_authorization=ctx.opts.get("--guard-release-authorization"),
        )
    except ws.LifecycleRefusalError as exc:
        if exc.evidence is not None:
            raise Refusal(type(exc).__name__, str(exc), getattr(exc, "code", None), exc.evidence) from exc
        raise
    return "taken_over", {"claim": claim}, None


def checkpoint_observe_start(ctx):
    item, checkpoint = explicit_item(ctx), ctx.opts["--checkpoint"]
    observed = ws.observe_checkpoint_start_release(ctx.repo_root, item, checkpoint)
    if observed["claim_ref"] is not None:
        observed["confirmation_sentence"] = ws.checkpoint_start_release_confirmation(
            item, checkpoint, observed["claim_ref"]
        )
    return "observed", observed, None


def checkpoint_release_start(ctx):
    item, checkpoint = explicit_item(ctx), ctx.opts["--checkpoint"]
    observed = ws.release_checkpoint_start_confirmed(
        ctx.repo_root, item, checkpoint, user_confirmation=ctx.opts.get("--confirmation"), now=ctx.now
    )
    return "released", {**observed, "released": True}, None


def stage_whole_state(ctx):
    ws._run(["git", "add", "--", ws.DEFAULT_STATE_PATH.as_posix()], cwd=ctx.repo_root)


def item_trailer(ctx):
    return f"Workflow-Work-Item: {ctx.work_item_id}"


def enter_self_review(ctx):
    root, item, reg = ctx.repo_root, ctx.work_item_id, registry(ctx)
    transitioned = False

    def enter(state):
        nonlocal transitioned
        updated = ws.enter_self_reviewing_implementation(state, item, reg, now=ctx.now)
        transitioned = updated is not state
        return updated

    ws.state_transaction(root, enter)
    sha = None
    if transitioned:
        stage_whole_state(ctx)
        sha = commit(ctx, f"chore(workflow): impl enter-self-review {item}", [item_trailer(ctx)])
        ws.assert_gate_policy_fields_unchanged_or_tightened(root, sha)
    return ("entered" if sha else "noop"), {"transitioned": transitioned}, sha


STEPS = (
    Step("impl", "entry-check", {"--work-item": Opt()}, entry_check),
    Step("checkpoint", "start", {"--work-item": Opt()}, start),
    Step("checkpoint", "complete", {
        "--work-item": Opt(), "--checkpoint": Opt(required=True), "--owner-token": Opt(required=True),
        "--stage-path": Opt(repeat=True), "--attribution": Opt(repeat=True),
    }, checkpoint_complete),
    Step("checkpoint", "takeover", {
        "--work-item": Opt(), "--checkpoint": Opt(required=True),
        "--authorization": Opt(), "--guard-release-authorization": Opt(),
    }, checkpoint_takeover),
    Step("checkpoint", "observe-start", {
        "--work-item": Opt(), "--checkpoint": Opt(required=True),
    }, checkpoint_observe_start),
    Step("checkpoint", "release-start", {
        "--work-item": Opt(), "--checkpoint": Opt(required=True), "--confirmation": Opt(),
    }, checkpoint_release_start),
    Step("impl", "enter-self-review", {
        "--work-item": Opt(), "--attribution": Opt(repeat=True),
    }, enter_self_review),
)
