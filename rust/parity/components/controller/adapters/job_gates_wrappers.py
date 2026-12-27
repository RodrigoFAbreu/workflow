#!/usr/bin/env python3
"""Compare the job gates and review choices, with only scripted Workflow replies."""
import dataclasses
import json
import sys
from pathlib import Path
from unittest.mock import patch

import contract_wrappers as scene
from repo_wrappers import _item, _logged, _repo, plain


def _decision(spec, repo, item):
    from controller import decision, protocol, protocol_decision

    if "answer" in spec:
        result = protocol_decision.from_answer(repo, item, protocol.parse_decision(spec["answer"]))
        if "stored_document" in spec:
            result = dataclasses.replace(
                result, protocol=dataclasses.replace(result.protocol, document=spec["stored_document"]))
        return result
    phase = spec.get("phase", "__NO_PHASE__")
    action = decision.Action(spec["command"]) if "command" in spec else None
    return decision.Decision(decision.NO_PHASE if phase == "__NO_PHASE__" else phase,
                             (), action, action is not None, None, False, "")


def _routes(spec):
    from controller import harness, routing

    spec = dict(spec)
    if "config" in spec:
        spec["config"], _ = routing.validate_routing_mapping(
            spec["config"], path="routes", require_schema_version=True)
    if spec.pop("all_codex", False):
        # The test registry also admits Codex for ordinary worker roles.
        codex = dataclasses.replace(harness.CODEX, roles=(*harness.CODEX.roles, harness.WORKER),
                                    models=harness.CLAUDE_CODE.models, efforts=harness.CLAUDE_CODE.efforts)
        roles = {role: "codex" for role, adapter in routing.ADAPTER_ROLE.items()
                 if adapter != harness.FUNCTIONAL_TESTER}
        with patch.object(harness, "ADAPTERS", {**harness.ADAPTERS, "codex": codex}):
            return routing.RoutingOptions(cli_role_harnesses=roles, **spec)
    return routing.RoutingOptions(**spec)


def _cap_options(spec):
    from controller import review_rounds

    caps = review_rounds.DEFAULT_ROUND_CAPS._asdict()
    return review_rounds.RoundCaps(**{**caps, **spec.get("caps", {})})


def _current(repo, runtime, spec):
    from controller import job, target_state

    work_item_id = spec.get("work_item_id")
    snapshot = target_state.read(repo)
    item = target_state.select_work_item(snapshot, work_item_id=work_item_id)
    pre_state = job._capture_pre_state(repo, snapshot, item)
    found, item, pre_state = job._decide_protocol_current(
        repo, runtime=runtime, snapshot=snapshot, work_item=item, work_item_id=work_item_id,
        pre_state=pre_state, base=spec.get("base"), review_round_caps=_cap_options(spec))
    return [plain(found), None if item is target_state.NoWorkItemYet else item.work_item_id,
            job._durable_pre_state(pre_state)]


def call(name, spec):
    from controller import job, routing, target_state

    if name in {"names_requirement", "worker_report", "obtained"}:
        return getattr(job, "_" + name)(spec)
    if name == "protocol_job_class":
        keys = ("record", "target_repo", "work_item_id", "action_id")
        return job._protocol_job_class(*(spec.get(key) for key in keys))
    if name == "with_disposition":
        return job._with_disposition(spec["common"], spec["disposition"])
    if name in {"adapter_role", "launcher_error"}:
        route = routing.ResolvedRoute(spec["role"], None, None, False, "inherit", "inherit", spec["harness"])
        if name == "adapter_role":
            return job._adapter_role(route)
        error = job._launcher_error(route)
        return None if error is None else dict(code=error.code, message=error.message, evidence=error.evidence)
    if name == "sticky_stop_message":
        return job._sticky_stop_message(spec["mode"], spec["stage"])

    repo = _repo(spec["repo"])
    runtime = Path(spec.get("runtime", "runtime"))
    if name == "decide_protocol_current":
        return _current(repo, runtime, spec)
    item = _item(spec.get("item"), spec["repo"]["root"])
    wid = None if item is target_state.NoWorkItemYet else item.work_item_id
    decision = _decision(spec, repo, item)
    advisories = tuple(spec.get("advisories", ()))
    if name == "unstable_gate":
        seen = [tuple(entry) if isinstance(entry, list) else entry for entry in spec["seen"]]
        return plain(job._unstable_gate(repo, item, decision, seen, advisories))
    if name == "stored_job_records":
        return job._stored_job_records(runtime)
    if name == "protocol_job_classes":
        return job._protocol_job_classes(runtime, repo, wid, spec["action_id"])
    if name in {"last_refusal_report", "no_progress_gate", "review_cap_gate", "external_review_cap_gate"}:
        func = getattr(job, name if name in {"last_refusal_report", "external_review_cap_gate"} else "_" + name)
        args = [runtime, repo, item, decision]
        if name == "external_review_cap_gate":
            args.pop(0)
        if name in {"review_cap_gate", "external_review_cap_gate"}:
            args.append(_cap_options(spec))
        options = {} if name == "last_refusal_report" else {"advisories": advisories}
        return plain(func(*args, **options))
    if name == "worker_route":
        if item is not target_state.NoWorkItemYet:
            item.registry_complete = spec.get("registry_complete")
        return job._worker_route(decision, item, _routes(spec.get("routes", {}))).to_record()
    if name == "external_review_stage":
        return job._external_review_stage(decision)
    if name == "admitted_digests":
        return job._admitted_digests(repo)
    if name == "review_mode_signal":
        return plain(job._review_mode_signal(repo))
    if name == "sticky_review_stop":
        return job._sticky_review_stop(runtime, repo.root, wid, spec["stage"], spec.get("state_identity"),
                                       tuple(spec["signal_key"]))
    if name in {"choose_review", "review_mode_report"}:
        reviewer = {"harness": spec["reviewer"]} if spec.get("reviewer") is not None else None
        options = None if "mode" not in spec else {"mode": spec["mode"],
                                                     "source": spec.get("source", "default")}
        routes = _routes(spec.get("routes", {}))
        if name == "choose_review":
            return plain(job._choose_review(repo, decision, reviewer, options, route_options=routes))
        return job.review_mode_report(runtime, repo, wid, decision, reviewer, options, route_options=routes)
    raise ValueError(f"unknown function {name}")


def _checked(perform):
    def run(world, spec, command, out):
        request = spec["args"][0]
        runtime = world.root / request.get("runtime", "runtime") if isinstance(request, dict) else None

        def jobs_tree():
            return {str(path.relative_to(runtime)): path.read_bytes() if path.is_file() and not path.is_symlink()
                    else None for path in runtime.rglob("*")}

        before = jobs_tree() if runtime is not None and spec.get("read_only") else None
        perform(world, spec, command, out)
        if before is not None and before != jobs_tree():
            raise SystemExit("the gate changed the job files")
        if any(action.get("write") == "responses.json" for action in spec.get("before", [])):
            if json.loads((world.root / "responses.json").read_text("utf-8")):
                raise SystemExit("a scripted Workflow response was not read\n" + "\n".join(out[-6:]))
    return run


if __name__ == "__main__":
    import scene_setup

    scene.perform = _checked(_logged(scene.perform))
    scene_setup.run(scene.main, sys.argv[1:])
