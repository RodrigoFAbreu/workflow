"""A2f reference steps composed from the frozen PR, policy, retention and retirement bodies."""

import datetime
import json
import os
import re

import workflow_forge as forge
import workflow_gate_policy as gp
import workflow_retention as rt
import workflow_state as ws

from step import InvalidRequest, Opt, Refusal, Step
from steps_a2a import commit_message_argv

ITEM = "--work-item"
KEY = "--key"
CONFIRMATION = "--confirmation"
ATTRIBUTION = "--attribution"
MODE = "--mode"
MODES = ("archive_then_remove", "remove_only")
ID = r"[a-z0-9][a-z0-9_-]{0,63}"


def forge_kwargs():
    canned = os.environ.get("PARITY_A2F_FORGE")
    if canned is None:
        return {}
    fixture = json.loads(canned)
    replies = fixture["run"]

    def run(argv, timeout):
        response, failure = {"pr": ("stdout", "fails"),
                             "repo": ("owner_stdout", "owner_fails")}[argv[1]]
        if failure in replies:
            raise getattr(forge, replies.get("fails_class", "ForgeUnavailableError"))(replies[failure])
        return replies.get(response, replies["stdout"])

    return {"run": run, "resolve": lambda root: fixture["resolve"]}


def begin_review(ctx):
    outcome = ws.begin_pr_review(ctx.repo_root, ctx.work_item_id, now=ctx.now, **forge_kwargs())
    result = outcome["result"]
    if result not in ("reopened", "already_reopened", "nothing_to_apply", "pr_fact_refreshed"):
        raise Refusal("EvidenceRefusedError", result, code=result, evidence=outcome)
    return result, {key: value for key, value in outcome.items() if key != "result"}, None


def mark_applied(ctx):
    key = ctx.opts[KEY]
    changed = False

    def mutate(state):
        nonlocal changed
        updated = ws.mark_pr_key_applied(state, ctx.work_item_id, key, ctx.now)
        changed = updated != state
        return updated

    ws.state_transaction(ctx.repo_root, mutate)
    return ("applied" if changed else "already_applied"), {"key": key}, None


def preview_policy(ctx):
    return "preview", ws.gate_policy_adoption_preview(ctx.repo_root), None


def adopt_policy(ctx):
    root, confirmation = ctx.repo_root, ctx.opts[CONFIRMATION]
    attribution = ctx.opts.get(ATTRIBUTION, [])
    if attribution:
        # The frozen writer's transaction and validator, with the step commit paragraph.
        preview = ws.gate_policy_adoption_preview(root)
        gp.validate_gate_policy_confirmation(confirmation, preview["digest"])
        ws._assert_index_clean_apart_from_state(root)
        ws.state_transaction(root, lambda state: ws.record_gate_policy_adoption(
            state, policy=preview["policy"], confirmation=confirmation, now=ctx.now,
            lowered=preview["lowered"]))
        ws._stage_state_for_commit(root, ws.GATE_POLICY_ADOPTION_SCOPE)
        msg = commit_message_argv(f"chore: adopt gate policy {preview['digest_prefix']}",
                                  [f"{ws.GATE_POLICY_ADOPTION_TRAILER}: {preview['digest']}"],
                                  attribution)
        ws._run(msg, cwd=root)
        commit = ws._head_sha(root)
        ws.validate_gate_policy_adoption_commit(root, commit)
        gp.clear_caches()
    else:
        commit = ws.adopt_gate_policy(root, confirmation=confirmation, now=ctx.now)
    state = ws._load_json(root / ws.DEFAULT_STATE_PATH) or {}
    effective = gp.effective_policy(root, state)
    adoption = state["gate_policy_adoption"]
    return "adopted", {
        "commit_sha": commit, "digest": adoption["sha256"], "lowered": adoption["lowered"],
        "effective_policy": effective["policy"], "source": effective["source"],
        "adoption_merge": effective["adoption_merge"],
        "recovered": False,
    }, commit


def check_id(item):
    if re.fullmatch(ID, item) is None:
        raise ValueError(f"invalid work item id {item!r}")


def retention_args(ctx, apply, ids):
    try:
        for item in ids:
            check_id(item)
        seen = set()
        for item in ids:
            if item in seen:
                raise ValueError(f"duplicate work item id {item!r}")
            seen.add(item)
        try:
            now = datetime.datetime.fromisoformat(ctx.now)
            if now.tzinfo is None:
                raise ValueError
        except ValueError:
            raise ValueError(f"--now {ctx.now!r} is not an aware ISO8601 timestamp") from None
    except ValueError as exc:
        raise InvalidRequest(None, str(exc)) from None
    return {"now": now, "apply": apply, **forge_kwargs()}


