"""A2e reference steps composed from the frozen functional and acceptance bodies."""

import json
import os
from pathlib import Path
import subprocess
import sys

import workflow_backlog as backlog
import workflow_fingerprint as fp
import workflow_state as ws

from step import Opt, Refusal, Step
from steps_a2a import commit_message_argv, gate_satisfy as satisfy_implementation

ITEM = "--work-item"
ATTRIBUTION = "--attribution"
STAGE = "--stage"
MILESTONE = "docs/ACTIVE_MILESTONE.md"
FUNCTIONAL = "AWAITING_FUNCTIONAL_REVIEW"
COMPLETE = "MILESTONE_COMPLETE"


def git(ctx, *argv):
    return ws._run(["git", *argv], cwd=ctx.repo_root)


def blob(ctx, path):
    return git(ctx, "hash-object", "--", path).strip()


def legacy_adopt(ctx):
    wi, root = ctx.work_item_id, ctx.repo_root
    adopted = ctx.work_item.get("phase") == "LEGACY_READY"
    state = ctx.state
    if adopted:
        path = fp.artifacts_path_for_work_item(wi)
        state = ws.state_transaction(root, lambda state: ws.promote_legacy_work_item(
            state, root, work_item_id=wi,
            required_active_milestone_substring=ctx.opts["--required-active-milestone-substring"],
            artifacts_path=path, now=ctx.now))
    item = state["work_items"][wi]
    return ("adopted" if adopted else "skipped"), {
        "adopted": adopted, "governing_workflow_version": item.get("governing_workflow_version"),
        "phase": item.get("phase"),
    }, None


def checklist_evidence(ctx):
    item = ctx.work_item
    return ws.discover_current_functional_checklist_evidence(
        ctx.repo_root, ctx.work_item_id, item["base_commit"], head="HEAD",
        implementation_revision=item.get("implementation_revision"))


def functional_evidence(ctx):
    item = ctx.work_item
    phase = item.get("phase")
    if phase != FUNCTIONAL:
        raise Refusal("phase_not_awaiting_functional_review",
                      f"{ctx.work_item_id} is in {phase}; functional review requires {FUNCTIONAL}")
    revision = item.get("implementation_revision")
    evidence = checklist_evidence(ctx)
    if evidence is None:
        raise Refusal("no_checklist_evidence",
                      f"no functional checklist evidence for {ctx.work_item_id}/{revision}; "
                      "run /prepare-functional-review")
    commit, recorded = evidence["commit_sha"], evidence["blob"]
    live = blob(ctx, MILESTONE)
    if live != recorded:
        raise Refusal("checklist_blob_mismatch",
                      "the functional checklist changed; rerun /prepare-functional-review",
                      evidence={"recorded_blob": recorded, "live_blob": live})
    approval = item.get("technical_approval")
    return "evidence", {
        "phase": phase, "base_commit": item["base_commit"], "implementation_revision": revision,
        "evidence": {"commit_sha": commit, "blob": recorded}, "live_blob": live,
        "blob_matches": True, "technical_approval_status": (approval or {}).get("status"),
    }, None


def checklist_commit(ctx):
    wi = ctx.work_item_id
    live = blob(ctx, MILESTONE)
    revision = ctx.work_item.get("implementation_revision")
    evidence = checklist_evidence(ctx)
    commit = None
    if evidence is not None and evidence["blob"] == live:
        mode, sha = "reused", evidence["commit_sha"]
    else:
        at_head = subprocess.run(["git", "rev-parse", f"HEAD:{MILESTONE}"], cwd=ctx.repo_root,
                                 capture_output=True, text=True)
        unchanged = at_head.returncode == 0 and at_head.stdout.strip() == live
        trailers = [f"Workflow-Functional-Checklist: {wi}/{revision}/{live}",
                    f"Workflow-Work-Item: {wi}"]
        argv = commit_message_argv(f"chore(workflow): functional checklist-commit {wi}",
                                   trailers, ctx.opts.get(ATTRIBUTION, []))
        if unchanged:
            argv.append("--allow-empty")
        git(ctx, "add", "--", MILESTONE)
        ws._run(argv + ["--only", "--", MILESTONE], cwd=ctx.repo_root)
        mode, sha = ("empty" if unchanged else "created"), ws._head_sha(ctx.repo_root)
        commit = sha
    directory = fp.ensure_feedback_dir(ctx.repo_root, wi)
    return mode, {
        "mode": mode, "commit_sha": sha, "blob": live, "implementation_revision": revision,
        "feedback_dir": directory.as_posix(),
        "functional_review_path": (directory / "FUNCTIONAL_REVIEW.md").as_posix(),
        "next_steps": ["/accept-milestone", "/milestone-implement", "/apply-functional-review"],
    }, commit


