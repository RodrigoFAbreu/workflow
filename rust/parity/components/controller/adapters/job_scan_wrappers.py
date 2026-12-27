#!/usr/bin/env python3
"""The cases of the open jobs of `job`, of what holds them, and of the supervision of a lost Controller's
worker (`c21f-*`).

1. `call(NAME, GIVEN)` is the Python side of the Rust op `jobscan.call`; GIVEN is one object. It has
   `script`, the settings of `worker_script.py`, whose folder `tree` is the `/proc` of the call and also
   holds the worker's `stdout` and `stderr`, and `context`, the identity of this boot. The rest:
    pending       runtime_root, root, generation: the open jobs, and the refusal of a step
    lock          runtime_root, root: takes the lifecycle lock
    holds         root, records: the mark of each hold, the owned processes, and whether all were judged
    guidance      root, records, then: the texts about a worker and about owned processes
    candidates    runtime_root, root, generation: for each job file, whether `resume` and `--abandon`
                  look after it
    supervise     runtime_root, root, generation, drain_detach_seconds: the log of the script, whether
                  the supervisor locks were held around the supervision, and the end
    figures       records, streams, completed_at, spawned_at, stdout_path, seconds
    review_usage  harness, model, wall_ms, facts
    drain_bound   records

2. `job_scan_wrappers.py SCENE -- COMMAND [ARG ...]` runs a scene of `job_usage_wrappers.py`. In the
   arguments of a call:
    {"locks": [[PID, PATH], ...]}    a text for `/proc/locks`: PID has the `flock` on PATH
    {"group": true}                  the process group of the scene, which exists; shown as <GROUP>
   One more action: {"hold": PATH} takes the `flock` on PATH until the end of the next call.
"""
import contextlib
import fcntl
import os
import sys
from pathlib import Path

import contract_wrappers as base
import job_record_wrappers as records
import job_usage_wrappers as usage_scene

HELD = []
STREAM_WRITTEN_AT = 1767323100


def _answer(function):
    """The value, or the exception with its evidence."""
    from controller.errors import ControllerError

    try:
        return function()
    except ControllerError as exc:
        return {"raised": type(exc).__name__, "message": exc.message, "evidence": exc.evidence}
    except KeyboardInterrupt:
        return {"raised": "KeyboardInterrupt: interrupted"}
    except Exception as exc:  # noqa: BLE001 -- the exception is the result
        return records._raised(exc)


@contextlib.contextmanager
def _processes(given):
    from unittest import mock

    import worker_script
    import worker_wrappers
    from controller import lock, worker

    context = {**dict.fromkeys(worker.CONTEXT_FIELDS), **given.get("context", {})}
    # `os.waitpid` stays as it is: Git is a real child.
    helpers = worker_wrappers._tree, contextlib.nullcontext, worker_wrappers._add
    with worker_script._scripted(given.get("script") or {}, *helpers) as script, \
            mock.patch.object(worker, "read_process_context", lambda: dict(context)), \
            mock.patch.object(lock, "read_pid_namespace", lambda: context["pid_namespace"]), \
            mock.patch.object(lock, "_read_proc_text", lambda name: (script.root / name).read_text("utf-8")):
        yield script


def call(name, given, interrupt_at=None):
    import types

    from controller import job

    records._patched([])
    job.usage_now = lambda: 1760000000.0
    runtime = Path(given["runtime_root"]) if "runtime_root" in given else None
    root = Path(given["root"]) if "root" in given else None
    repo, identity = types.SimpleNamespace(root=root), types.SimpleNamespace(generation=given.get("generation"))
    items = given.get("records", [])
    with _processes(given) as script:
        if name == "pending":
            return [_answer(lambda: [[entry.to_dict(), entry.reason] for entry in
                                     job.pending_reconciliation_jobs(runtime, repo, identity)]),
                    _answer(lambda: job._refuse_pending_reconciliation(runtime, repo, identity))]
        if name == "lock":
            return _answer(lambda: str(job._acquire_lifecycle_lock(runtime, repo).path))
        if name == "holds":
            return records._each(items, lambda record: _holds(record, root))
        if name == "guidance":
            return records._each(items, lambda record: _guidance(record, root, given.get("then")))
        if name == "candidates":
            def one(path, valid):
                found, = records._each([path], lambda path: job._supervision_candidate(
                    path, repo, identity, valid=valid) is not None)
                return found
            return [[str(path), one(path, True), one(path, False)] for path in job._job_file_paths(runtime)]
        if name == "supervise":
            return _supervise(script, runtime, repo, identity, given.get("drain_detach_seconds"))
        if name == "figures":
            return _figures(given, items)
        if name == "review_usage":
            from controller import review

            harness = review.HARNESSES[given["harness"]]
            return [job._review_usage_fields(harness, facts, model=given["model"], wall_ms=given.get("wall_ms"))
                    for facts in given["facts"]]
        if name == "drain_bound":
            return [job.applied_drain_bound(record) for record in items]
    raise ValueError(name)