def retention_result(call, *args, **kwargs):
    try:
        return call(*args, **kwargs)
    except rt.RetentionError as exc:
        raise Refusal("RetentionError", exc.message, code=exc.code,
                      evidence={"next_step": exc.next_step}) from None


def retention_view(call, root, item, options):
    try:
        return call(root, item, **options), None
    except rt.RetentionError as exc:
        return {"code": exc.code, "message": exc.message, "next_step": exc.next_step}, exc.code


def preview_archive(ctx):
    item = ctx.opts[ITEM]
    options = retention_args(ctx, False, [item])
    archive, ac = retention_view(rt.archive_item, ctx.repo_root, item, options)
    remove, rc = retention_view(rt.remove_item, ctx.repo_root, item, options)
    views = {"archive_preview": archive, "remove_preview": remove}
    if (ac, rc) == (None, "not_archived"):
        mode = MODES[0]
    elif (ac, rc) == ("already_archived", None):
        mode = MODES[1]
    else:
        raise Refusal("RetentionError", "archive and remove previews do not admit an apply mode",
                      code=rc if rc in ("archive_foreign", "archive_unproven") else ac or rc,
                      evidence=views)
    ctx.work_item_id, ctx.work_item_source = item, "argument"
    return "preview", {"mode": mode, **views}, None


def confirmation_rejected():
    raise Refusal("UserConfirmationRejectedError",
                  "confirmation does not name this retention operation")


def apply_archive(ctx):
    item = ctx.opts[ITEM]
    options = retention_args(ctx, True, [item])
    mode = ctx.opts[MODE]
    confirmation = " ".join(ctx.opts[CONFIRMATION].split())
    if not re.search(rf"archive and remove the review folder of {re.escape(item)}(?![A-Za-z0-9_-])",
                     confirmation, re.I):
        confirmation_rejected()
    archive = (retention_result(rt.archive_item, ctx.repo_root, item, **options)
               if mode == MODES[0] else None)
    remove = retention_result(rt.remove_item, ctx.repo_root, item, **options)
    ctx.work_item_id, ctx.work_item_source = item, "argument"
    return "removed", {"mode": mode, "archive": archive, "remove": remove}, None


def prune(ctx):
    ids = ctx.opts[ITEM]
    confirmation = ctx.opts.get(CONFIRMATION)
    options = retention_args(ctx, confirmation is not None, ids)
    if confirmation is not None:
        matches = re.findall(rf"prune the archives ({ID}(?:, {ID})*)\.",
                             " ".join(confirmation.split()), re.I)
        if not matches or any(set(match.lower().split(", ")) != set(ids) for match in matches):
            confirmation_rejected()
    result = retention_result(rt.prune_archives, ctx.repo_root, ids, **options)
    return ("pruned" if options["apply"] else "preview"), {"prune": result}, None


def retire(ctx):
    root, item, confirmation = ctx.repo_root, ctx.work_item_id, ctx.opts[CONFIRMATION]
    ws.state_transaction(root, lambda state: ws.retire_legacy_work_item(
        state, item, ctx.now, confirmation))
    ws._stage_state_for_commit(root, item)
    msg = commit_message_argv(f"chore(workflow): legacy retire {item}",
                              [f"Workflow-Legacy-Retirement: {item}", f"Workflow-Work-Item: {item}"],
                              ctx.opts.get(ATTRIBUTION, []))
    msg[5:5] = ["-m", "Retirement-Confirmation: " + " ".join(confirmation.split())]
    ws._run(msg, cwd=root)
    commit = ws._head_sha(root)
    ws.assert_gate_policy_fields_unchanged_or_tightened(root, commit)
    ws.validate_legacy_retirement_commit(root, commit, item)
    return "retired", {
        "commit_sha": commit, "phase": "MILESTONE_COMPLETE",
        "technical_approval_basis": "LEGACY_V1", "recovered": False,
    }, commit


STEPS = (
    Step("pr", "begin-review", {ITEM: Opt(required=True)}, begin_review),
    Step("pr", "mark-applied", {ITEM: Opt(required=True), KEY: Opt(required=True)}, mark_applied),
    Step("policy", "preview", {}, preview_policy, item=False),
    Step("policy", "adopt", {CONFIRMATION: Opt(required=True), ATTRIBUTION: Opt(repeat=True)},
         adopt_policy, item=False),
    Step("archive", "preview", {ITEM: Opt(required=True)}, preview_archive, item=False),
    Step("archive", "apply", {ITEM: Opt(required=True), MODE: Opt(required=True, choices=MODES),
                             CONFIRMATION: Opt(required=True)}, apply_archive, item=False),
    Step("archive", "prune", {ITEM: Opt(required=True, repeat=True), CONFIRMATION: Opt()},
         prune, item=False),
    Step("legacy", "retire", {ITEM: Opt(required=True), CONFIRMATION: Opt(required=True),
                              ATTRIBUTION: Opt(repeat=True)}, retire),
)
