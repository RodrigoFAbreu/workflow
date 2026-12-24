#!/usr/bin/env python3
"""The cases of `managed_repo`, `target_state` and `protocol_decision` (`c10-*`).

1. `call(NAME, *args)` is the Python side of the Rust ops `managed.call`, `target.call` and
   `pdecision.call`; the names are unique across the three.

2. `repo_wrappers.py SCENE -- COMMAND [ARG ...]` runs a scene of `contract_wrappers.py`. After each
   call it prints the lines that the fake programs of the scene appended to `<ROOT>/ops.log`.
"""
import dataclasses
import sys
import types
from pathlib import Path

import contract_wrappers as base


# ------------------------------------------------------------------ the wrapper

def plain(value):
    decision = sys.modules.get("controller.decision")
    if decision is not None and value is decision.NO_PHASE:
        return {"no_phase": True}
    if isinstance(value, Path):
        return str(value)
    if dataclasses.is_dataclass(value):
        return {field.name: plain(getattr(value, field.name)) for field in dataclasses.fields(value)}
    if isinstance(value, (list, tuple)):
        return [plain(item) for item in value]
    if hasattr(value, "keys"):
        return {key: plain(item) for key, item in value.items()}
    return value


def _repository(repository):
    drift = repository.drift
    found = plain(dataclasses.replace(repository, drift=None))
    if drift is not None:
        found["drift"] = {"code": drift.code, "message": drift.message, "evidence": drift.evidence}
    return found


def call(name, *args, **options):
    from controller import managed_repo

    if name in _DECISION:
        return _decision(name, *args, **options)
    if options:
        raise ValueError(f"{name} takes no option")

    if name in ("inspect", "inspect_for_resume"):
        path, manager_bin = args
        return _repository(getattr(managed_repo, name)(path, manager_bin=manager_bin))
    if name == "installed_workflow_version":
        return managed_repo.installed_workflow_version(Path(args[0]))
    if name == "resolve_repository_root":
        return str(managed_repo._resolve_repository_root(Path(args[0])))
    if name == "managed_constants":
        return {key: sorted(value) if isinstance(value, frozenset) else value for key, value in (
            (key, getattr(managed_repo, key)) for key in (
                "MANAGER_ENV", "SUPPORTED_WORKFLOW_LINES", "VALIDATED_WORKFLOW_RELEASES",
                "SUPPORTED_PROFILES", "REFERENCE_WORKFLOW_RELEASE"))}
    if name in ("read", "select_work_item"):
        return _target(name, *args)
    raise ValueError(name)


def _target(name, root, work_item_id=None):
    from controller import target_state

    snapshot = target_state.read(_at(root))
    if name == "read":
        return plain(snapshot)
    item = target_state.select_work_item(snapshot, work_item_id=work_item_id)
    return "NoWorkItemYet" if item is target_state.NoWorkItemYet else item.work_item_id


def _at(root):
    return types.SimpleNamespace(root=Path(root))


_DECISION = frozenset({
    "constants", "sandbox_limits_note", "unknown_action_ids", "bare_invocation", "rendered_command", "decide",
    "preflight", "health_gate", "decide_after_preflight", "from_answer", "check_currency", "gate_for"})


def _decision(name, *args, base=None, timeout=None, advisories=()):
    from controller import functional_review, protocol, protocol_decision

    if name == "constants":
        names = (
            "DISPOSITIONS", "AUTOMATIC_WORKER_ROLES", "VALIDATOR_WORKER_ROLE", "COMMITTED_STATE_PHASES",
            "UNKNOWN_DISPOSITION", "UNKNOWN_ACTION", "UNKNOWN_WORKER_ROLE", "USER_ONLY_ACTION",
            "INVOCATION_MISMATCH", "UNCOMMITTED_STATE", "WORKFLOW_UNHEALTHY", "PROTOCOL_ACTIONS",
            "REQUIRED_WORKER_ROLES", "PLAN_START", "UNLAUNCHED_AUTOMATIC_ACTION_IDS", "DECISION_UNSTABLE",
            "NO_PROGRESS_REPEATED", "REVIEW_ROUND_CAP_REACHED", "MAX_DECISIONS_PER_STEP",
            "DECISION_STALE_AT_LAUNCH")
        found = {key: getattr(protocol_decision, key) for key in names}
        return {key: sorted(value) if isinstance(value, frozenset) else plain(value)
                for key, value in found.items()}
    if name == "sandbox_limits_note":
        return functional_review.sandbox_limits_note()
    if name == "unknown_action_ids":
        return protocol_decision.unknown_action_ids(*args)
    if name == "bare_invocation":
        return protocol_decision.bare_invocation(*args)
    if name == "rendered_command":
        return protocol_decision.rendered_command(*args, base=base)

    stated, held, *rest = args
    repo = _repo(stated)
    item = _item(held, stated["root"])
    advisories = tuple(advisories)
    if name == "decide":
        return plain(protocol_decision.decide(
            repo, item, base=base, timeout=timeout, advisories=advisories))
    if name in ("preflight", "health_gate"):
        return plain(getattr(protocol_decision, name)(repo, item, timeout=timeout))
    if name == "decide_after_preflight":
        return plain(protocol_decision.decide_after_preflight(repo, item, base=base))
    if name == "from_answer":
        return plain(protocol_decision.from_answer(
            repo, item, protocol.parse_decision(rest[0]), base=base, advisories=advisories))
    stored = rest[0]
    if "answer" in stored:
        made = protocol_decision.from_answer(repo, item, protocol.parse_decision(stored["answer"]), base=base)
    else:  # a decision that no protocol answer made
        from controller import decision
        made = decision.Decision(observed_phase=decision.NO_PHASE, evidence=(), action=None, automatic=False,
                                 gate=None, declined=False, reason="")
    if made.protocol is not None and "stored_document" in stored:
        made = dataclasses.replace(made, protocol=dataclasses.replace(made.protocol, document=stored["stored_document"]))
    if name == "gate_for":
        return plain(protocol_decision.gate_for(repo, item, made, rest[1], rest[2], advisories=advisories))
    found = protocol_decision.check_currency(repo, made, timeout=timeout)
    return {**plain(found), "evidence": found.evidence()}


def _repo(stated):
    described = {key: stated[key] for key in ("release", "version") if stated.get(key) is not None}
    return types.SimpleNamespace(root=Path(stated["root"]), target_protocol=described,
                                 script_digests=stated.get("digests"))


def _item(held, root):
    from controller import target_state

    if held is None:
        return target_state.NoWorkItemYet
    if "read" in held:
        return target_state.select_work_item(target_state.read(_at(root)), work_item_id=held["read"])
    return types.SimpleNamespace(work_item_id=held["work_item_id"], phase=held["phase"],
                                 checkpoints=held.get("checkpoints"))


# -------------------------------------------------------------------- the scene

def _logged(perform):
    def run(scene, spec, command, out):
        perform(scene, spec, command, out)
        log = scene.root / "ops.log"
        if log.exists():
            out += [f"   ran {line}" for line in log.read_text("utf-8").splitlines()]
            log.unlink()
    return run


if __name__ == "__main__":
    base.perform = _logged(base.perform)
    try:
        sys.exit(base.main(sys.argv[1:]))
    except SystemExit as stop:
        if isinstance(stop.code, str):
            sys.stderr.write(f"SETUP-FAILED: {stop.code}\n")
            sys.exit(base.gitops.FAILED)
        raise