def findings(ctx):
    paths = fp.resolve_feedback_path_contract(ctx.repo_root, ctx.work_item_id)
    path = paths["functional_review_path"]
    if not (ctx.repo_root / path).exists():
        raise Refusal("findings_missing", f"no functional review findings at {path}")
    return paths


def begin_apply(ctx):
    item = ctx.work_item
    if item.get("phase") == COMPLETE:
        raise Refusal("work_item_terminal", f"{ctx.work_item_id} is already {COMPLETE}")
    config = ws.load_config(ctx.repo_root)
    paths = findings(ctx)
    fp.assert_functional_review_not_already_consumed(ctx.repo_root, ctx.work_item_id)
    return "ready", {
        "has_state_entry": True, "phase": item.get("phase"),
        "governing_workflow_version": item.get("governing_workflow_version"),
        "feedback_dir": paths["feedback_dir"], "functional_review_path": paths["functional_review_path"],
        "findings_present": True, "config_default_version": config.get("default_workflow_version"),
    }, None


def consume(ctx):
    fp.ensure_feedback_dir(ctx.repo_root, ctx.work_item_id)
    findings(ctx)
    fp.mark_functional_review_consumed(ctx.repo_root, ctx.work_item_id)
    marker = fp.resolve_functional_review_consumed_marker_path(ctx.repo_root, ctx.work_item_id)
    return "consumed", {"marker_path": marker.as_posix(),
                        "blob": (ctx.repo_root / marker).read_text().strip()}, None


def remediation_preflight(ctx):
    version = ws.assert_default_admits_new_work_item(ws.load_config(ctx.repo_root))
    return "ready", {"governing_workflow_version": version}, None


def create_child(ctx):
    config = ws.load_config(ctx.repo_root)
    parent = ctx.work_item_id
    base = ws._head_sha(ctx.repo_root)
    child = None

    def mutate(state):
        nonlocal child
        state, child = ws.create_remediation_child_work_item(
            state, config, parent_work_item_id=parent, plan_path=ctx.opts["--plan-path"],
            registry_path="", base_commit=base, now=ctx.now)
        state["work_items"][child]["registry_path"] = f"docs/ai-workflow/registry/{child}-registry.json"
        if "--applied-pr-key" in ctx.opts:
            state = ws.mark_pr_key_applied(state, parent, ctx.opts["--applied-pr-key"], ctx.now)
        return state

    state = ws.state_transaction(ctx.repo_root, mutate)
    return "created", {
        "child_work_item_id": child, "parent": parent,
        "governing_workflow_version": state["work_items"][child]["governing_workflow_version"],
    }, None


def mark_stale(ctx):
    root, wi = ctx.repo_root, ctx.work_item_id
    state = ws.state_transaction(root, lambda state: ws.mark_technical_approval_stale(state, wi, ctx.now))
    ws._stage_state_for_commit(root, wi)
    commit = None
    if git(ctx, "diff", "--cached", "--name-only"):
        argv = commit_message_argv(f"chore(workflow): gate mark-stale {wi}", [],
                                   ctx.opts.get(ATTRIBUTION, []))
        ws._run(argv[:-2], cwd=root)
        commit = ws._head_sha(root)
    return ("stale" if commit else "nothing_to_commit"), {
        "state_revision": state["work_items"][wi]["state_revision"],
        "committed": commit is not None, "commit_sha": commit,
    }, commit


