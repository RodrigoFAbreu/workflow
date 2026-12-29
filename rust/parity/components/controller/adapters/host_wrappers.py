"""The calls of `functional_run_wrappers.py` for the rerun on the host (`c16c-*`).

["host_rerun", CANDIDATE, {"flows", "entries", "setup", "runtime_root", "job_id", "timeout_seconds", "runs", "snapshots",
                           "clock", "nonces"}]
    CANDIDATE is what `capture_candidate` kept. The clock is a list of milliseconds, of which the last one repeats, as the
    last snapshot does. A null clock or null nonces are the module's own.
["host_calls"]
    every program and snapshot that was asked for since the last such call, in their order

A program answers with {"out": BYTES, "err": BYTES, "exit": STATUS or null, "timed_out": true}, after the scene's script
"do". {"shell": true} runs its last argument with /bin/sh instead. {"raise": [CLASS, TEXT]} raises, here and in a list
of snapshots.
"""
import os
import subprocess
import time
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import functional_wrappers as shared

CALLS = []


def raised(given):
    from controller.errors import ControllerError

    name, text = given
    if name == "TimeoutExpired":
        return subprocess.TimeoutExpired(text, 5)
    classes = {"ControllerError": ControllerError, "OSError": OSError, "ValueError": ValueError, "RuntimeError": RuntimeError,
               "SubprocessError": subprocess.SubprocessError, "KeyboardInterrupt": KeyboardInterrupt}
    return classes[name](*([text] if text else []))


def answer(given, shell, command, cwd, env, stdin):
    """What a scripted program did: its status, whether its time was over, and its output."""
    if "do" in given:
        shell(given["do"])
    if "raise" in given:
        raise raised(given["raise"])
    if given.get("shell"):
        done = subprocess.run(["/bin/sh", "-c", command[-1]], cwd=cwd, env=env, input=(stdin or "").encode(), capture_output=True)
        return SimpleNamespace(exit_code=done.returncode, timed_out=False, stdout=done.stdout, stderr=done.stderr)
    return SimpleNamespace(exit_code=given.get("exit", 0), timed_out=given.get("timed_out", False),
                           stdout=shared.raw(given.get("out", "")), stderr=shared.raw(given.get("err", "")))


def host_rerun(fr, candidate, given, shell, path):
    runs, snapshots, clock = iter(given["runs"]), list(given["snapshots"]), list(given.get("clock") or [])
    nonces = given.get("nonces") and iter(given["nonces"])

    def run(command, *, cwd, env, timeout, stdin_text=None):
        CALLS.append({"run": command, "cwd": cwd, "env": sorted(env.items()),
                      "timeout": timeout if clock else None})
        return answer(next(runs), shell, command, cwd, env, stdin_text)

    def snapshot(root, *, exclude):
        CALLS.append({"snapshot": root, "without": exclude})
        found = snapshots.pop(0) if len(snapshots) > 1 else snapshots[0]
        if "raise" in found:
            raise raised(found["raise"])
        return found

    def monotonic():
        return (clock.pop(0) if len(clock) > 1 else clock[0]) / 1000

    entries = [fr.Entry(item["flow_id"], item["status"], item["summary"], item.get("reason"), Path(item["log_path"]),
                        item["log_digest"], None, item.get("rerun")) for item in given["entries"]]
    with mock.patch.object(fr, "time", SimpleNamespace(monotonic=monotonic) if clock else time), \
            mock.patch.object(fr, "secrets", SimpleNamespace(token_hex=lambda size: next(nonces)) if nonces else fr.secrets):
        found, report = fr.host_rerun(
            candidate, [fr.Flow(*item) for item in given["flows"]], entries, setup=given["setup"],
            runtime_root=Path(path(given["runtime_root"])), job_id=given["job_id"], timeout_seconds=given["timeout_seconds"],
            run=run, snapshot=snapshot, ownership_var="OWNER", ownership_tag="tag")
    shown = [{**vars(item), "log_path": str(item.log_path), "log_content": shared.shown_bytes(item.log_content)}
             for item in found]
    return {"entries": shown, "report": report}


def call(fr, name, args, kept, shell, path):
    """None: `name` is no call of this file."""
    if name == "host_rerun":
        return host_rerun(fr, kept[args[0]], args[1], shell, path)
    if name == "host_calls":
        found = list(CALLS)
        CALLS.clear()
        return found
    if name == "host_launcher":
        return fr.host_launcher()
    if name == "host_script":
        return fr.host_script(*args[:2])  # a third argument of a scene is the token, which goes on stdin
    if name == "host_rerun_env":
        home, search, variable, tag = args
        return sorted(fr.host_rerun_env(Path(path(home)), path=path(search), ownership_var=variable,
                                        ownership_tag=tag).items())
    if name == "host_constants":
        return {"HOST_RERUN": fr.HOST_RERUN, "HOST_SUMMARY_PREFIX": fr.HOST_SUMMARY_PREFIX,
                "UNSHARE_FLAGS": fr.UNSHARE_FLAGS}
    return None
