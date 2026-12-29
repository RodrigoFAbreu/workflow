#!/usr/bin/env python3
"""The cases of the supervisor lock of `job` (`c21c-supervisor-*`).

1. `call(NAME, GIVEN)` is the Python side of the Rust op `jobsupervisor.call`; GIVEN is one object:
    probe    runtime_root, records: the answer and the holders for the job of each record
    judge    answer, holders, proc, records: the same, for what `/proc/locks` is said to show and for the
             processes of the folder "proc"
    lock     runtime_root, job_id, record, nothing_done, look: takes the lock, runs the command `look` in
             a child, releases the lock and runs it again

2. `job_supervisor_wrappers.py SCENE -- COMMAND [ARG ...]` runs COMMAND (one side) for each call of SCENE:
    {"call": NAME, "note": TEXT, "args": GIVEN, "options": {...}, "files": {PATH: TEXT}, "links": {PATH: TO},
     "holders": {NAME: {"path": PATH, "seconds": N, "shared": true}}}
   A holder is a process that has the `flock` on PATH before the call starts, and lets it go after N
   seconds, or after the call. `$root` is the folder of the call, `$look` the command of 3. for PATH in
   {"look": PATH}, and {"pid": NAME} and {"ticks": NAME} say which process a holder is. The ids are shown
   as `<NAME>`. It says how long the call took only as "waited" when that was a second or more.

3. `job_supervisor_wrappers.py look PATH` says whether the lock of PATH is free for a new process, and how
   many descriptors of the file it was born with.
"""
import fcntl
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

HOLDER = """import fcntl, sys, time
handle = open(sys.argv[1], "rb")
fcntl.flock(handle, fcntl.LOCK_SH if sys.argv[3] == "shared" else fcntl.LOCK_EX)
print("held", flush=True)
time.sleep(float(sys.argv[2]))
"""


def call(name, given, interrupt_at=None):
    from unittest import mock

    import worker_script
    from controller import job, lock, worker

    if name == "probe":
        return [job.supervisor_probe(Path(given["runtime_root"]), record) for record in given["records"]]
    if name == "judge":
        shown = given["answer"], tuple(given["holders"])
        with mock.patch.object(lock, "probe_file_lock", lambda path: shown), \
                mock.patch.object(worker, "_proc_root", lambda: Path(given["proc"])), \
                worker_script.own_namespace(given["proc"]):
            return [job.supervisor_probe(Path("/runtime"), record) for record in given["records"]]
    if name == "lock":
        def look():
            # A descriptor without `O_CLOEXEC` would reach the child.
            return subprocess.run(given["look"], close_fds=False, stdout=subprocess.PIPE, text=True).stdout \
                if given.get("look") else ""

        with job._supervisor_lock(Path(given["runtime_root"]), given["job_id"], record=given.get("record"),
                                  nothing_done=given["nothing_done"]) as path:
            held = look()
        return {"path": str(path), "held": held, "released": look()}
    raise ValueError(name)


def look(path):
    born = [name for name in os.listdir("/proc/self/fd")
            if os.path.exists(f"/proc/self/fd/{name}") and os.path.samefile(f"/proc/self/fd/{name}", path)]
    with open(path, "rb") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            answer = "free"
        except BlockingIOError:
            answer = "held"
    print(f"{answer}, {len(born)} inherited", end="")


def _ticks(pid):
    return int(Path(f"/proc/{pid}/stat").read_text("utf-8").rpartition(")")[2].split()[19])


def _filled(value, root, holders):
    if isinstance(value, str):
        return value.replace("$root", str(root))
    if isinstance(value, list):
        return [_filled(item, root, holders) for item in value]
    if not isinstance(value, dict):
        return value
    if value.keys() == {"pid"} and isinstance(value["pid"], str):
        return holders[value["pid"]].pid
    if value.keys() == {"ticks"}:
        return _ticks(holders[value["ticks"]].pid)
    if value.keys() == {"look"}:
        return [sys.executable, os.path.abspath(__file__), "look", _filled(value["look"], root, holders)]
    return {key: _filled(item, root, holders) for key, item in value.items()}


def _perform(spec, number, command):
    root = Path(os.environ["HOME"]).resolve() / f"call-{number}"
    root.mkdir()
    for path, text in spec.get("files", {}).items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_text(text, "utf-8")
        (root / path).chmod(0o644)
    for path, to in spec.get("links", {}).items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        os.symlink(to, root / path)
    holders = {}
    try:
        for name, stated in spec.get("holders", {}).items():
            path = root / stated["path"]
            path.parent.mkdir(parents=True, exist_ok=True)
            path.touch()
            path.chmod(0o644)
            holders[name] = subprocess.Popen(
                [sys.executable, "-c", HOLDER, path, str(stated.get("seconds", 100)),
                 "shared" if stated.get("shared") else "alone"], stdout=subprocess.PIPE)
            if holders[name].stdout.readline() != b"held\n":
                raise SystemExit(f"the holder {name} did not start")
        request = {"op": "jobsupervisor.call", "args": [spec["call"], _filled(spec["args"], root, holders)],
                   "kwargs": spec.get("options", {})}
        started = time.monotonic()
        side = subprocess.run(command, cwd=root, input=json.dumps(request).encode("utf-8"), capture_output=True,
                              timeout=100)
        waited = time.monotonic() - started >= 1
        if side.returncode or side.stderr:
            raise SystemExit(f"{spec['call']}: the side exited {side.returncode}: {side.stderr.decode()}")
    finally:
        for holder in holders.values():
            holder.kill()
            holder.wait()
            holder.stdout.close()
    text = side.stdout.decode("utf-8")
    for name, holder in holders.items():
        # Not in a time or a fraction.
        text = re.sub(rf"(?<!\d[-:.])\b{holder.pid}\b(?![-:.]\d)", f"<{name}>", text)
    lines = [f"== {spec['call']}: {spec['note']}", *text.replace(str(root), "<ROOT>").splitlines()]
    if spec.get("timed") and waited:
        lines.append("   waited")
    for path in sorted(path for path in (root / "runtime").rglob("*.lock") if path.is_file()):
        lines.append(f"   {path.lstat().st_mode & 0o777:o} {path.relative_to(root)}, {path.lstat().st_size} bytes")
    return lines


def main(argv):
    if argv[:1] == ["look"]:
        return look(argv[1])
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    calls = json.loads(Path(argv[0]).read_text("utf-8"))["calls"]
    for number, spec in enumerate(calls):
        print("\n".join(_perform(spec, number, argv[2:])))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
