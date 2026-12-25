"""Wrapper for `install`, by the rules of `manager_wrappers.py`.

`run(calls, world=...)` makes the calls one after the other in the world of `fixtures/m5_world.py`, which
writes TREE after the last one. A call is `{"do": NAME, ...}`; each gives `{frame tag: payload}`, and an error
also what `advice` and the update report say to it.
"""
import functools
import hashlib
import subprocess
import types
from pathlib import Path

from compatibility_wrappers import _path, _plain  # first: it puts `fixtures/` on the path
import m5_world  # noqa: E402
from advice_wrappers import _args
from manager_wrappers import _installation
from source_wrappers import _outcome

NOW = "2000-01-02T00:00:00Z"


def _in_world(call):
    @functools.wraps(call)
    def run(*args, world):
        with m5_world.world(world) as root:
            return m5_world.hidden(_plain(call(*m5_world.m6_world.expand(list(args), root))), root)

    return run


def _drift(found):
    return [found.path, found.kind, found.detail, str(found)]


def _release(call, name="release"):
    from workflow_manager import release

    if call.get(name) is None:
        return None
    found = release.Release(_path(call[name]))
    if "source" in call:
        found.source = call["source"]
    return found


def _bytes(data):
    return None if data is None else data.decode("latin-1")


def _plan(plan):
    return {"profile": plan.profile, "changes": plan.changes, "removals": plan.removals,
            "writes": [[w.path, None if w.data is None else hashlib.sha256(w.data).hexdigest(), bool(w.executable),
                        w.mode_only] for w in plan.writes],
            "left_alone": [[a.path, a.reason] for a in plan.left_alone], "overwrites": plan.overwrites,
            "current": plan.current, "updated": plan.updated}


def _call(call):
    from workflow_manager import install

    do, target = call["do"], _path(call.get("target", "t"))
    options = {name: call[name] for name in ("profile", "force") if name in call} | {"now": call.get("now") or NOW}
    if do == "sh":
        return subprocess.run(["sh", "-c", call["script"]], check=True, stdout=subprocess.PIPE).stdout.decode("utf-8")
    if do == "bootstrap":
        return install.bootstrap(target, _release(call), **options)
    if do == "update":
        return list(install.update(target, _release(call), **options))
    if do == "plan":
        return _plan(install.plan_update(target, _release(call), **options))
    if do == "apply":
        plan = install.plan_update(target, _release(call), **options)
        return install.apply_update(plan, _release(call, "other"))
    if do == "drift":
        return [_drift(d) for d in install.drift(target, _release(call))]
    if do == "verify":
        return install.verify(target, _release(call))
    if do == "status":
        status = install.status(target, _release(call))
        return [status, str(status)]
    if do == "uninstall":
        return install.uninstall(target)
    if do == "merge_gitignore":
        merged, action = install.merge_gitignore(target, call["data"].encode("latin-1"))
        return [_bytes(merged), action]
    if do == "merge_claude_md":
        merged, action = install.merge_claude_md(target, call["data"].encode("latin-1"))
        return [_bytes(merged), action]
    if do == "write":
        return str(_installation(call["fields"]).write(target))
    if do == "managed_claude_section":
        return _bytes(install.managed_claude_section(call["data"].encode("latin-1")))
    if do == "record_head":
        return install.record_head(call["version"], call["profile"])
    raise ValueError(f"unknown call {do!r}")


def _command(call):
    return "update" if call["do"] == "plan" else call["do"]


def _said(error, call):
    from workflow_manager import advice, compatibility, install

    target = _path(call.get("target", "t"))
    names = ("command", "target", "release_version", "release_source", "release_cache", "release_dir",
             "manager_root", "profile")
    args = _args(dict.fromkeys(names) | {"command": _command(call), "target": str(target), "dry_run": False})
    context = advice.Context(args=args)
    said = [advice.needs_data(error, args), advice.next_step(error, context)]
    if not call.get("report"):
        return {"step": said}
    if not isinstance(error, install.InstallError):
        return {"step": said, "findings": None}
    plan = types.SimpleNamespace(writes=[], removals=[])
    report = compatibility.build_report(compatibility.read_repository(target), plan, target_version=None,
                                        latest_version=None, pinned_versions=[], refusal=error)
    return {"step": said, "findings": [
        {"severity": f.severity, "id": f.id, "title": f.title, "detail": f.detail,
         "commands": [{"family": c.family, "argv": list(c.argv), "note": c.note} for c in f.commands]}
        for f in report.findings if f.severity == compatibility.BLOCKED]}


@_in_world
def run(calls):
    results = []
    for call in calls:
        raised = []

        def answer():
            try:
                return _call(call)
            except Exception as error:
                raised.append(error)
                raise

        found = _outcome(answer)
        results.append(found | (_said(raised[0], call) if raised else {}))
    return results


@_in_world
def constants():
    from workflow_manager import install

    names = ("CLAUDE_END_MARKER", "RECORD_PATH", "RECORD_TMP_PATH", "OUTSIDE_DETAIL", "GIT_DETAIL",
             "UNKNOWN_GIT_DETAIL")
    return {name: getattr(install, name) for name in names}


@_in_world
def child_env(target):
    from workflow_manager import child_env as module

    env = module.child_env(_path(target))
    return env.get("PATH")
