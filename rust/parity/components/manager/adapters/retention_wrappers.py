"""Wrappers for `retention.py`, by the rules of `manager_wrappers.py`; `world=` as in `compatibility_wrappers.py`."""
import json
import subprocess
import sys
from pathlib import Path
from unittest import mock

from compatibility_wrappers import _in_world, _path
from source_wrappers import _outcome


def _module():
    from workflow_manager import retention

    return retention


@_in_world
def constants():
    retention = _module()
    names = ("PROGRAM", "TIMEOUT_SECONDS", "SCHEMA_VERSION", "KIND", "PATH_LIMIT", "ERROR_LIMIT", "ID_LIMIT",
             "SHOWN_LIMIT", "ARCHIVE_FROM", "REMOVE_FROM", "PRUNE_FROM", "STEP_RUN_DIRECTLY", "STEP_UPDATE_MANAGER",
             "STEP_REINSTALL", "STEP_FORGE", "STEP_RATE_LIMITED", "STEP_INCOMPLETE")
    return {"SCRIPT": str(retention.SCRIPT), "EXECUTED": [str(path) for path in retention.EXECUTED],
            **{name: getattr(retention, name) for name in names}}


@_in_world
def notes(target):
    retention = _module()
    return [retention.render_note(note(_path(target)))
            for note in (retention.not_managed_note, retention.no_script_note)]


def release_keys(versions):
    return [_outcome(lambda: _module().release_key(version)) for version in versions]


@_in_world
def fetch(calls):
    """One outcome for each {"target", "script", "timeout"}, one after the other."""
    retention, outcomes = _module(), []
    for call in calls:
        with mock.patch.object(retention, "TIMEOUT_SECONDS", call.get("timeout", retention.TIMEOUT_SECONDS)):
            outcomes.append(retention.fetch(_path(call["target"]), _path(call["script"])))
    return outcomes


@_in_world
def launch(calls):
    retention, results = _module(), []
    for call in calls:
        try:
            code, out, err = retention.launch_script(Path(call["root"]), *call.get("args", ()),
                                                     timeout=call.get("timeout", 100), script=_path(call["script"]))
            results.append({"returncode": code, "stdout": out.decode("latin-1"), "stderr": err.decode("latin-1")})
        except retention.ScriptTimeout:
            results.append("timeout")
        except OSError as error:
            results.append(f"not started: {error}")
    return results


@_in_world
def launch_from_a_new_manager(calls):
    """`launch` in an interpreter that starts in the environment of the world, as the Rust side does."""
    paths = [word for path in sys.path for word in ("--path", path)]
    # -B: the published Manager's folder is compared after the run.
    start = [sys.executable, "-s", "-S", "-B", str(Path(__file__).with_name("py_call.py"))]
    done = subprocess.run([*start, *paths, "retention_wrappers.launch"], check=True,
                          input=json.dumps({"args": [calls]}).encode(), stdout=subprocess.PIPE)
    return json.loads(done.stdout.removeprefix(b"#json\n"))
