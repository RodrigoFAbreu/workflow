#!/usr/bin/env python3
"""The cases of whole lifecycles over several commands (`c24c2-*`).

    cli_lifecycle_wrappers.py SCENE [--pythonpath DIR] -- PROGRAM [ARG ...]

It is `cli_step_wrappers.py`, whose docstring has the fields of SCENE, with four things more.

1. A later call can name what an earlier command made: `$id1` is the first id, as `<ID 1>` is in the output.

2. `lost.py` in the scene, for a Controller that was killed while its worker ran:
       lost.py log       the events of every job, with their numbers, and the number in its record
       lost.py go        lets the worker go on
       lost.py release   lets the worker go on, ends the anchor that the lost Controller left, waits until nothing of
                         the worker runs and the lifecycle lock is free, and tells what the worker wrote
       lost.py end PID.. ends processes of the scene and waits until they are gone
       lost.py worker    ends the recorded worker alone; `group` its whole group; `owned` what the record says it left
       lost.py anchor    tells whether the recorded anchor runs
       lost.py attached  succeeds while a Controller watches an open job
       lost.py copy NAME another open record of the target: the one of the lost job as COMPLETED, without its worker
       lost.py seen      what the open job's record says of its worker now
   A worker waits with `held`: it says that it runs (`work/ready`) and waits for a word in the pipe `work/go`,
   with no process of its own. It also has the functions of
   `tests/fake_worker/prelude.sh` of the Rust crate for tasks in the background, wakeups and their brackets.

3. A call can have "during": calls that are made while its command runs, once `when` succeeded and before `then`. Their
   output is shown with the command's own, after `[meanwhile]`.

   "after" is a script that runs when the command has ended, before anything of the scene is looked at.

The time of the last write of a record is not shown.

4. "hub": a SignalHub on the loopback, which the user's configuration of the scene names, with a made-up key. Its value is
   true, for a hub that answers as SignalHub does, also to a key that it had before; or the list of answers, as in
   `notify_wrappers.Servers`; or "closed", for an address where nothing listens. What it was sent is shown after each
   command: the kind of the notice, its severity, its context, its identity, and whether the key came with it. An identity
   can be a digest, which is not shown, so each one has a number too: the same number is the same identity.
"""
import json
import os
import re
import sys
import time
from pathlib import Path

import contract_wrappers as base
import cli_step_wrappers as steps
import cli_target_wrappers as views
import functional_wrappers as shared
import notify_wrappers

KEY = "c24c2-made-up"

