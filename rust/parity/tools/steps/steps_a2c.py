"""Reference implementation steps for slice A2c."""
from step import Opt, Refusal, Step, ws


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


STEPS = (
    Step("impl", "entry-check", {"--work-item": Opt()}, entry_check),
    Step("checkpoint", "start", {"--work-item": Opt()}, start),
)