def confirmation(ctx):
    ws.validate_user_confirmation(ctx.opts["--confirmation"], work_item_id=ctx.work_item_id,
                                  stage="acceptance")


def is_child(item):
    return bool(item.get("parent_work_item_id"))


def run_backlog(command, *args):
    try:
        return command(*args)
    except backlog.BacklogError as exc:
        raise Refusal("BacklogError", str(exc), exc.code, {"next_step": exc.next_step}) from exc


def backlog_preflight(ctx):
    if is_child(ctx.work_item):
        return {"declared": False}
    return run_backlog(backlog.cmd_preflight_accept, ctx.repo_root, ctx.work_item_id)


def forge_kwargs():
    canned = os.environ.get("PARITY_A2E_FORGE")
    if canned is None:
        return {}
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "adapters"))
    from wrappers._common import _g5f_forge
    fixture = json.loads(canned)
    kwargs, _observe = _g5f_forge(fixture["run"], fixture["resolve"])
    return kwargs


def accept_preflight(ctx):
    root, wi, item = ctx.repo_root, ctx.work_item_id, ctx.work_item
    phase = item.get("phase")
    if phase == COMPLETE:
        raise Refusal("CompletionPhaseNotReachableError", f"{wi} is already {COMPLETE}",
                      "work_item_terminal")
    confirmation(ctx)
    terminal, outstanding = ws.resolve_own_registry_completion_status(root, item)
    if not ws.milestone_complete_gate_reachable(phase=phase, is_terminal=terminal):
        raise Refusal("CompletionPhaseNotReachableError",
                      f"the phase is {phase}; the acceptance stage needs "
                      "AWAITING_FUNCTIONAL_REVIEW or AWAITING_USER_ACCEPTANCE",
                      "phase_not_reachable", {"phase": phase, "outstanding_checkpoint_id": outstanding})
    ws.assert_finding_dispositions_recorded(root, ctx.state, wi)
    preflight = backlog_preflight(ctx)
    pr = ws.assert_human_acceptance_pr_approved(root, wi, now=ctx.now, **forge_kwargs())
    return "ready", {"ready": True, "is_remediation_child": is_child(item),
                     "backlog": preflight, "pr_approved": pr}, None


def accept_complete(ctx):
    confirmation(ctx)
    root, wi = ctx.repo_root, ctx.work_item_id
    reset = False

    def mutate(state):
        nonlocal reset
        reset = state.get("active_work_item_id") == wi
        return ws.complete_work_item(state, wi, ctx.now, repo_root=root)

    state = ws.state_transaction(root, mutate)
    return "completed", {"phase": COMPLETE, "is_remediation_child": is_child(state["work_items"][wi]),
                         "active_work_item_reset": reset}, None


def gate_satisfy(ctx):
    if ctx.opts[STAGE] in ("plan", "implementation"):
        return satisfy_implementation(ctx)
    backlog_preflight(ctx)
    satisfied = ws.satisfy_acceptance_gate(ctx.repo_root, ctx.work_item_id, now=ctx.now, **forge_kwargs())
    return "satisfied", {"stage": "acceptance", **satisfied}, None


def stage_completion(ctx, head):
    root, wi = ctx.repo_root, ctx.work_item_id
    path = ws.DEFAULT_STATE_PATH.as_posix()
    if not isinstance(head, dict) or not head:
        ws._stage_state_for_commit(root, wi)
        return
    expected = ws._scoped_state_from(head, ctx.state, wi)
    clears_active = head.get("active_work_item_id") == wi and "active_work_item_id" in ctx.state \
        and ctx.state["active_work_item_id"] is None
    if clears_active:
        expected["active_work_item_id"] = None
    staged = subprocess.run(["git", "show", f":{path}"], cwd=root, capture_output=True, text=True)
    if staged.returncode == 0:
        try:
            staged_state = json.loads(staged.stdout)
        except ValueError:
            pass
        else:
            if staged_state == expected:
                return
    if not clears_active:
        ws._stage_state_for_commit(root, wi)
        return
    if git(ctx, "diff", "--name-only", "--cached", "HEAD", "--", path):
        raise ws.DirtyIndexBeforeStagingError(
            f"{path} is already staged and differs from HEAD before scoped staging ran "
            "-- resolve or unstage it first")
    if expected == ctx.state:
        git(ctx, "add", "--", path)
        return
    head_entry = ws._blob_mode_and_sha_at_commit(root, "HEAD", path)
    mode = head_entry[0] if head_entry else "100644"
    sha = subprocess.run(["git", "hash-object", "-w", "--stdin"], cwd=root, check=True,
                         input=ws._serialize_state(expected), capture_output=True).stdout.decode().strip()
    git(ctx, "update-index", "--add", "--cacheinfo", f"{mode},{sha},{path}")


