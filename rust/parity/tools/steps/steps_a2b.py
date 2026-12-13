"""Slice A2b-i's reference steps: the plan authoring chain `plan entry`, `plan route`, `plan
authorize-identity-gap`, `plan sync-registry`, `plan publish` and `plan bind`.

Each is composed of the frozen functions of `scripts/` in the order its command body calls them
(`milestone-plan.md` steps 0, 1 and 3, its publication point and step 6's bind;
`apply-plan-review.md` steps 0, 5 and 7'). Nothing here reimplements a frozen check; the glue
only reads the step's input files, sequences the calls, reads results and names the refusals the
bodies name in prose. None of these steps commits: the plan stage writes no commit of its own.
"""
import json
import re
from pathlib import Path

import workflow_backlog
import workflow_fingerprint as fp
import workflow_state as ws

from step import InvalidRequest, Opt, Refusal, Step
from steps_a2a import check_governing_version

ITEM = "--work-item"
WHOLE_RE = re.compile(r"[0-9]{1,18}")
TWO_STAGE = ws.TWO_STAGE_PLAN_REVIEW_VERSIONS
#: `workflow_backlog._conflict_error`'s next step: the one `BacklogError` the declaration
#: generator raises (`declaration_conflict`).
BACKLOG_NEXT_STEP = {
    "declaration_conflict": ("move the path out of the protected area in the `backlog` key "
                             "(`docs/backlog.yaml` and `docs/ROADMAP.md` are never protected), then retry"),
}


def whole(ctx, name):
    """A `--plan-revision` value: decimal digits only, as an int."""
    text = ctx.opts[name]
    if not WHOLE_RE.fullmatch(text):
        raise InvalidRequest(None, f"{name} {text!r} is not a whole number")
    return int(text)


def revision_or_mirror(ctx):
    return whole(ctx, "--plan-revision") if "--plan-revision" in ctx.opts else ctx.work_item.get("plan_revision")


def read_input(ctx, name, kind):
    """The JSON value of an input file the step reads (`_load_json`): a path relative to the
    repository root; absent, JSON null or not of `kind` is an invalid request."""
    given = ctx.opts[name]
    value = ws._load_json(ctx.repo_root / given)
    if value is None:
        raise InvalidRequest(None, f"{name} {given!r} names no file, or a file holding JSON null")
    if not isinstance(value, kind):
        what = "an object" if kind is dict else "a list"
        raise InvalidRequest(None, f"{name} {given!r} does not hold {what}")
    return value


def with_evidence(exc):
    """A frozen refusal that carries `.evidence` (`IdentityReferenceUndecidableError`): the
    envelope's `evidence`, which the agent shows the user before `plan authorize-identity-gap`."""
    return Refusal(type(exc).__name__, str(exc), evidence=exc.evidence)


def backlog_refusal(exc):
    return Refusal("BacklogError", str(exc), code=exc.code,
                   evidence={"next_step": BACKLOG_NEXT_STEP.get(exc.code, exc.next_step)})


def as_path(value):
    return Path(value)


def argument_item(ctx):
    """A step that names a work item that need not exist yet: the envelope's id is the argument."""
    ctx.work_item_id, ctx.work_item_source = ctx.opts[ITEM], "argument"
    return ctx.work_item_id


def public_status(status):
    return {k: v for k, v in status.items() if not k.startswith("_")}


# --------------------------------------------------------------------------- entry