LOST = r'''
import fcntl, glob, json, os, signal, sys, time


def records():
    found = []
    for path in sorted(glob.glob("rt/jobs/*.json"), key=os.path.getmtime):
        try:
            record = json.load(open(path))
        except (OSError, ValueError):
            continue
        if isinstance(record, dict):
            found.append(record)
    return found


def ticks(pid):
    try:
        return int(open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[19])
    except (OSError, ValueError, IndexError):
        return None


def state(pid):
    try:
        return open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[0]
    except (OSError, IndexError):
        return None


def runs(pid):
    return state(pid) not in (None, "Z", "X", "x")


def members(pgid):
    found = []
    for name in filter(str.isdigit, os.listdir("/proc")):
        try:
            fields = open(f"/proc/{name}/stat").read().rsplit(")", 1)[1].split()
        except (OSError, IndexError):
            continue
        if int(fields[2]) == pgid and fields[0] not in ("Z", "X", "x"):
            found.append(int(name))
    return found


def free():
    lock = os.open("repo/.git", os.O_RDONLY)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return True
    except BlockingIOError:
        return False
    finally:
        os.close(lock)


def until(done, what):
    end = time.monotonic() + 40
    while not done():
        if time.monotonic() > end:
            sys.exit(f"never: {what}")
        time.sleep(0.02)


def log():
    for number, record in enumerate(records(), 1):
        path = f"rt/jobs/{record['job_id']}/events.jsonl"
        events = [json.loads(line) for line in open(path)] if os.path.isfile(path) else []
        print(f"job {number}:", ", ".join(f"{event.get('seq')} {event.get('event')}" for event in events), "| record", record.get("event_seq"))


def go():
    """The worker reads the pipe, or it is gone."""
    end = time.monotonic() + 20
    while time.monotonic() < end:
        try:
            pipe = os.open("work/go", os.O_WRONLY | os.O_NONBLOCK)
        except OSError:
            time.sleep(0.02)
            continue
        os.write(pipe, b"go\n")
        os.close(pipe)
        return


def release():
    go()
    for record in records():
        anchor, worker = record.get("worker_anchor"), record.get("worker_process")
        if not isinstance(worker, dict) or record.get("status") != "LAUNCHED":
            continue
        if isinstance(anchor, dict) and ticks(anchor["pid"]) == anchor["start_ticks"]:
            os.kill(anchor["pid"], signal.SIGKILL)
            print("the anchor is ended")
        gone = lambda one: not isinstance(one, dict) or ticks(one["pid"]) != one.get("start_ticks") or not runs(one["pid"])
        until(lambda: not members(worker["pgid"]) and gone(worker) and gone(anchor) and free(), "the worker ends")
        print("nothing of the worker runs, and the lock is free")
        stream = record.get("worker_streams", {}).get("stdout_path")
        if stream and os.path.exists(stream):
            print("the worker wrote:", ", ".join(json.loads(line).get("type", "?") for line in open(stream)))


def end(pids):
    for pid in pids:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    until(lambda: not any(runs(pid) for pid in pids), "the processes end")
    print("ended")


def lost():
    """The open job that has a worker in its record, or the newest open one."""
    found = [record for record in records() if record.get("status") in ("LAUNCHED", "COMPLETED")] or records()
    return ([record for record in found if isinstance(record.get("worker_process"), dict)] or found)[-1]


def worker():
    process = lost()["worker_process"]
    if ticks(process["pid"]) == process["start_ticks"]:
        os.kill(process["pid"], signal.SIGKILL)
    until(lambda: not runs(process["pid"]), "the worker ends")
    print("the worker is ended;", "something of its group runs" if members(process["pgid"]) else "nothing of its group runs")


def group():
    process = lost()["worker_process"]
    end(members(process["pgid"]))


def owned():
    if not records():
        print("no job")
        return
    entries = (lost().get("worker_state") or {}).get("owned_processes") or []
    end([entry["pid"] for entry in entries if ticks(entry["pid"]) == entry["start_ticks"]])


def anchor():
    process = lost().get("worker_anchor")
    alive = isinstance(process, dict) and ticks(process["pid"]) == process["start_ticks"] and runs(process["pid"])
    print("the anchor runs" if alive else "the anchor has ended")


def attached():
    path = f"rt/jobs/{lost()['job_id']}/supervisor.lock"
    if not os.path.exists(path):
        sys.exit(1)
    lock = os.open(path, os.O_RDONLY)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        # The record says since when the worker is in its state, in whole seconds, and the next one is to differ.
        time.sleep(1.1)
        sys.exit(0)
    sys.exit(1)


def copy(name):
    record = {key: value for key, value in lost().items() if key not in (
        "worker_state", "worker_anchor", "worker_process", "ownership_tag", "worker_streams")}
    record.update(job_id=name, status="COMPLETED", worker_outcome="FAILURE")
    with open(f"rt/jobs/{name}.json", "w") as file:
        file.write(json.dumps(record, indent=2, sort_keys=True) + "\n")


def seen():
    if not records():
        print("no job")
        return
    record = lost()
    state = record.get("worker_state") or {}
    waits = state.get("waiting_on") or {}
    print("status", record.get("status"), "| state", state.get("state"), "| tasks", len(waits.get("tasks") or []), "| wakeups",
          [wakeup.get("state") for wakeup in waits.get("wakeups") or []], "| brackets", len(waits.get("command_lifecycles") or []),
          "| owned", [entry.get("source") for entry in state.get("owned_processes") or []],
          "| not owned", [[entry.get("pattern"), entry.get("cmdline")] for entry in state.get("excluded_processes") or []],
          "| detached" if "drain_detached_at" in record else "", "| end of the stream known" if record.get("ending_offset") is not None else "")


if sys.argv[1] == "end":
    end([int(word) for word in sys.argv[2:]])
elif sys.argv[1] == "copy":
    copy(sys.argv[2])
else:
    {"log": log, "go": go, "release": release, "worker": worker, "group": group, "owned": owned, "anchor": anchor, "attached": attached,
     "seen": seen}[sys.argv[1]]()
'''
#: `held` says that the worker runs, and waits until the scene lets it go on, but not for ever.
#: `stamp` puts the time into `at`, and its milliseconds since 1970 into `now`, with no process at all: a waiting worker is
#: looked at for processes, and a `date` or a subshell of it would be counted or not, as it happens. @BOOT@ is when
#: `/proc/uptime` was 0; the date is that of the days since 1 March of the year 0.
HELD = r'''held() { echo > "$here/ready"; read go < "$here/go"; }
stamp() {
    read _up _idle < /proc/uptime
    now=$((@BOOT@ + ${_up%.*} * 1000 + 1${_up#*.}0 - 1000)); _s=$((now / 1000 % 86400)); _d=$((now / 86400000 + 719468))
    _e=$((_d / 146097)); _d=$((_d % 146097)); _y=$(((_d - _d / 1460 + _d / 36524 - _d / 146096) / 365))
    _d=$((_d - 365 * _y - _y / 4 + _y / 100)); _m=$(((5 * _d + 2) / 153)); _d=$((101 + _d - (153 * _m + 2) / 5))
    _y=$((_y + 400 * _e + _m / 10)); _m=$((101 + (_m + 2) % 12))
    _h=$((100 + _s / 3600)); _n=$((100 + _s / 60 % 60)); _s=$((100 + _s % 60)); _f=$((1000 + now % 1000))
    at="$_y-${_m#1}-${_d#1}T${_h#1}:${_n#1}:${_s#1}.${_f#1}Z"
}
# clock: the turns that follow say the time of the clock, as the tools do, and not a fixed one.
clock() { words() { stamp; say '{"type":"assistant","session_id":"s","parent_tool_use_id":null,"timestamp":"'"$at"'","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}'; }; }
continuation() { init; words; "$@"; result ',"origin":{"kind":"task-notification"}'; }
tool() { stamp; say '{"type":"assistant","session_id":"s","parent_tool_use_id":null,"timestamp":"'"$at"'","message":{"role":"assistant","content":[{"type":"tool_use","id":"'"$1"'","name":"'"$2"'","input":'"$3"'}]}}'; }
answer() { stamp; say '{"type":"user","session_id":"s","parent_tool_use_id":null,"timestamp":"'"$at"'","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"'"$1"'","content":"'"$2"'","is_error":false}]}'"$3"'}'; }
tasks() {
    list=
    for id; do list="$list${list:+,}"'{"task_id":"'$id'","task_type":"local_bash","description":"suite"}'; done
    say '{"type":"system","subtype":"background_tasks_changed","session_id":"s","tasks":['"$list"']}'
}
begun() {
    tool "t_$1" Bash '{"command":"x","run_in_background":true}'
    tasks "$1"
    say '{"type":"system","subtype":"task_started","session_id":"s","task_id":"'$1'","tool_use_id":"t_'$1'","description":"suite","is_backgrounded":true,"task_type":"local_bash"}'
    answer "t_$1" running
}
ended() {
    id=$1; shift
    tasks "$@"
    say '{"type":"system","subtype":"task_updated","session_id":"s","task_id":"'$id'","patch":{"status":"completed","end_time":1}}'
    say '{"type":"system","subtype":"task_notification","session_id":"s","task_id":"'$id'","tool_use_id":"t_'$id'","status":"completed","summary":"x"}'
}
notified() { ended "$@"; continuation; }
wakeup() {
    tool "$1" ScheduleWakeup '{"delaySeconds":'$2',"reason":"r","prompt":"p"}'; stamp
    answer "$1" "Next wakeup scheduled for 00:00:00 (in $2s)." ',"tool_use_result":{"scheduledFor":'$((now + $2 * 1000))',"clampedDelaySeconds":'$2',"wasClamped":false}'
}
stop() {
    tool "$1" ScheduleWakeup '{"stop":true}'
    answer "$1" "Loop stopped" ',"tool_use_result":{"scheduledFor":0,"clampedDelaySeconds":0,"wasClamped":false,"stopped":true,"cancelledWakeups":'$2'}'
}
bracket() { say '{"type":"command_lifecycle","session_id":"s","command_uuid":"'$1'","state":"'$2'"}'; }
fire() { uuid=$1; shift; bracket $uuid started; turn "$@"; bracket $uuid completed; }
'''


