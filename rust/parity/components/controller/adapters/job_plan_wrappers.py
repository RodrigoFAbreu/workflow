#!/usr/bin/env python3
r"""The cases of the plan of a step (`c21m-plan-*`).

1. `call(GIVEN)` is the Python side of the Rust op `jobplan.call`. It runs `_execute_step_locked`, stops it where the plan
   ends, and gives the plan. GIVEN has
    root, runtime_root, workflow_version, digests
                       the target, as `inspect` gives it
    work_item_id       the item that was asked for, or null
    preflight          {"proceed": FIELDS} or {"gate": FIELDS}: how the preflight of the milestone branch ended
    preflight_events   the names of what it did
    routes, caps       the content of a routing file, and {"local", "external"}
    mode, mode_source, reviewer, same_provider, automated
                       the settings of the reviews and of the functional test
    permission_mode, claude_bin, codex_bin
    job_id             the id that the job would get
    environment        the environment of the Controller

2. `job_plan_wrappers.py SCENE -- COMMAND [ARG ...]` makes an empty scene for each run, runs COMMAND (one side) in it, and
   prints the plan. A run in which the side changes a file fails. SCENE is that of `job_resume_wrappers.py`, with
    answer     fields over the Workflow's answer to `next-action`: `ANSWERS` has one for each name in "asks"
    asks       "checkpoint" when it is not stated
"""
import json
import os
import re
import sys
import types
from pathlib import Path
from unittest import mock

import contract_wrappers as base
import functional_wrappers as shared
import job_external_wrappers as external
import job_resume_wrappers as resume

IDENTITY = resume.IDENTITY


# ------------------------------------------------------------------ the wrapper

class Stop(BaseException):
    """The plan ends here."""


def routing_of(given):
    from controller import routing

    config = given.get("routes")
    return routing.RoutingOptions(
        config=None if config is None else routing.parse_routing_config(json.dumps(config), path="routes"))


def repository(given):
    return types.SimpleNamespace(
        root=Path(given["root"]), workflow_version=given["workflow_version"], script_digests=given.get("digests"),
        target_protocol={"major": 1, "version": "1.0", "release": "2.12.0"}, drift=None)


def review_options(given):
    """What the command line gives for `review_mode_options`."""
    return {"mode": given["mode"], "source": given["mode_source"],
            **({"same_provider": given["same_provider"]} if given.get("same_provider") is not None else {})}


def caps_of(given):
    from controller import review_rounds

    return review_rounds.DEFAULT_ROUND_CAPS._replace(**(given.get("caps") or {}))


def _preflight(milestone_branch, given):
    stated = given["preflight"]
    if "gate" in stated:
        gate = stated["gate"]
        return milestone_branch.Gate(
            code=gate["code"], work_item_id=gate.get("work_item_id"), branch=gate.get("branch"),
            message=gate["message"], exits=tuple(gate.get("exits", ())), waitable=gate.get("waitable", False))
    return milestone_branch.Proceed(**stated["proceed"])


def call(given):
    from controller import job, milestone_branch, routing

    seen, decide, chain = {}, job._decide_protocol_current, routing.RoutingOptions.chain
    preflight = _preflight(milestone_branch, given)
    runtime = Path(given["runtime_root"])

    def before(ctx, **_options):
        ctx.events.extend(given["preflight_events"])
        return preflight

    def decided(*args, **options):
        seen["decided"] = decide(*args, **options)
        return seen["decided"]

    def chained(self, role):
        found = chain(self, role)
        if "decided" in seen:
            seen["chain"] = found
        return found

    def stop(name):
        def stopping(*args, **options):
            seen.update(at=name, args=args, options=options)
            raise Stop
        return stopping

    def report(repo, **options):
        found = job.pr_report_forecast(runtime, repo, options["work_item"], options["decision"])
        if found is None:
            return None
        seen.update(at="report", report=found)
        raise Stop

    def no_action(*_args, **_options):
        raise AssertionError("the plan does something")

    nothing = lambda *_args, **_options: None  # noqa: E731
    patches = {
        "_decide_protocol_current": decided, "_recover_merge_notices": nothing, "_notify_merge_events": nothing,
        "_notify_branch_gate": stop("branch_gate"), "_notify_release_published": stop("closed_out"),
        "_run_pr_report": report, "_run_functional": stop("functional"), "_run_review_job": stop("review"),
        "_no_launch_record": stop("no_launch"), "_persist": no_action, "_new_job_id": no_action}
    try:
        with mock.patch.multiple(job, **patches), mock.patch.object(milestone_branch, "waiting_preflight", before), \
                mock.patch.object(routing.RoutingOptions, "chain", chained), \
                mock.patch.object(job.worker_launch, "for_harness", stop("launch")), \
                mock.patch.object(job.route_select, "select", stop("launch")):
            job._execute_step_locked(
                repository(given), work_item_id=given.get("work_item_id"),
                identity=types.SimpleNamespace(generation="gen-1", runtime_kind="release", version="1.35.1"),
                runtime=runtime, permission_mode=given["permission_mode"], timeout=None,
                claude_bin=given.get("claude_bin"), lifecycle_lock=None, routing=routing_of(given),
                reviewer=given.get("reviewer"), review_round_caps=caps_of(given), review_mode_options=review_options(given),
                functional={"automated": given.get("automated", False)})
            seen["at"] = "no_action"
    except Stop:
        pass
    except (Exception, KeyboardInterrupt) as exc:  # noqa: BLE001 -- the exception is the result
        return external._raised(exc)
    return _plan(job, given, preflight, seen)


