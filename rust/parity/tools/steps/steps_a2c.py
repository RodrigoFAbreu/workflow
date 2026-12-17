"""Reference implementation steps for slice A2c."""
from step import InvalidRequest, Opt, Refusal, Step, ws
from steps_a2a import commit_message_argv, fp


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
    claim_existed = ws.resolve_claim(root, item) is not None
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
    fields = {
        "outcome": outcome, "checkpoint_id": checkpoint, "owner_token": token,
        "start_commit": start_commit,
    }
    if outcome == ws.RESUME and not claim_existed:
        fields["adopted_claim"] = True
    if outcome in (ws.FRESH, ws.NO_CHECKPOINT) and claim_existed:
        fields["released_claim"] = True
    return outcome, fields, None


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


def generation_item(ctx):
    path = ctx.repo_root / ws.DEFAULT_STATE_PATH
    ctx.state = ws._load_json(path)
    if ctx.state is None:
        if path.exists():
            raise Refusal("StateMalformed",
                          f"{ws.DEFAULT_STATE_PATH} holds JSON null, not an object holding a "
                          "work_items object; restore it from Git")
        ctx.state = {"work_items": {}}
    if not isinstance(ctx.state, dict) or not isinstance(ctx.state.get("work_items"), dict):
        raise Refusal("StateMalformed", f"{ws.DEFAULT_STATE_PATH} is not an object holding a work_items object")
    if "--work-item" in ctx.opts:
        ctx.work_item_id, ctx.work_item_source = ctx.opts["--work-item"], "argument"
    else:
        active = ctx.state.get("active_work_item_id")
        if active is None:
            return False
        if not isinstance(active, str):
            raise Refusal("StateMalformed", f"active_work_item_id is {active!r}, not a work item id")
        ctx.work_item_id, ctx.work_item_source = active, "active"
    if ctx.work_item_id not in ctx.state["work_items"]:
        return False
    if not isinstance(ctx.work_item, dict):
        raise Refusal("StateMalformed", f"work_items[{ctx.work_item_id!r}] is not an object")
    return True


def stage_item(ctx):
    ws._stage_state_for_commit(ctx.repo_root, ctx.work_item_id)


def generation_trailers(ctx, revision, superseded):
    trailers = [f"Workflow-Bundle-Generation-Record: {ctx.work_item_id}/{revision}", item_trailer(ctx)]
    if superseded is not None:
        trailers.append(f"Workflow-Supersedes: {superseded}")
    return trailers


def record_generation(ctx):
    if not generation_item(ctx):
        return "skipped", {"skipped": "no_state_entry"}, None
    root, item = ctx.repo_root, ctx.work_item_id
    stage, key = ctx.opts["--stage"], ctx.opts.get("--applied-pr-key")
    fp.assert_bundle_not_rejected(root, item)
    head = ws._head_sha(root)
    outcome, superseded = ("ordinary", None)
    if stage == "post-fix" and key is None:
        outcome, superseded = ws.resolve_bundle_generation_outcome(
            root, ctx.work_item, base_commit=ctx.work_item["base_commit"], head=head
        )

    def record(state):
        updated = ws.record_bundle_generation(state, item, stage=stage, head=head,
                                              now=ctx.now, outcome=outcome)
        if key is not None:
            updated = ws.mark_pr_key_applied(updated, item, key, ctx.now)
        return updated

    state = ws.state_transaction(root, record)
    stage_item(ctx)
    record = state["work_items"][item]
    sha = commit(ctx, f"chore(workflow): bundle record-generation {item}",
                 generation_trailers(ctx, record["implementation_revision"], superseded))
    ws.validate_bundle_generation_record_commit(root, sha, item)
    return "recorded", {
        "implementation_revision": record["implementation_revision"], "phase": record["phase"],
        "reviewed_implementation_head": record["reviewed_implementation_head"],
        "outcome": outcome, "superseded": superseded,
    }, sha


def resume(ctx):
    item, root = explicit_item(ctx), ctx.repo_root
    text = ctx.opts.get("--confirmation")
    ws.validate_user_only_confirmation(text, work_item_id=item, stage="resumption")
    if "\n" in text or "\r" in text:
        raise InvalidRequest(None, "--confirmation must be one line")
    try:
        ws.resume_implementation(root, item, ctx.now, text)
    except ws.LifecycleRefusalError as exc:
        if exc.evidence is not None:
            raise Refusal(type(exc).__name__, str(exc), getattr(exc, "code", None), exc.evidence) from exc
        raise
    stage_item(ctx)
    sha = commit(ctx, f"chore(workflow): impl resume {item}", [item_trailer(ctx)],
                 body=f"Resume-Confirmation: {text}")
    ws.assert_gate_policy_fields_unchanged_or_tightened(root, sha)
    return "resumed", {
        "from": "AWAITING_FUNCTIONAL_REVIEW", "to": "IMPLEMENTING", "technical_approval": "STALE",
    }, sha


def verify_provenance(ctx, head):
    return ws.verify_implementation_provenance_recovery(
        ctx.repo_root, ctx.work_item, base_commit=ctx.work_item["base_commit"], head=head,
    )


def provenance_diagnose(ctx):
    root, item = ctx.repo_root, ctx.work_item
    head = ws._head_sha(root)
    superseded = verify_provenance(ctx, head)
    excluded = [
        {"sha": sha, "subject": ws._run(["git", "log", "-1", "--format=%s", sha], cwd=root).strip()}
        for sha in ws._generation_record_interval_first_parent_members(root, superseded, head)
    ]
    return "recoverable", {
        "t": superseded, "head": head, "excluded_commits": excluded,
        "reviewed_implementation_head": item["reviewed_implementation_head"],
        "implementation_revision": item["implementation_revision"],
    }, None


def provenance_recover(ctx):
    item, root = explicit_item(ctx), ctx.repo_root
    superseded = verify_provenance(ctx, ws._head_sha(root))
    ws.validate_implementation_provenance_recovery_confirmation(
        ctx.opts.get("--confirmation"), work_item_id=item, superseded_commit=superseded,
    )
    state = ws.state_transaction(
        root, lambda state: ws.apply_implementation_provenance_recovery(state, item, ctx.now)
    )
    stage_item(ctx)
    revision = state["work_items"][item]["implementation_revision"]
    sha = commit(ctx, f"chore(workflow): impl provenance-recover {item}",
                 generation_trailers(ctx, revision, superseded))
    return "recovered", {
        "recovery_commit": sha, "superseded": superseded, "implementation_revision": revision,
    }, sha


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
    Step("bundle", "record-generation", {
        "--work-item": Opt(), "--stage": Opt(required=True, choices=("implementation", "post-fix")),
        "--applied-pr-key": Opt(), "--attribution": Opt(repeat=True),
    }, record_generation, item=False),
    Step("impl", "resume", {
        "--work-item": Opt(), "--confirmation": Opt(), "--attribution": Opt(repeat=True),
    }, resume),
    Step("impl", "provenance-diagnose", {"--work-item": Opt()}, provenance_diagnose),
    Step("impl", "provenance-recover", {
        "--work-item": Opt(), "--superseded": Opt(required=True),
        "--confirmation": Opt(), "--attribution": Opt(repeat=True),
    }, provenance_recover),
)
