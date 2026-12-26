"""Wrappers for `retention_prune.py` and the audit file of `retention_unattended.py`, by the rules of
`manager_wrappers.py`; `world=` is that of `fixtures/m13_world.py`, which shows `{W}` for the folder.
"""
import contextlib
from unittest import mock

from compatibility_wrappers import _path, _plain  # first: it puts `fixtures/` on the path
from retention_cleanup_wrappers import _in_world, _Unrecorded
from source_wrappers import _outcome
import m13_plans
import m13_world  # noqa: F401  its repositories have the engine with `prune`
import py_call


def _prune():
    from workflow_manager import retention_prune

    return retention_prune


def _selected(call):
    rp = _prune()
    plan = rp.select(call["report"], call["unattended"], policy_digest=call["digest"])
    forms = []
    if plan.ids:
        forms = [rp.argv_for(rp.PRUNE, plan.ids, plan.ttl_days, call["root"]),
                 *(rp.argv_for(rp.APPLY, (item,), plan.ttl_days, call["root"]) for item in plan.ids)]
    return {"repository": plan.repository, "policy_digest": plan.policy_digest, "ttl_days": plan.ttl_days,
            "cap": plan.cap, "entries": [[e.work_item_id, e.age_days, e.modified] for e in plan.entries],
            "skipped": plan.skipped, "capped": plan.capped, "digest": rp.prune_digest(plan), "argv": forms}


def selections(calls):
    """The plan, its digest and the arguments of every call it leads to, for each report."""
    generated = isinstance(calls, dict)
    if generated:
        calls = py_call.decode(m13_plans.calls(calls["generate"]))
    found = [_outcome(lambda call=call: _plain(_selected(call))) for call in calls]
    return m13_plans.brief(found) if generated else found


def _planned(ids, ttl):
    """A plan of these ids, in this order."""
    report = {"repository": "o/r", "finished": [{"work_item_id": i, "review_folder": {"present": False}} for i in ids],
              "archives": [{"work_item_id": item, "item": "finished", "age_days": ttl + 1, "modified": f"{n:04}"}
                           for n, item in enumerate(ids)]}
    return _prune().select(report, {"ttl_days": ttl, "prune_max_per_run": 100}, policy_digest="0" * 64)


def differences(calls):
    """What `_difference` says of each document; `apply` is the id of an apply."""
    rp = _prune()
    return [rp._difference(call["document"], _planned(call["ids"], call.get("ttl", 30)),
                           rp.APPLY if "apply" in call else rp.PRUNE, call.get("apply")) for call in calls]


def _phase(call):
    from workflow_manager import retention_policy

    rp = _prune()
    target, given = _path(call["target"]), call.get("observer")
    state = retention_policy.load(target)
    digest = call["digest"] if "digest" in call else state.digest or ""
    lines, events = [], []

    def observer(*event):
        events.append(list(event))
        if len(events) == given.get("at"):
            raise _Unrecorded(given["cause"], given.get("step"))

    def emit(line):
        lines.append(line)
        if len(lines) == call.get("stops_at"):
            raise OSError(28, "No space left on device")

    timeout = contextlib.nullcontext()
    if "timeout" in call:
        timeout = mock.patch.object(rp, "CALL_TIMEOUT_SECONDS", call["timeout"])

    def run():
        done = rp.run_phase(target, call["limits"], digest, emit, script=_path(call["script"]),
                            observer=observer if given is not None else None, audit_where=call.get("audit_where", ""))
        return {"outcome": done.outcome, "planned": done.plan.ids if done.plan else None,
                "skipped": done.plan.skipped if done.plan else None, "digest": done.digest, "results": done.results,
                "stop": done.stop, "error": done.error, "next_step": done.next_step,
                "apply_attempted": done.apply_attempted, "audit_error": done.audit_error, "calls": done.calls,
                "done": done.done}

    with timeout:
        result = _outcome(run)
    return {"lines": lines, "events": events, "result": result}


@_in_world
def phases(calls):
    """The lines, the observer's events and the result of each prune phase."""
    return [_phase(call) for call in calls]


@_in_world
def places():
    """Where the audit file and the engine's archive store are, by the environment."""
    from workflow_manager import retention_unattended

    return [retention_unattended.audit_path(), retention_unattended.archive_store()]