def _plan(job, given, preflight, seen):
    if seen["at"] == "branch_gate":
        return {"plan": "gate", "work_item_id": preflight.work_item_id, "code": preflight.code,
                "branch": preflight.branch, "message": preflight.message, "exits": list(preflight.exits),
                "waitable": preflight.waitable}
    if seen["at"] == "closed_out":
        return {"plan": "no_action", "work_item_id": preflight.binding["work_item_id"],
                "closed_out": preflight.binding["release"]}
    from controller import decision as decisions, target_state

    decision, item, pre_state = seen["decided"]
    name, more = seen["at"], {}
    if name == "no_launch":
        asked, status = seen["args"][6], seen["options"]["status"]
        name = {"GATE_BLOCKED": "gate", "DECLINED": "declined", "HANDOFF_PENDING": "handoff"}[status]
        if name == "gate":
            more["gate"] = {"reason": asked.reason, "human_gate": job._human_gate_dict(asked.gate),
                            "protocol_gate": job._protocol_gate_block(asked)}
    elif name == "report":
        more["report"] = seen["report"]
    elif name == "review":
        options = seen["options"]
        more["review"] = {
            "stage": options["stage"], "kind": options["kind"],
            **{key: options["reviewer"][key] for key in ("harness", "model", "effort")},
            "mode": options["mode"], "mode_source": options["mode_source"], "lowered": options["choice"].lowered}
    elif name == "launch":
        chain = [_entry(job, given, route, preflight.binding) for route in seen["chain"]]
        more = {"job_id": given["job_id"], "task": job.worker_task(decision.action), "chain": chain}
    protocol = {key: value for key, value in job._protocol_block(decision).items() if key not in ("decided_ns", "reconcile")}
    return {
        "plan": name, "work_item_id": None if item is target_state.NoWorkItemYet else item.work_item_id,
        "observed_phase": decisions.phase_to_wire(decision.observed_phase),
        "selected_action": job._selected_action_dict(decision), "protocol": protocol,
        "pre_state": job._durable_pre_state(pre_state), "binding": preflight.binding, **more}


def _entry(job, given, route, binding):
    from controller import codex_worker_sandbox as sandbox, harness, worker

    error = job._launcher_error(route)
    shown = {"route": route.to_record(), "launcher_error": None if error is None else type(error).__name__}
    if harness.get(route.harness).name == "codex":
        layout = sandbox.WorkerLayout(Path(given["runtime_root"]), given["job_id"])
        binary = Path(given["codex_bin"])
        # `CodexLauncher.launch` gives `str` of both.
        argv = sandbox.argv(layout, binary=binary, model=str(route.model), effort=str(route.effort))
        names = sandbox.child_environment(layout, binary, given["job_id"], given["environment"])
        return {**shown, "argv": argv, "environment": sorted(names)}
    started = {}

    def popen(args, **options):
        started.update(argv=args, environment=sorted(options["env"]))
        raise Stop

    with mock.patch.dict(os.environ, given["environment"], clear=True), \
            mock.patch.object(worker.subprocess, "Popen", popen):
        try:
            worker.launch("task", cwd=given["root"], permission_mode=given["permission_mode"], timeout=None,
                          stdout_path="/dev/null", stderr_path="/dev/null", claude_bin=given.get("claude_bin"),
                          model=route.model, effort=route.effort, ownership_tag=given["job_id"],
                          disallowed_tools=job._worker_disallowed_tools(route, binding))
        except Stop:
            pass
        except worker.WorkerLaunchError as error:  # the refusal of a start is an answer, not a fault of the scene
            return {**shown, "not_started": str(error)}
    return {**shown, **started}


