"""Wrappers for what `retention.py` prints and for `retention_alert.py` and `retention_alert_json.py`, by the
rules of `manager_wrappers.py`.

Those with a repository take `world=`, the steps of `fixtures/m5_world.py`, which shows `{W}` for the folder.
"""
import builtins
import contextlib
from datetime import datetime, timezone
from pathlib import Path

from compatibility_wrappers import _in_world, _path, _plain  # first: it puts `fixtures/` on the path
from install_wrappers import NOW, _in_world as _in_releases
from source_wrappers import _outcome


def _modules():
    from workflow_manager import retention, retention_alert, retention_alert_json

    return retention, retention_alert, retention_alert_json


@_in_world
def constants():
    retention, ra, raj = _modules()
    names = ("ALERT_MODES", "AGE_KEY", "DAY", "RESERVED_IDS", "CAUSE_INCOMPLETE", "CAUSE_MODIFIED",
             "CAUSE_UNCHECKED", "CAUSE_NO_RELEASE", "STEP_UNCHECKED")
    others = ("KIND", "SCHEMA_VERSION", "NOT_APPLICABLE", "NOT_EVALUATED", "EVALUATED")
    return {name: getattr(ra, name) for name in names} | {name: getattr(raj, name) for name in others}


@_in_world
def sizes(counts):
    return [_modules()[0]._size(count) for count in counts]


def _printed(function):
    """`_outcome` of text that may name a path that is not UTF-8."""
    return _outcome(lambda: _plain(function()))


def _refused(call):
    retention = _modules()[0]
    return retention.Outcome(refusal=retention.NotAvailable(*call["refusal"]))


@_in_world
def views(calls):
    """For each {"report", "version", "target"} the section and the next step; for {"refusal"} the section."""
    retention, results = _modules()[0], []
    for call in calls:
        target, version = _path(call.get("target", "t")), call.get("version")
        if "refusal" in call:
            results.append(_printed(lambda: retention.section(target, version, _refused(call))))
            continue
        report = call["report"]
        results.append({
            "section": _printed(lambda: retention.section(target, version, retention.Outcome(report=report))),
            "next_step": _printed(lambda: retention.next_step(report, version, target))})
    return results


@_in_world
def evaluate(calls):
    """The assessment of a policy state and a report, or of no report."""
    _, ra, _ = _modules()
    from workflow_manager import retention_policy

    results = []
    for call in calls:
        state = retention_policy.PolicyState(**call["state"])
        report, target = call.get("report"), _path(call.get("target", "t"))
        found = ra.evaluate(state, report)
        answer = {"alerting": ra.alerting(state), "results": found}
        if report is not None:
            thresholds = (state.policy or {}).get("thresholds", {})
            answer["incomplete"] = ra.incomplete(report)
            if ra.AGE_KEY in thresholds:
                answer["aged"] = ra.aged(report, thresholds[ra.AGE_KEY])
            answer["lines"] = _printed(lambda: ra.render(state, found, report, call.get("version"), target))
        results.append(answer)
    return results


@_in_world
def helpers(moments, identifiers, targets):
    _, ra, _ = _modules()
    origin = datetime(2000, 1, 1, tzinfo=timezone.utc)

    def seconds(value):
        found = ra._moment(value)
        return None if found is None else int((found - origin).total_seconds())

    def refusal(flag, target):
        found = ra._refusal(flag, _path(target))
        return None if found is None else list(found)

    flags = (ra.SCRIPT_OK, ra.SCRIPT_MODIFIED, ra.SCRIPT_UNCHECKED, ra.SCRIPT_NO_RELEASE)
    return {"moments": [seconds(value) for value in moments],
            "plannable": [ra.plannable_id(identifier) for identifier in identifiers],
            "refusals": [[refusal(flag, target) for flag in flags] for target in targets]}


def _raise(name):
    raise getattr(builtins, name)("made by the case")


def _alert(call):
    """The text and the document with the case's script state and outcome; `asked` says what was called."""
    retention, ra, raj = _modules()
    target, version = _path(call.get("target", "t")), call.get("version")
    answer = {}
    for name in ("lines", "document"):
        asked = []

        def script_state():
            asked.append("script_state")
            flag = call.get("script_state", ra.SCRIPT_OK)
            return _raise(flag["raise"]) if isinstance(flag, dict) else flag

        def outcome():
            asked.append("outcome")
            given = call["outcome"]
            if "raise" in given:
                _raise(given["raise"])
            return _refused(given) if "refusal" in given else retention.Outcome(report=given["report"])

        if name == "lines":
            answer[name] = _printed(lambda: ra.alert_lines(target, version, script_state, outcome))
        else:
            answer[name] = _printed(lambda: raj.render(raj.document(target, version, script_state, outcome)))
        answer[f"{name}_asked"] = asked
    return answer


@_in_releases
def alerts(calls):
    return [_alert(call) for call in calls]


def _release(call):
    """A zero-argument callable that gives the call's release as `release_script` takes it."""
    from workflow_manager.release import Release

    def release_of():
        given = call["release"]
        if isinstance(given, dict):
            _raise(given["raise"])
        return contextlib.nullcontext(Release(_path(given)))

    return release_of


def _state(function):
    """The state, or the class of the exception: a caller sees no more."""
    try:
        return {"state": function()}
    except Exception as error:  # noqa: BLE001 -- the exception is the result
        return {"raises": type(error).__name__}


def _script(call):
    _, ra, _ = _modules()
    target, installed = _path(call.get("target", "t")), call.get("installed", "90.3.0")
    try:
        with ra.release_script(target, installed, _release(call)) as script:
            return {"script": str(script), "there": script.is_file()}
    except ra.ScriptRefused as refused:
        return {"refused": [refused.cause, refused.step]}


def _call(call):
    retention, ra, raj = _modules()
    from workflow_manager import install
    from workflow_manager.release import Release

    do, target = call["do"], _path(call.get("target", "t"))
    installed = call.get("installed", "90.3.0")
    if do == "bootstrap":
        install.bootstrap(target, Release(_path(call["release"])), profile=call.get("profile", "runtime"), now=NOW)
        return None
    if do == "script":
        return _script(call)

    def open_script():
        return ra.release_script(target, installed, _release(call))

    if do == "fetch":
        found = ra.checked_fetch(target, open_script)
        return {"report": found.report, "refusal": found.refusal}
    if do == "states":
        release = Release(_path(call["release"]))
        return [_state(lambda: ra.script_state(target, release, path)) for path in retention.EXECUTED]
    if do == "alert":
        def script_state():
            return ra.script_state(target, _release(call)().enter_result)

        def outcome():
            return ra.checked_fetch(target, open_script)

        return {"lines": _printed(lambda: ra.alert_lines(target, installed, script_state, outcome)),
                "document": _printed(lambda: raj.render(raj.document(target, installed, script_state, outcome)))}
    raise ValueError(f"unknown call {do!r}")


@_in_releases
def release_calls(calls):
    from install_wrappers import _call as install_call

    ours = ("bootstrap", "script", "fetch", "states", "alert")
    return [_printed(lambda: _call(call) if call["do"] in ours else install_call(call)) for call in calls]
