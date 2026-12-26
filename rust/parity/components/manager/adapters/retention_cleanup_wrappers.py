"""Wrappers for `retention_cleanup.py`, `retention_run.py` and the argument checks of
`retention_unattended.py`, by the rules of `manager_wrappers.py`; `world=` is that of `fixtures/m12_world.py`,
which shows `{W}` for the folder.
"""
import builtins
import contextlib
import functools
import types
from unittest import mock

from compatibility_wrappers import _path, _plain  # first: it puts `fixtures/` on the path
from source_wrappers import _outcome
import m12_plans
import m12_world
import m6_world


def _modules():
    from workflow_manager import retention_cleanup, retention_policy, retention_run

    return retention_cleanup, retention_run, retention_policy


def _hidden(value, root):
    if isinstance(value, str):
        return value.replace(root, "{W}")
    if isinstance(value, list):
        return [_hidden(item, root) for item in value]
    if isinstance(value, dict):
        return {key: _hidden(item, root) for key, item in value.items()}
    return value


def _in_world(call):
    @functools.wraps(call)
    def run(*args, world=()):
        with m12_world.world(world) as root:
            return _hidden(_plain(call(*m6_world.expand(list(args), root))), root)

    return run


def constants():
    rc, rr, _ = _modules()
    names = ("CLEANUP_FROM", "CAP", "COUNTED", "LOWERED", "CLEANUP_MODES", "GIT_TIMEOUT_SECONDS", "PROBLEM_LIMIT",
             "BY_HAND")
    return ({name: getattr(rc, name) for name in names}
            | {name: getattr(rr, name) for name in ("CALL_TIMEOUT_SECONDS", "MESSAGE_LIMIT", "UNDO_WARNING")})


def _state(given):
    return _modules()[2].PolicyState(**given)


def _plan(call):
    rc = _modules()[0]
    plan = rc.select(_state(call["state"]), call["report"])
    lines = rc.preview_lines(plan, _path(call.get("target", "t")), call.get("extra", ()))
    names = ("repository", "policy_digest", "mode", "thresholds", "before", "after", "reached", "candidates", "items",
             "skipped", "outcome", "unknown_age", "kept", "keep_recent", "engine_keep")
    return {name: getattr(plan, name) for name in names} | {"digest": rc.plan_digest(plan), "lines": lines}


def plans(calls):
    """The plan, its digest and its preview for each state and report."""
    if isinstance(calls, dict):
        found = _plain([_plan(call) for call in m12_plans.calls(calls["generate"])])
        return m12_plans.brief(found)
    return _plain([_plan(call) for call in calls])


def confirmations(texts, digest):
    rc = _modules()[0]
    return [rc.confirmation_holds(text, digest) for text in texts]


def forms(texts):
    rr = _modules()[1]
    return [[rr.argv_for(step, text, text) for step in (rr.ARCHIVE, rr.VERIFY, rr.REMOVE)] for text in texts]


def arguments(calls):
    from workflow_manager import retention_unattended

    given = {"confirm": None, "unattended": False, "json": False}
    return _plain([retention_unattended.argument_refusal(types.SimpleNamespace(
        **given | call | {"target": _path(call["target"])})) for call in calls])


def _raise(name):
    raise getattr(builtins, name)("made by the case")


@_in_world
def preflights(calls):
    """The refusal of each call and which of the caller's functions were asked. The case gives no script."""
    from workflow_manager import retention_alert

    rc, _, _ = _modules()
    results = []
    for call in calls:
        asked = []

        def script_state():
            asked.append("script_state")
            flag = call.get("script_state") or retention_alert.SCRIPT_OK
            return _raise(flag["raise"]) if isinstance(flag, dict) else flag

        def open_script():
            asked.append("open_script")
            if "raise" in call["script"]:
                _raise(call["script"]["raise"])
            raise retention_alert.ScriptRefused(*call["script"]["refusal"])

        def record_refusal():
            asked.append("record_refusal")
            return tuple(call["record_refusal"])

        def found():
            try:
                rc.preflight(_path(call["target"]), call.get("version"), script_state, open_script,
                             record_refusal if call.get("record_refusal") else None,
                             unattended=call.get("unattended", False))
            except rc.Refusal as refusal:
                return [refusal.cause, refusal.step]

        results.append({"asked": asked, "found": _outcome(found)})
    return results


@_in_world
def holds(calls):
    rr = _modules()[1]
    return [rr.policy_holds(_path(call["target"]), call["digest"], unattended=call.get("unattended", False),
                            extra=None if call.get("extra") is None else lambda state: call["extra"])
            for call in calls]


class _Unrecorded(Exception):
    def __init__(self, cause, step):
        super().__init__(cause)
        self.cause, self.step = cause, step


def _run(call):
    rc, rr, rp = _modules()
    target = _path(call["target"])
    items = tuple(rc.Item(name, rc.REMOVE_ONLY if only else rc.ARCHIVE_THEN_REMOVE, size)
                  for name, only, size in call["items"])
    digest = call["digest"] if "digest" in call else rp.load(target).digest or ""
    plan = rc.Plan(repository="o/r", policy_digest=digest, mode="cleanup", thresholds={}, before={}, after={},
                   reached=(), candidates=0, items=items, skipped=(), outcome=None)
    given, lines, events = call.get("observer"), [], []

    def observer(*event):
        events.append(list(event))
        if len(events) == given.get("at"):
            raise _Unrecorded(given["cause"], given.get("step"))

    def emit(line):
        lines.append(line)
        if len(lines) == call.get("stops_at"):
            raise OSError(28, "No space left on device")

    options = {key: call[key] for key in ("unattended", "audit_where", "closing") if key in call}
    timeout = contextlib.nullcontext()
    if "timeout" in call:
        timeout = mock.patch.object(rr, "CALL_TIMEOUT_SECONDS", call["timeout"])
    with timeout:
        result = _outcome(lambda: rr.run(target, plan, emit, script=_path(call["script"]),
                                         observer=observer if given is not None else None, **options))
    return {"lines": lines, "events": events, "result": result}


@_in_world
def runs(calls):
    """The lines, the observer's events and the result of each run."""
    return [_run(call) for call in calls]