# -------------------------------------------------------------------- the scene

def action(name, command, role, disposition="automatic", **more):
    return {"disposition": disposition, "satisfied_by": None,
            "reason": {"code": "ready", "remedy": None, "text": "ready"}, **more,
            "action": {"id": name, "arguments": {"work_item_id": "wi-1"}, "invocation": f"/{command} wi-1",
                       "worker": {"role": role, "fresh_session": False, "independent_of": [], "user_only": False},
                       "allowed_results": ["progress"]}}


def review_gate(name, phase, satisfied_by, **snapshot):
    return {"row": "14", "disposition": "external_gate", "satisfied_by": satisfied_by,
            "action": {**external.REVIEW["action"], "id": name},
            "reason": {"code": "awaiting_external_review", "remedy": None, "text": "awaiting the external review"},
            "basis": {"phase": phase}, "snapshot": {"phase": phase, **snapshot}}


PR = {"disposition": "external_gate", "satisfied_by": "pr_review_result",
      "action": {**external.REPORT["action"]}, "row": "38f", "reason": external.REPORT["reason"],
      "policy": external.REPORT["policy"], "basis": {"phase": "AWAITING_FUNCTIONAL_REVIEW"}}
#: The answers of the Workflow, over `ANSWER`.
ANSWERS = {
    "plan": action("plan.author", "milestone-plan", "planner"),
    "start": {**action("plan.start", "milestone-plan", "planner"),
              "action": {**action("plan.start", "milestone-plan", "planner")["action"], "arguments": {},
                         "invocation": "/milestone-plan"}, "basis": None},
    "review-plan": action("plan.review.local", "review-plan", "independent_reviewer"),
    "apply-plan": action("plan.apply_review", "apply-plan-review", "applier"),
    "checkpoint": action("implementation.checkpoint", "milestone-implement", "implementer"),
    "self-review": action("implementation.self_review", "milestone-implement", "self_reviewer"),
    "review-implementation": action("implementation.review.local", "review-implementation", "independent_reviewer"),
    "apply-implementation": action("implementation.apply_review", "apply-implementation-review", "applier"),
    "satisfy": {**action("plan.satisfy", "satisfy-gate plan", "validator", "validation")},
    "external-plan": review_gate("plan.review.external", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "plan_review_verdict"),
    "external-implementation": review_gate("implementation.review.external",
                                           "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
                                           "implementation_review_verdict"),
    "functional": {**external.over(PR, {"action": {"id": "functional.evidence.external"}}), "row": "38e",
                   "satisfied_by": "functional_evidence",
                   "reason": {"code": "awaiting_functional_evidence", "remedy": None, "text": "awaiting evidence"}},
    "pr": PR,
    "human": {"disposition": "human_gate", "action": None, "satisfied_by": "plan_approval", "row": "15",
              "reason": {"code": "awaiting_approval", "remedy": None, "text": "a person approves the plan"}},
    "blocked": {"disposition": "blocked", "action": None, "satisfied_by": None, "row": "3",
                "reason": {"code": "blocked_item", "remedy": "unblock it", "text": "the item is blocked"}},
    "complete": {"disposition": "complete", "action": None, "satisfied_by": None, "row": "45",
                 "reason": {"code": "complete", "remedy": None, "text": "the milestone is complete"}}}
ANSWER = {"row": "17", "alternatives": [], "basis": resume.BASIS, "snapshot": {"governing_workflow_version": "2.2"}}
#: The operations that a step asks for before it starts anything.
FLOW = {**resume.FLOW, "verify": {"healthy": True, "checks": [
    {"id": "gate_policy", "status": "pass", "detail": "the policy lowers nothing"}]}}
LOWERED = {"healthy": True, "checks": [{"id": "gate_policy", "status": "warn", "detail": ""}]}