def plan_entry(ctx):
    """milestone-plan step 0 and apply-plan-review step 0: the terminal and governing-version
    refusals, then (two-stage items) row 1, the ready-phase withdrawal (milestone-plan only), the
    marker and the status, once."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    command = ctx.opts["--command"]
    item = ctx.work_item
    phase = item.get("phase")
    if phase in ws.TERMINAL_PHASES:
        raise Refusal("TerminalWorkItem", f"{wi!r} is at terminal phase {phase!r}; /{command} never plans or "
                                          f"revises a completed work item. Nothing was written")
    if command == "apply-plan-review":
        check_governing_version(ctx)
    gv = item.get("governing_workflow_version")
    fields = {"command": command, "governing_workflow_version": gv, "withdrawal": None,
              "marker_written": False, "status": None}
    if gv not in TWO_STAGE:
        fields["phase"] = phase
        return "inert", fields, None
    ws.assert_plan_review_entry_phase(item, wi, command="/" + command)
    if command == "milestone-plan" and phase in ws.PLAN_REVIEW_READY_PHASES:
        explicit = ctx.opts.get("--explicit-id", "false") == "true"
        ws.assert_plan_review_withdrawal_allowed(repo_root, wi, explicit_id=explicit)
        new_state = ws.state_transaction(repo_root, lambda s: ws.withdraw_plan_review(s, wi, now))
        new_item = new_state["work_items"][wi]
        fields["withdrawal"] = {"from_phase": phase, "to_phase": new_item["phase"],
                                "record": new_item["plan_review_binding"]}
    written = {}

    def marker(s):
        new = ws.ensure_plan_review_binding_marker(s, wi, now)
        written["marker"] = new is not s
        return new
    state = ws.state_transaction(repo_root, marker)
    status = ws.plan_review_publication_status(repo_root, state, wi)
    fields.update(marker_written=written["marker"], phase=state["work_items"][wi].get("phase"),
                  status=public_status(status))
    return "entered", fields, None


# --------------------------------------------------------------------------- route


def plan_route(ctx):
    """milestone-plan step 1 [2.1]: the declared-backlog collision check (its result discarded),
    then one transaction: `route_work_item` with the configuration read inside it."""
    repo_root, now, o = ctx.repo_root, ctx.now, ctx.opts
    wi = argument_item(ctx)
    revision = whole(ctx, "--plan-revision")
    try:
        ws.generate_artifacts_declarations(wi, o["--plan-path"], o["--registry-path"], o["--mapping-path"],
                                           work_item_type=o["--work-item-type"], repo_root=repo_root)
    except workflow_backlog.BacklogError as exc:
        raise backlog_refusal(exc)
    created = {}

    def route(s):
        items = s.get("work_items")
        created["v"] = not isinstance(items, dict) or wi not in items
        return ws.route_work_item(
            s, ws.load_config(repo_root), work_item_id=wi, work_item_type=o["--work-item-type"],
            work_item_kind=o["--work-item-kind"], plan_path=o["--plan-path"], registry_path=o["--registry-path"],
            plan_revision=revision, now=now, mapping_path=o["--mapping-path"], base_commit=o.get("--base-commit"),
            repo_root=repo_root)
    try:
        new_state = ws.state_transaction(repo_root, route)
    except ws.IdentityReferenceUndecidableError as exc:
        raise with_evidence(exc)
    item = new_state["work_items"][wi]
    return "routed", {"created": created["v"], "governing_workflow_version": item.get("governing_workflow_version"),
                      "phase": item.get("phase"), "plan_revision": item.get("plan_revision"),
                      "state_revision": item.get("state_revision"),
                      "active_work_item_id": new_state.get("active_work_item_id")}, None


def plan_authorize_identity_gap(ctx):
    """The one escape from `IdentityReferenceUndecidableError` (milestone-plan steps 1 and 3):
    `authorize_identity_reference_gap` with the evidence the refusal carried and the user's
    literal, never the agent's."""
    wi = argument_item(ctx)
    evidence = read_input(ctx, "--evidence-file", dict)
    checkpoint = ctx.opts.get("--checkpoint")
    record = ws.authorize_identity_reference_gap(ctx.repo_root, wi, checkpoint, now=ctx.now,
                                                 user_authorization=ctx.opts["--authorization"], evidence=evidence)
    return "authorized", {"checkpoint_id": checkpoint, "record": record}, None


# --------------------------------------------------------------------------- registry


def plan_sync_registry(ctx):
    """milestone-plan step 3 [2.1] (and its publication point's items 1 and 3; apply-plan-review
    step 5): the registry and mapping generated and written, the artifact declaration written when
    asked, the four plan-stage paths marked intent-to-add, and the table to embed."""
    repo_root, wi, item = ctx.repo_root, ctx.work_item_id, ctx.work_item
    revision = revision_or_mirror(ctx)
    checkpoints = read_input(ctx, "--checkpoints-file", list)
    requirements = read_input(ctx, "--requirements-file", dict)
    registry = ws.generate_registry(wi, revision, checkpoints)
    mapping = ws.generate_mapping(wi, requirements, registry=registry)
    try:
        ws.write_registry_and_mapping(repo_root, as_path(item["registry_path"]), as_path(item["mapping_path"]),
                                      registry, mapping)
    except ws.IdentityReferenceUndecidableError as exc:
        raise with_evidence(exc)
    artifacts = fp.artifacts_path_for_work_item(wi).as_posix()
    written = ctx.opts.get("--artifacts", "keep") == "write"
    if written:
        try:
            declarations = ws.generate_artifacts_declarations(
                wi, item["plan_path"], item["registry_path"], item["mapping_path"],
                work_item_type=item["work_item_type"], repo_root=repo_root)
        except workflow_backlog.BacklogError as exc:
            raise backlog_refusal(exc)
        target = repo_root / artifacts
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(json.dumps(declarations, indent=2) + "\n")
    ws._run(["git", "--literal-pathspecs", "add", "-N", "--", item["plan_path"], item["registry_path"],
             item["mapping_path"], artifacts], cwd=repo_root)
    return "synced", {"plan_revision": revision, "registry_path": item["registry_path"],
                      "mapping_path": item["mapping_path"], "artifacts_path": artifacts,
                      "artifacts": "written" if written else "kept",
                      "checkpoint_ids": [c["id"] for c in registry["checkpoints"]],
                      "table": ws.render_registry_markdown(registry)}, None