def accept_finish(ctx):
    root, wi = ctx.repo_root, ctx.work_item_id
    head = ws._read_json_at_commit_or_empty(root, "HEAD", ws.DEFAULT_STATE_PATH)
    if (ctx.work_item.get("phase") != COMPLETE
            or head.get("work_items", {}).get(wi, {}).get("phase") == COMPLETE):
        raise Refusal("NoPendingAcceptance", f"{wi} has no uncommitted {COMPLETE} transition")
    trailers = [f"Workflow-Work-Item: {wi}"]
    if ctx.opts.get("--policy") == "true":
        trailer = ws.acceptance_satisfied_by_trailer(ctx.work_item.get("acceptance_satisfaction"))
        trailers.append(f"Workflow-Gate-Satisfied-By: {trailer}")
    accepted = {"declared": False} if is_child(ctx.work_item) else run_backlog(
        backlog.cmd_accept, root, wi, ctx.opts.get("--release"))
    paths = sorted((set(ctx.opts.get("--stage-path", []))
                    | {p.as_posix() for p in ws.write_finding_dispositions_record(root, ctx.state, wi)}
                    | set(accepted.get("paths", []))) - {ws.DEFAULT_STATE_PATH.as_posix()})
    if paths:
        git(ctx, "--literal-pathspecs", "add", "--", *paths)
    stage_completion(ctx, head)
    ws._run(commit_message_argv(f"chore(workflow): accept finish {wi}", trailers,
                               ctx.opts.get(ATTRIBUTION, [])), cwd=root)
    sha = ws._head_sha(root)
    return "finished", {"commit_sha": sha, "paths": [ws.DEFAULT_STATE_PATH.as_posix(), *paths],
                        "backlog": accepted}, sha


STEPS = (
    Step("legacy", "adopt", {ITEM: Opt(), "--required-active-milestone-substring": Opt(True)}, legacy_adopt),
    Step("functional", "evidence", {ITEM: Opt()}, functional_evidence),
    Step("functional", "checklist-commit", {ITEM: Opt(), ATTRIBUTION: Opt(repeat=True)}, checklist_commit),
    Step("functional", "begin-apply", {ITEM: Opt()}, begin_apply),
    Step("functional", "consume", {ITEM: Opt()}, consume),
    Step("remediation", "preflight", {}, remediation_preflight, item=False),
    Step("remediation", "create-child", {
        ITEM: Opt(), "--parent": Opt(), "--plan-path": Opt(True), "--applied-pr-key": Opt(),
    }, create_child),
    Step("gate", "mark-stale", {ITEM: Opt(), ATTRIBUTION: Opt(repeat=True)}, mark_stale),
    Step("accept", "preflight", {ITEM: Opt(True), "--confirmation": Opt(True)}, accept_preflight),
    Step("accept", "complete", {ITEM: Opt(True), "--confirmation": Opt(True)}, accept_complete),
    Step("gate", "satisfy", {ITEM: Opt(), STAGE: Opt(True, choices=("plan", "implementation", "acceptance")),
                             ATTRIBUTION: Opt(repeat=True)}, gate_satisfy),
    Step("accept", "finish", {ITEM: Opt(True), "--policy": Opt(choices=("true", "false")),
                               "--release": Opt(), "--stage-path": Opt(repeat=True),
                               ATTRIBUTION: Opt(repeat=True)}, accept_finish),
)