def _holds(record, root):
    from controller import job

    held = job._owned_work_hold(record, root)
    owned, verifiable = job._scan_record_owned(record)
    return [held and held["resume_marked"], owned, verifiable]


def _guidance(record, root, then):
    from controller import job, worker

    process = record.get("worker_process")
    assessed = worker.assess_worker_liveness(process if isinstance(process, dict) else {})
    owned, _ = job._scan_record_owned(record)
    return [job._active_guidance("job-1", assessed, root, then=then),
            job._unverifiable_guidance("job-1", assessed, root),
            job._owned_guidance("job-1", owned, root, then=then),
            job._owned_guidance("job-1", owned, root, then=then, resume_ends=True)]


def _supervise(script, runtime, repo, identity, seconds):
    from unittest import mock

    from controller import job, worker

    locks, follow = [], worker.reattach

    def look(when):
        # The time of a reading is that of the last write to the stream.
        with contextlib.suppress(FileNotFoundError):
            os.utime(script.root / "stdout", (STREAM_WRITTEN_AT, STREAM_WRITTEN_AT))
        for path in job._job_file_paths(runtime):
            with contextlib.suppress(FileNotFoundError, IsADirectoryError), \
                    open(path.with_suffix("") / "supervisor.lock", "rb") as handle:
                try:
                    fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    when += f" {path.stem}=free"
                except BlockingIOError:
                    when += f" {path.stem}=held"
        locks.append(when)

    def followed(**record):
        look("before")
        try:
            return follow(**record)
        finally:
            look("after")

    with mock.patch.object(worker, "reattach", followed):
        end = _answer(lambda: job._supervise_records(repo, identity=identity, runtime_root=runtime,
                                                     drain_detach_seconds=seconds))
    look("end")
    if script.waits:
        script.note("end")
    return {"log": script.log, "locks": locks, "end": end}


def _figures(given, items):
    from controller import job

    streams, completed_at = given["streams"], given["completed_at"]

    def blocks(record):
        return [job._telemetry_block(record, streams, completed_at=completed_at, spawned_at=given.get("spawned_at")),
                job._telemetry_block(record, streams, completed_at=completed_at, reattached=True),
                job._codex_tester_telemetry(record, seconds=given.get("seconds"))]
    return [records._each(items, blocks), job._worker_usage_fields({"stdout_path": given["stdout_path"]})]


# -------------------------------------------------------------------- the scene

def _device(path):
    """The device of a file as `/proc/locks` shows it, which is not always that of `stat`."""
    with contextlib.closing(os.fdopen(os.open(path, os.O_RDONLY), closefd=True, mode="rb")
                            if os.path.isfile(path) else _Folder(path)) as handle:
        info = Path(f"/proc/self/fdinfo/{handle.fileno()}").read_text("utf-8")
    mount = next(line.split()[1] for line in info.splitlines() if line.startswith("mnt_id:"))
    for line in Path("/proc/self/mountinfo").read_text("utf-8").splitlines():
        fields = line.split()
        if fields[0] == mount:
            return [int(number) for number in fields[2].split(":")]
    raise SystemExit(f"no mount of {path}")


class _Folder:
    def __init__(self, path):
        self.number = os.open(path, os.O_RDONLY)

    def fileno(self):
        return self.number

    def close(self):
        os.close(self.number)


def _filled(fill):
    def run(scene, value):
        if isinstance(value, list):
            return [run(scene, item) for item in value]
        if isinstance(value, dict):
            if value.keys() == {"locks"}:
                lines = []
                for number, (pid, path) in enumerate(value["locks"], 1):
                    path = scene.path(path)
                    major, minor = _device(path)
                    lines.append(f"{number}: FLOCK  ADVISORY  WRITE {pid} {major:02x}:{minor:02x}:"
                                 f"{os.stat(path).st_ino} 0 EOF\n")
                return "".join(lines)
            if value.keys() == {"group"}:
                return os.getpgrp()
            return {fill(scene, key): run(scene, item) for key, item in value.items()}
        return fill(scene, value)
    return run


def _act(act):
    def run(scene, action):
        if isinstance(action, dict) and "hold" in action:
            HELD.append(os.open(scene.path(action["hold"]), os.O_RDONLY))
            return fcntl.flock(HELD[-1], fcntl.LOCK_EX | fcntl.LOCK_NB)
        return act(scene, action)
    return run


def _perform(perform):
    def run(scene, spec, command, out):
        shown = []
        try:
            perform(scene, spec, command, shown)
        finally:
            while HELD:
                os.close(HELD.pop())
        # Not in a time, a date or a fraction: the group can have the number of a year. A minus alone names the group for `kill`.
        out += [records.re.sub(rf"(?<!\d[-:.])\b{os.getpgrp()}\b(?![-:.]\d)", "<GROUP>", line) for line in shown]
    return run


if __name__ == "__main__":
    import scene_setup

    base.act = _act(usage_scene._act(base.act))
    base.gitops.Scene.fill = _filled(base.gitops.Scene.fill)
    prepared = records._perform
    records._perform = lambda bases: _perform(prepared(bases))
    scene_setup.run(records.main, sys.argv[1:])
