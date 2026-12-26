"""Follow a run or a job, or ask what a job is doing, while its files change (`c22c-*`).

`script(config, scenes)` is the Python side of the Rust op `observe.follow`. Nothing waits: a pause of
the follower moves the clocks on, and the scene changes the files, as other processes would.

config: `epoch`, the first second of the clock; `context`, the identity of this boot; `prepare`, the
actions before each scene. The folder `proc` stands for `/proc`. There every descriptor of this process
is one of the same file, inode 7 of device 0:1, so that `proc/locks` can name a holder of a lock file.

A scene has a `note`, `prepare`, and one of
    follow     "run" or "job", with `id` and, where they are not the default, `from_start`,
               `json_output`, `heartbeat_seconds` and `replay_events`
    activity   a list of records, with `last_event_seconds`
and for a follow
    pauses     {N: actions during pause N}
    interrupt  a Ctrl-C during that pause
    sink       {"off_after": N} or {"error_after": N}: what it does once it has N lines
An action is a list:
    ["write", PATH, TEXT or JSON], ["append", PATH, TEXT or JSON]    JSON is followed by a line end
    ["append_hex", PATH, HEX], ["append_times", PATH, TEXT, N]
    ["mkdir", PATH], ["remove", PATH], ["stop"]

The result of a follow is its lines, the pauses between them as [seconds, how often], and its end.
A line of more than 400 characters is shown as its length and its two ends.
"""

import datetime
import json
import os
import shutil
import threading
import time
from contextlib import ExitStack
from pathlib import Path
from unittest.mock import patch

from controller import lock, observe, worker

PROC = Path("proc")
MOST_PAUSES = 1000


class _World:
    """The clocks, the files and what the follower did."""

    def __init__(self, epoch, scene):
        self.epoch, self.scene = epoch, scene
        self.milliseconds, self.pauses = 0, 0
        self.stop, self.disabled = threading.Event(), False
        self.sink_plan, self.lines, self.log = scene.get("sink", {}), 0, []

    def now(self):
        return self.epoch + self.milliseconds // 1000

    def monotonic(self):
        return self.milliseconds / 1000

    def sleep(self, seconds):
        self.pauses += 1
        self.milliseconds += round(seconds * 1000)
        actions = self.scene.get("pauses", {}).get(str(self.pauses), [])
        if self.log and isinstance(self.log[-1], list) and self.log[-1][0] == seconds:
            self.log[-1][1] += 1
        else:
            self.log.append([seconds, 1])
        for action in actions:
            self.act(*action)
        if actions:
            self.log.append(f"-- changed in pause {self.pauses}")
        if self.scene.get("interrupt") == self.pauses:
            raise KeyboardInterrupt
        if self.pauses >= MOST_PAUSES:
            raise SystemExit("the follow does not end: the scene is wrong")

    def act(self, kind, name=None, content="", times=1):
        if kind == "stop":
            return self.stop.set()
        path = Path(name)
        if kind == "mkdir":
            return path.mkdir(parents=True)
        if kind == "remove":
            return shutil.rmtree(path) if path.is_dir() else path.unlink()
        path.parent.mkdir(parents=True, exist_ok=True)
        if kind == "append_hex":
            data = bytes.fromhex(content)
        elif isinstance(content, str):
            data = content.encode("utf-8") * times
        else:
            data = json.dumps(content).encode("utf-8") + b"\n"
        with open(path, "wb" if kind == "write" else "ab") as handle:
            handle.write(data)
        os.utime(path, (self.now(), self.now()))
        return None

    def __call__(self, text):
        if self.lines == self.sink_plan.get("error_after"):
            raise BrokenPipeError(32, "Broken pipe")
        if self.disabled:
            return
        self.lines += 1
        self.log.append(text if len(text) <= 400 else {"characters": len(text), "ends": [text[:60], text[-60:]]})
        self.disabled = self.lines == self.sink_plan.get("off_after")


def _raised(exc):
    return {"exception": type(exc).__name__, "message": str(exc)}


def _follow(scene, world):
    given = {key: scene[key] for key in ("from_start", "json_output", "heartbeat_seconds", "replay_events")
             if key in scene}
    function = observe.follow_run if scene["follow"] == "run" else observe.follow_job
    try:
        end = function(Path("runtime"), scene["id"], world, stop=world.stop, **given)
        world.log.append({"returned": end})
    except (Exception, KeyboardInterrupt) as exc:
        world.log.append(_raised(exc))
    return world.log


def _activities(scene):
    shown = []
    for record in scene["activity"]:
        try:
            shown.append(observe.job_activity(record, Path("runtime"),
                                              last_event_seconds=scene.get("last_event_seconds")))
        except Exception as exc:
            shown.append(_raised(exc))
    return shown


def _own_process():
    own = PROC / str(os.getpid())
    (own / "fdinfo").mkdir(parents=True)
    for number in range(64):
        (own / "fdinfo" / str(number)).write_text("pos:\t0\nflags:\t02\nmnt_id:\t5\nino:\t7\n", "utf-8")
    (own / "mountinfo").write_text("5 1 0:1 / / rw - tmpfs tmpfs rw\n", "utf-8")
    (PROC / "self").symlink_to(str(os.getpid()))


def _run(config, scene):
    world = _World(config["epoch"], scene)
    context = dict.fromkeys(worker.CONTEXT_FIELDS) | config["context"]

    class MovingClock(datetime.datetime):
        @classmethod
        def now(cls, tz=None):
            now = datetime.datetime.fromtimestamp(world.now(), datetime.timezone.utc)
            return now.astimezone(tz) if tz is not None else now.astimezone().replace(tzinfo=None)

    with ExitStack() as stack:
        stack.callback(shutil.rmtree, "runtime", ignore_errors=True)
        stack.callback(shutil.rmtree, PROC)
        _own_process()
        for action in [*config.get("prepare", []), *scene.get("prepare", [])]:
            world.act(*action)
        stack.enter_context(patch.object(observe.datetime, "datetime", MovingClock))
        for name, value in (("time", world.now), ("monotonic", world.monotonic), ("sleep", world.sleep)):
            stack.enter_context(patch.object(time, name, value))
        stack.enter_context(patch.object(worker, "read_process_context", lambda: dict(context)))
        stack.enter_context(patch.object(worker, "_proc_root", lambda: PROC))
        stack.enter_context(patch.object(lock, "_read_proc_text", lambda name: (PROC / name).read_text("utf-8")))
        stack.enter_context(patch.object(lock, "read_pid_namespace", lambda: context["pid_namespace"]))
        return {scene["note"]: _follow(scene, world) if "follow" in scene else _activities(scene)}


def script(config, scenes):
    with patch.dict(os.environ, {"TZ": "UTC0"}):
        time.tzset()
        try:
            return [_run(config, scene) for scene in scenes]
        finally:
            # The zone of the environment comes back with the end of the patch.
            os.environ.pop("TZ")
            time.tzset()