class Scene(resume.Scene):
    """A scene in which the Workflow also decides."""

    def build(self, command):
        self.names["$key"] = resume._sha256(str(self.root / "repo/.git").encode("utf-8"))
        name = self.run.get("asks", "checkpoint")
        answer = external.over({**ANSWER, **ANSWERS[name]}, self.run.get("answer") or {})
        if isinstance(ANSWERS[name].get("basis"), dict):
            answer["basis"] = {**resume.BASIS, **answer["basis"]}
        if answer["basis"] is None:
            del answer["basis"]
        flow = self.run.setdefault("flow", {}) or {}
        with mock.patch.object(resume, "FLOW", {**FLOW, "next-action": answer}):
            self.run["flow"] = flow
            super().build(command)
        # A `claude` on `PATH` and outside the repository: Python looks the name up before it starts it. Nothing runs it.
        stand_in = self.root / "standins/claude"
        stand_in.parent.mkdir()
        stand_in.write_text("#!/bin/sh\nexit 97\n", "utf-8")
        stand_in.chmod(0o755)

    def given(self):
        """What the command line and `inspect` give."""
        return {
            "root": "$root/repo", "runtime_root": "$root/rt", "workflow_version": "2.12.0",
            "digests": {resume.SCRIPT: "$digest"}, "work_item_id": None, "preflight": {"proceed": {}},
            "preflight_events": [], "mode": "auto", "mode_source": "default", "permission_mode": "auto",
            "claude_bin": None, "codex_bin": "$root/bin/codex", "job_id": "c21m-plan",
            "environment": {"PATH": "$root/standins:/usr/bin", "HOME": "$root", "PYTHONPATH": "/code", "ANTHROPIC_API_KEY": "a secret",
                            resume.TAG: "outer"}}

    def ask(self, command, request):
        import subprocess

        env = {**os.environ, "TMPDIR": str(self.root / "tmp"), "PYTHONPYCACHEPREFIX": str(self.root.parent / "compiled"),
               "GIT_OPTIONAL_LOCKS": "0"}
        env.pop("PYTHONDONTWRITEBYTECODE", None)
        side = subprocess.run(command, cwd=self.root, env=env, input=json.dumps(request).encode("utf-8"),
                              capture_output=True, timeout=100)
        tag, _, payload = side.stdout.partition(b"\n")
        if side.returncode or tag != b"#json":
            raise SystemExit(f"{self.run.get('note')}: exit {side.returncode}: {side.stdout!r} {side.stderr.decode()}")
        return resume.py_call.decode(json.loads(payload)), side.stderr.decode("utf-8", "replace").splitlines()


def contents(top):
    """Every file, with its content. The Workflow of the scene writes its log itself."""
    return {str(path.relative_to(top)): path.read_bytes() if path.is_file() and not path.is_symlink() else None
            for path in top.rglob("*") if path.name not in ("flow.log", "__pycache__") and path.suffix != ".pyc"}


def perform(root, common, stated, command):
    scene = Scene(root, common, stated, command)
    try:
        given = scene.fill({**scene.given(), **(scene.run.get("given") or {})})
        before = contents(root)
        plan, errors = scene.ask(command, {"op": "jobplan.call", "args": [given], "kwargs": {}})
        changed = sorted(path for path, data in (before.items() ^ contents(root).items()))
        if changed:
            raise SystemExit(f"{stated['note']}: the plan changed {sorted(set(changed))}")
        out = [f"== {stated['note']}"]
        for key, value in plan.items():
            if key == "chain":
                out += [f"entry {name}: {json.dumps(item)}" for entry in value for name, item in entry.items()]
            elif key == "refused":
                out += resume.shown_answer(plan)
            else:
                out.append(f"{key}: {json.dumps(value)}")
        log = root / "flow.log"
        asked = [json.loads(line) for line in log.read_text("utf-8").splitlines()] if log.exists() else []
        out += [f"asked {entry['asked']} {json.dumps(entry['args'])}" for entry in asked]
        return [scene.masked(line) for line in out + [f"stderr {line}" for line in errors]]
    finally:
        scene.end()


def main(argv, perform=perform):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    os.umask(0o022)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    known, lines = {}, []
    for stated in spec["runs"]:
        for line in perform(root, spec.get("common", {}), stated, argv[2:]):
            # What a line of the run before had too is not told again.
            key, _, text = line.partition(": ")
            is_known = len(line) > 200 and known.get(key) == text
            known[key] = text if text else known.get(key)
            lines.append(f"{key}: as before" if is_known else line)
    text = shared.shortened("\n".join(line.rstrip() for line in lines) + "\n")
    text = re.sub(r"workflow-controller-query-\w{8}", "<PRIVATE NAME>", text)
    for name in base.interpreters():
        text = text.replace(name, "<PYTHON>")
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
