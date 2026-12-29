"""`controller.worker`'s supervision under a script (slice C13). The Rust side is
`rust/crates/workflow-controller/src/parity_ops/worker/script.rs`.

The clocks, the worker, the anchor and the signals are scripted; the stream file and the `/proc`
tree (`worker_wrappers`) are real files that the script changes. Time passes only in a wait. An
event is `[seconds, kind, data]`; `events` counts from the start, and `on` lists by a name what
follows that many seconds after an effect: `release`, `kill_group`, `end_group`, `end_anchor`,
`end_outside`. The kinds:

- `write`, `hex`: more of the stream; `stderr`: more of that file; `truncate`: the stream's new size;
- `tree`: entries for the `/proc` tree;
- `exit`: the launched worker ends with this status; `anchor_exit`: the launched anchor ends;
- `wall`: the wall clock jumps; `interrupt`: a Ctrl-C arrives.

The answer is the log and the end. In the log, `waits` stands for that many waits up to that time.
"""
import contextlib
import os
import subprocess
from datetime import datetime, timezone
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from controller import worker

START, WALL = 1000.0, 1_800_000_000.25
ENDLESS = 40_000


class Script:
    def __init__(self, settings, root, add):
        self.settings, self.root, self.add = settings, root, add
        self.now, self.jumped, self.waits, self.total = START, 0.0, 0, 0
        self.queue, self.log, self.failures = [], [], list(settings.get("fail", []))
        self.status, self.anchor_ended, self.interrupted = None, False, False
        self.plan(settings.get("events", []))

    # -- time --

    def plan(self, events):
        self.queue += [(self.now + after, kind, data) for after, kind, data in events]
        self.queue.sort(key=lambda event: event[0])

    def advance(self, to, stop=lambda: False):
        while self.queue and self.queue[0][0] <= to:
            at, kind, data = self.queue.pop(0)
            self.now = max(self.now, at)
            self.apply(kind, data)
            if self.interrupted:
                self.interrupted = False
                raise KeyboardInterrupt
            if stop():
                return
        self.now = max(self.now, to)

    def apply(self, kind, data):
        if kind in ("write", "hex"):
            with open(self.root / "stdout", "ab") as file:
                file.write(data.encode() if kind == "write" else bytes.fromhex(data))
        elif kind == "stderr":
            with open(self.root / "stderr", "ab") as file:
                file.write(data.encode())
        elif kind == "truncate":
            os.truncate(self.root / "stdout", data)
        elif kind == "tree":
            try:
                self.add(data)
            except OSError as error:
                raise SystemExit(f"a wrong script: {error}") from error
        elif kind == "exit":
            self.status = data if self.status is None else self.status
        elif kind == "anchor_exit":
            self.anchor_ended = True
        elif kind == "wall":
            self.jumped += data
        elif kind == "interrupt":
            self.interrupted = True
        else:
            raise SystemExit(f"unknown event {kind}")

    def wait(self):
        self.waits, self.total = self.waits + 1, self.total + 1
        if self.total > ENDLESS:
            raise SystemExit("an endless script")  # nothing is recorded

    def sleep(self, seconds):
        self.wait()
        self.advance(self.now + seconds)

    def time(self):
        return WALL + self.jumped + (self.now - START)

    # -- effects --

    def note(self, *what):
        if self.waits:
            self.log.append(["waits", self.waits, self.now])
            self.waits = 0
        self.log.append(list(what))

    def effect(self, name, *what):
        self.note(name, *what)
        self.plan(self.settings.get("on", {}).get(name, []))
        self.advance(self.now)

    def called(self, name, *what):
        """A callback; `fail` lists `[name, call, "error" or "interrupt"]`."""
        self.note(name, *what)
        for failure in self.failures:
            if failure[0] == name:
                failure[1] -= 1
                if failure[1] == 0:
                    raise KeyboardInterrupt if failure[2] == "interrupt" else RuntimeError("scripted")


class Worker:
    """The `Popen` of the launched worker."""

    def __init__(self, script, pid):
        self.script, self.pid = script, pid

    returncode = property(lambda self: self.script.status)

    def poll(self):
        return self.script.status

    def wait(self, timeout=None):
        script = self.script
        if script.status is not None:
            return
        script.wait()
        script.advance(script.now + (1e9 if timeout is None else timeout), lambda: script.status is not None)
        if script.status is None:
            raise subprocess.TimeoutExpired("scripted", timeout)


class Anchor:
    def __init__(self, script, pid):
        self.script, self.pid = script, pid

    def poll(self):
        return 0 if self.script.anchor_ended else None

    def send_signal(self, number):
        self.script.effect("release", int(number))


def _shown(end):
    if isinstance(end, worker.DrainDetached):
        return {"drain_detached_at": end.drain_detached_at, "remaining": list(end.remaining),
                "returncode": end.returncode, "worker_state": end.worker_state,
                "supervisor_facts": end.supervisor_facts, "drain_detach_seconds": end.drain_detach_seconds}
    return end and vars(end)