# --------------------------------------------------------------------------- publish, bind


def early_checks(repo_root, wi):
    """The three early checks the publication point and the bind run, in their order."""
    ws.assert_plan_checkpoint_anchors(repo_root, wi)
    ws.assert_plan_governing_version_sweep(repo_root, wi)
    ws.assert_plan_artifact_declaration_coverage(repo_root, wi)


def plan_publish(ctx):
    """milestone-plan's publication point items 4 and 5 (apply-plan-review step 5's publish): the
    three early checks (two-stage items), then one transaction computing F inside the mutator,
    then the two advisories (two-stage items)."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    revision = revision_or_mirror(ctx)
    two_stage = ctx.work_item.get("governing_workflow_version") in TWO_STAGE
    if two_stage:
        early_checks(repo_root, wi)
    out = {}

    def publish(s):
        content_id = None
        if two_stage:
            content_id, _projection = fp.compute_review_content_id_plan_stage_for_work_item(repo_root, wi)
        out["content_id"] = content_id
        new = ws.publish_plan_revision(s, wi, revision, now, review_content_id=content_id)
        out["changed"] = new is not s
        return new
    new_state = ws.state_transaction(repo_root, publish)
    item = new_state["work_items"][wi]
    advisories = None
    if two_stage:
        registry = ws._load_json(repo_root / item["registry_path"])
        plan_text = (repo_root / item["plan_path"]).read_text()
        advisories = {"plan_size": ws.plan_size_advisory(registry),
                      "plan_files": ws.plan_files_advisory(plan_text, registry)}
    return ("published" if out["changed"] else "unchanged"), {
        "plan_revision": item.get("plan_revision"), "review_content_id": out["content_id"],
        "phase": item.get("phase"), "record": item.get("plan_review_binding"), "advisories": advisories}, None


def plan_bind(ctx):
    """milestone-plan step 6's bind (apply-plan-review step 7'.2): the three early checks, the
    verifier, then one transaction binding the verified bundle."""
    repo_root, wi, now = ctx.repo_root, ctx.work_item_id, ctx.now
    early_checks(repo_root, wi)
    binding = ws.verify_plan_review_bundle(repo_root, wi)
    out = {}

    def bind(s):
        new = ws.bind_plan_review_bundle(s, wi, binding=binding, now=now)
        out["changed"] = new is not s
        return new
    new_state = ws.state_transaction(repo_root, bind)
    item = new_state["work_items"][wi]
    return ("bound" if out["changed"] else "already_bound"), {
        "phase": item.get("phase"), "binding": binding, "current_bundle_id": item.get("current_bundle_id")}, None


COMMANDS = ("milestone-plan", "apply-plan-review")
STEPS = (
    Step("plan", "entry", {ITEM: Opt(), "--command": Opt(True, choices=COMMANDS),
                           "--explicit-id": Opt(choices=("true", "false"))}, plan_entry),
    Step("plan", "route", {ITEM: Opt(True), "--work-item-type": Opt(True), "--work-item-kind": Opt(True),
                           "--plan-path": Opt(True), "--registry-path": Opt(True), "--mapping-path": Opt(True),
                           "--base-commit": Opt(), "--plan-revision": Opt(True)}, plan_route, item=False),
    Step("plan", "authorize-identity-gap", {ITEM: Opt(True), "--checkpoint": Opt(), "--authorization": Opt(True),
                                            "--evidence-file": Opt(True)}, plan_authorize_identity_gap, item=False),
    Step("plan", "sync-registry", {ITEM: Opt(), "--checkpoints-file": Opt(True), "--requirements-file": Opt(True),
                                   "--plan-revision": Opt(), "--artifacts": Opt(choices=("write", "keep"))},
         plan_sync_registry),
    Step("plan", "publish", {ITEM: Opt(), "--plan-revision": Opt()}, plan_publish),
    Step("plan", "bind", {ITEM: Opt()}, plan_bind),
)