class Scene(steps.Scene):
    def build(self, command):
        self.servers, self.told, self.notices = None, 0, {}
        super().build(command)
        hub = self.run.get("hub")
        if hub:
            self.servers = notify_wrappers.Servers({"hub": ["hub"] * 40 if hub is True else [] if hub == "closed" else hub})
            if hub != "closed":
                self.servers.__enter__()
            else:
                self.servers.sockets["hub"].close()
            url = f"http://127.0.0.1:{self.servers.ports['hub']}\n"
            shared.act(self.root, {"write": "home/.config/signalhub/url", "text": url})
            shared.act(self.root, {"write": "home/.config/signalhub/api-key", "text": KEY + "\n", "mode": "600"})
        shared.act(self.root, {"write": "lost.py", "text": LOST})
        run = self.root / "work/run"
        if run.exists():
            os.mkfifo(self.root / "work/go")
            up = float(Path("/proc/uptime").read_text("ascii").split()[0])
            run.write_text(HELD.replace("@BOOT@", str(round((time.time() - up) * 1000))) + run.read_text("utf-8"), "utf-8")

    def number(self):
        super().number()
        for name, shown in self.ids.items():
            self.names[f"$id{shown[4:-1]}"] = name

    def begun(self, side):
        super().begun(side)
        self.sides = [*getattr(self, "sides", []), side.pid]

    def command(self, program, pythonpath, call):
        self.meanwhile, self.said = [(program, pythonpath, inner) for inner in call.get("during", [])], []
        status, answer, errors = super().command(program, pythonpath, call)
        if "after" in call:
            views.external.shell(self.root, self.fill(call["after"]))
        return status, answer + "".join(self.said + self.requests()).encode("utf-8"), errors

    def requests(self):
        """What the hub was sent since the last time."""
        if self.servers is None or self.run["hub"] == "closed":
            return []
        entries = [entry for entry in self.servers.log["hub"] if isinstance(entry, list)]
        fresh, self.told = entries[self.told:], len(entries)
        out = []
        for first, headers, body in fresh:
            known = "with the key" if headers.get("authorization") == f"Bearer {KEY}" else "WITHOUT THE KEY"
            try:
                body = json.loads(body)
                kind = (body.get("metadata") or {}).get("event_type")
                told = f"{kind} {body.get('severity')} in {body.get('context')}: {json.dumps(body, sort_keys=True)}"
            except (ValueError, AttributeError):
                told = repr(body)
            key = headers.get("idempotency-key", "")
            number = self.notices.setdefault(key, len(self.notices) + 1)
            out.append(f"\nhub {first} {known} {key} (notice {number})\nhub {told}\n")
        return out

    def end(self):
        if self.servers is not None and self.run["hub"] != "closed":
            self.servers.__exit__()
        super().end()

    def wait_for(self, script, side):
        super().wait_for(script, side)
        for program, pythonpath, inner in self.meanwhile:
            if "sh" in inner:
                told = views.external.shell(self.root, self.fill(inner["sh"]))
                self.said.append(f"\n[meanwhile] $ {inner['sh']}\n" + "".join(f"[meanwhile] {line}\n" for line in told.splitlines()))
                continue
            status, answer, errors = views.Scene.command(self, program, pythonpath, {"args": inner})
            told = views.RUNTIME.sub('"controller": "<RUNTIME>"', views.resumed_text(answer))
            told = re.sub(r'(?m)^controller: .*$|(?<="controller": ")workflow-controller [^"]*', "<RUNTIME>", told)
            told = re.sub(r"(?m)^pinned identity: .*$", "pinned identity: <RUNTIME>", told)
            lines = [f"$ {' '.join(inner)}", *told.splitlines(),
                     *(f"stderr {line}" for line in views.resumed_text(errors).splitlines()), f"exit {status}"]
            self.said.append("".join(f"\n[meanwhile] {line}" for line in lines) + "\n")
        self.meanwhile = []

    def shown(self, lines):
        # Two writes of one second leave the time of the record as it was: whether a command shows it depends on its speed.
        return [line for line in super().shown(lines) if not re.fullmatch(r' +updated_at: "[^"]*"', line)]

    def masked(self, text):
        for pid in getattr(self, "sides", []):
            text = re.sub(rf"\bpid {pid}\b", "pid <COMMAND>", text)
        if getattr(self, "servers", None) is not None:
            text = self.servers.blanked(text)
        text = re.sub(r'("scheduledFor":|"scheduled_for": )[1-9]\d*', r"\1<N>", super().masked(text))
        if text.startswith("flow ") and '"asked": "describe"' in text:
            # The anchor of a lost Controller takes the lock of the supervisor for a moment, whenever it looks for one.
            text = re.sub(r', "rt/jobs/[^"]*/supervisor\.lock"', "", text)
        return re.sub(r'("(?:stalled_seconds|settle_seconds_left)": )[\d.]+', r"\1<AGE>", text)


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(views.main, sys.argv[1:], Scene)