@contextlib.contextmanager
def _scripted(settings, tree, noted_waits, add):
    changed = []
    with tree([], changed) as root, noted_waits(), contextlib.ExitStack() as stack:
        for name in ("stdout", "stderr"):
            (root / name).write_text(settings.get(name, ""))
        script = Script(settings, root, lambda entries: add(root, changed, entries))
        script.add(settings.get("tree", []))

        def kill(pid, number):
            script.effect("release" if number == 10 else "end_anchor", int(number), pid)
        clock = SimpleNamespace(monotonic=lambda: script.now, time=script.time, sleep=script.sleep)
        patches = {"_proc_root": lambda: root, "time": clock, "_utc_now": lambda: datetime.fromtimestamp(
            script.time(), timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"), **settings.get("timing", {})}
        for name, value in patches.items():
            stack.enter_context(mock.patch.object(worker, name, value))
        stack.enter_context(mock.patch.object(os, "kill", kill))
        yield script


def _ended(script, run):
    try:
        end = _shown(run())
    except KeyboardInterrupt:
        end = {"exception": "KeyboardInterrupt"}
    except Exception as error:
        end = {"exception": type(error).__name__, "message": str(error).replace(str(script.root), "TREE")}
    if script.waits:
        script.note("end")
    return {"log": script.log, "end": end}


def supervise(settings, *helpers):
    """The supervision of a launch, from the moment both processes run."""
    with _scripted(settings, *helpers) as script:
        process = worker.WorkerProcess(pid=settings["pid"], pgid=settings["pgid"], start_ticks=settings["start_ticks"],
                                       boot_id=None, pid_namespace=None, hostname=None, machine_id=None)
        ownership = worker._Ownership(tag=settings["tag"], worker_process=process, anchor_pid=settings["anchor"],
                                      baseline={settings["anchor"]}, adopting=True)

        def kill_group(pid):
            if script.status is None:
                script.status = -9
            script.effect("kill_group", pid)

        def end_anchor(_anchor):
            script.anchor_ended = True
            script.effect("end_anchor")

        def end_outside():
            script.effect("end_outside", list(ownership.outside_group))

        def reap_killed(baseline, pgid, others):
            script.note("reap_killed", sorted(baseline), pgid, list(others))

        def collect(*, force_full):
            if force_full:
                script.note("collect")
        supervision = worker._Supervision(
            proc=Worker(script, settings["pid"]), anchor=Anchor(script, settings["anchor"]), worker_process=process,
            reader=None, stdout_path=script.root / "stdout", stderr_path=script.root / "stderr",
            timeout=settings.get("timeout"), on_state_change=lambda *what: script.called("state", *what),
            on_group_drain=lambda *what: script.called("group_drain", *what), ownership=ownership,
            reaping=SimpleNamespace(collect=collect), drain_detach_seconds=settings.get("drain_detach_seconds"))
        ownership.end_outside_group = end_outside
        patches = {"_kill_process_group": kill_group, "_end_anchor": end_anchor, "_reap_killed_children": reap_killed,
                   "_end_drained_group": lambda process: script.effect("end_group", process.pid)}
        with open(script.root / "stdout", "rb") as supervision.reader, \
                mock.patch.multiple(worker, **patches):
            return _ended(script, supervision.run)


RECORD = ("worker_process", "anchor", "ownership_tag", "state", "owned_processes", "owned_processes_seen_count",
          "ending_offset", "wakeup_overdue_declared_at", "command_lifecycle_overdue_declared_at",
          "command_lifecycle_overdue_command_uuid", "settled_wakeups", "classify", "drain_detach_seconds")


@contextlib.contextmanager
def own_namespace(proc):
    """The folder `proc` numbers the processes of this namespace: its `self` names this one."""
    link = Path(proc) / "self"
    link.symlink_to(str(os.getpid()))
    try:
        yield
    finally:
        link.unlink()


def _boot_of_the_scenes():
    """What the recorded processes of the scenes name."""
    return mock.patch.object(worker, "read_process_context", lambda: {
        "boot_id": "b", "pid_namespace": "n", "hostname": "h", "machine_id": None})


def reattach(settings, *helpers):
    """`reattach` with the values of `record`. The end of its anchor is a signal to it."""
    with _scripted(settings, *helpers) as script, _boot_of_the_scenes():
        record = {"worker_process": None, "anchor": None, "ownership_tag": None, **settings["record"]}
        if not set(record) <= set(RECORD):
            raise SystemExit("an unknown value of the record")
        return _ended(script, lambda: worker.reattach(
            stdout_path=script.root / settings.get("stdout_name", "stdout"), stderr_path=script.root / "stderr",
            on_state_change=lambda *what: script.called("state", *what), **record))


def scan_recorded(entries, tag, process, anchor, owned, *helpers):
    with _scripted({"tree": entries}, *helpers), _boot_of_the_scenes():
        return worker.scan_recorded_owned_processes(ownership_tag=tag, worker_process=process, anchor=anchor,
                                                    owned_processes=owned)


def replay(data, settled):
    """What a supervision uses of the replayed stream, and the same after the rest of a cut line."""
    out = []
    stream = worker.replay_stream(bytes.fromhex(data), settled)
    for rest in (b"", b"\n"):
        stream.feed(rest)
        out.append({
            "turns": len(stream.turns), "turn_open": stream.turn_open, "offset": stream.offset,
            "quiescent": stream.quiescent(), "has_owned_work": stream.has_owned_work(),
            "open_tasks": list(stream.open_tasks()),
            "wakeups": [[w.tool_use_id, w.state, w.settled_by, w.matched_by] for w in stream.wakeups.values()],
            "brackets": [[b.command_uuid, b.state, list(b.turns_opened)] for b in stream.brackets],
        })
    return out


def supervision_constants():
    names = ("WORKER_STATES", "_SUPERVISE_POLL_SECONDS", "_ACTIVE_POLL_SECONDS", "_ACTIVE_STREAM_SECONDS",
             "_OWNERSHIP_SCAN_SECONDS", "_ANCHOR_READY_SECONDS", "_DRAIN_POLL_SECONDS", "WAKEUP_GRACE_SECONDS",
             "COMMAND_LIFECYCLE_GRACE_SECONDS", "WAKEUP_SETTLE_SECONDS", "DRAIN_DETACH_SECONDS", "OWNED_PROCESS_SAMPLE")
    return {name: getattr(worker, name) for name in names}
