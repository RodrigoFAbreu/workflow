#!/usr/bin/env python3
r"""The cases of `resume` and `resume --abandon` (`c21l-*`).

1. `run(GIVEN)` is the Python side of the Rust op `jobresume.run`. GIVEN has "root", "runtime_root" and "generation", and
    calls               what is called in this process, one after the other: ["resume"], ["abandon", JOB_ID] with `true` for
                        --acknowledge-unverifiable-worker, or ["sh", SCRIPT], whose output is the answer
    drift               the message of the drift of the target's installation
    drain_detach_seconds
    notifier            a notifier with a server that answers 200; an answer then has the notices too
    stop_at             the reading of the clock at which the Controller is lost: the side exits with STOPPED
   A path and a JOB_ID may be {"text": TEXT, "hex": HEX}, with bytes after the text. The clock starts at the same second in
   every side and goes on by one second per reading; the time of the budget stands still at that second.

2. `job_resume_wrappers.py SCENE -- COMMAND [ARG ...]` makes an empty scene for each run, runs COMMAND (one side) in it, and
   prints what it answered and what it left behind.

SCENE is {"common": RUN, "runs": [RUN, ...]}. A run is put over the common one, by keys:
    note       what the run shows
    given      fields of GIVEN; "calls" is [["resume"]] when it is not stated
    records    by the name of the file, without `.json`: {"base": NAME, "set": {PATH: VALUE}}, a record of `BASES` with
               changes. PATH has dots; a value {"process": NAME} is the identity of that process, and {"process": NAME,
               "with": FIELDS} has other values for FIELDS; {"file": PATH} is the text of a path below the scene,
               {"absent": true} takes the field away, {"json": VALUE} is VALUE itself
    files      more files, by path below the scene: a text, {"hex": HEX}, or anything else as JSON; null removes one
    processes  by name, in this order: {"sh": SCRIPT, "tag": TEXT}, a process in a session of its own that nobody waits for.
               It runs `sleep` when no script is stated; TEXT is the ownership tag in its environment. `$tag` is a tag of
               the scene alone, so that no process of another case belongs to its jobs. A script says with
               `echo ready` that it is at work, and with `echo ready $!` also which process it left. "ends" (true) says that
               it ends by itself, or by what the case does: the report then waits for its end. All are ended at the end
    carry      {"kind", "role", "record", "worked"}: the job `job1` of a carry, which `job_carry_wrappers.py` starts in the
               place `s`; its managed repository and its runtime root are then those of the call
    sh         a script that then runs in the scene
    flow       what the Workflow answers, by operation: {"result": {...}} over the default one, {"error": {...}}, or {"raw":
               TEXT, "exit": N}, with "sh", a script that runs before it and has the side's process id as `$1`
    look       a script whose output is shown at the end
    stops      true: the side is lost at each reading of the clock. For each different state that this leaves, a second side
               makes the same calls, and what is then on disk is shown
    lost       N: before the calls, a side that only resumes is lost at reading N of its clock
A text can hold `$root`, the scene's directory. The Workflow is a script in `repo`. Its log also says which locks of the
Controller were held when it was asked.
"""
import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import time
import types
from pathlib import Path

import contract_wrappers as base
import functional_run_wrappers as scenes
import functional_wrappers as shared
import job_carry_wrappers as carries
import job_external_wrappers as external
import job_record_wrappers as records
import py_call

NOW = 1767323045.0
STOPPED = 97
#: For how many seconds the report waits for a process that ends.
ENDS_WITHIN = 30
TAG = "WORKFLOW_CONTROLLER_OWNERSHIP"
SCRIPT = "scripts/workflow_protocol.py"


# ------------------------------------------------------------------ the wrapper

def _os_text(value):
    return value if isinstance(value, str) else value["text"] + os.fsdecode(bytes.fromhex(value["hex"]))


def _stopping(job, stop_at):
    now, readings = job._now, iter(range(1, 10 ** 6))

    def clock():
        if next(readings) == stop_at:
            os._exit(STOPPED)
        return now()
    job._now = clock


def run(given):
    import job_carry_wrappers

    if isinstance(given, list):
        return job_carry_wrappers.run(given)
    import datetime
    import secrets

    from controller import errors, job, notify


    records._patched([])
    secrets.token_hex = lambda size: "ab" * size
    # The Rust side makes an id from the clock, which goes on by a second then.
    job._new_job_id = lambda: f"{re.sub('[-:]', '', job._now())}-{os.urandom(4).hex()}"
    _stopping(job, given.get("stop_at"))
    job.usage_now = lambda: NOW
    clock = types.SimpleNamespace(**{name: getattr(job.time, name) for name in dir(job.time) if name[0] != "_"})
    clock.time = lambda: NOW
    job.time = clock

    class Fixed(datetime.datetime):
        @classmethod
        def now(cls, tz=None):
            return datetime.datetime.fromtimestamp(NOW, tz)

    job.datetime = types.SimpleNamespace(datetime=Fixed, timezone=datetime.timezone, timedelta=datetime.timedelta)
    server = None
    root, runtime = Path(_os_text(given["root"])), Path(_os_text(given["runtime_root"]))
    if given.get("notifier"):
        import job_notify_wrappers

        server = job_notify_wrappers._Scene({**given, "root": "", "runtime_root": str(runtime), "steps": []})
        server.run()
    drift = given.get("drift")
    repo = types.SimpleNamespace(root=root, drift=None if drift is None else errors.DriftedInstallationError(drift))
    options = {"identity": types.SimpleNamespace(generation=given.get("generation")), "runtime": runtime}

    def call(name, *args):
        if name == "resume":
            return {"ok": job.resume(repo, drain_detach_seconds=given.get("drain_detach_seconds"), **options)}
        if name == "abandon":
            job_id, acknowledge = _os_text(args[0]), args[1:] == (True,)
            return {"ok": job.abandon(repo, job_id=job_id, acknowledge_unverifiable_worker=acknowledge, **options)}
        return scenes.shell(*args)

    out = []
    for stated in given["calls"]:
        try:
            answer = call(*stated)
        except (Exception, KeyboardInterrupt) as exc:  # noqa: BLE001 -- the exception is the result
            answer = external._raised(exc)
        shown = {"answer": records._told(answer)}
        if server is not None:
            server.open.set()
            notify.flush()
            server.open.clear()
            shown["notified"], server.requests = server.requests, []
        out.append(shown)
    return out


# -------------------------------------------------------------------- the scene

IDENTITY = "sha256:aa"
ITEM = {"work_item_id": "wi-1", "phase": "PLANNING", "governing_workflow_version": "2.2",
        "checkpoints": {"CP1": {"status": "PENDING"}}}
STATE = {"schema_version": 1, "active_work_item_id": None, "work_items": {"wi-1": ITEM}}
BASIS = {"work_item_id": "wi-1", "state_revision": 4, "state_identity": IDENTITY, "phase": "PLANNING", "head": None,
         "checkpoints": {"CP1": "PENDING"}}
FLOW = {
    "describe": {
        "workflow_release": "2.12.0", "protocol_version": "1.0", "supported_protocol_majors": [1],
        "supported_governing_versions": ["2.1", "2.2"],
        "capabilities": {name: [name] for name in (
            "operations", "dispositions", "action_ids", "artifact_kinds", "external_result_kinds",
            "reserved_result_kinds", "error_codes")}},
    "reconcile": {
        "class": "progress", "from": {"phase": "PLANNING", "state_identity": IDENTITY},
        "to": {"phase": "AWAITING_LOCAL_PLAN_REVIEW", "state_identity": "sha256:bb"},
        "evidence": {"completed_checkpoints": [], "started_checkpoints": [], "recorded_stage": None},
        "invalid_reasons": [], "basis": BASIS, "next": {"open": 1}}}

PLANNED = {
    "schema_version": 1, "controller_generation": 5, "controller_runtime": {"kind": "release", "version": "1.35.1"},
    "target_repo": "$root/repo", "target_workflow_version": "2.12.0", "work_item_id": "wi-1", "status": "PLANNED",
    "observed_phase_before": "PLANNING", "human_gate_pending": None, "handoff_pending": False,
    "selected_action": {"command": "/milestone-plan wi-1", "declined": False, "routing_role": "planner"},
    "pre_state": {"phase": "PLANNING", "governing_workflow_version": "2.2", "target_head": "$head",
                  "pre_work_item_keys": ["wi-1"], "tracked_changes": {}},
    "protocol": {
        "decision": {"basis": BASIS}, "action_id": "plan.create", "state_identity": IDENTITY,
        "workflow_release": "2.12.0", "protocol_version": "1.0", "decided_ns": 1, "reconcile": None,
        "script_sha256": {SCRIPT: "$digest"}},
    "created_at": "2026-01-02T03:00:00Z", "updated_at": "2026-01-02T03:00:00Z", "event_seq": 1}
LAUNCHED = {
    **PLANNED, "status": "LAUNCHED", "expected_transition": {"from": "PLANNING", "to_any_of": []}, "event_seq": 3, "ownership_tag": "$tag",
    "worker_route": {"role": "planner", "model": "m", "effort": "high", "harness": "claude"}}
COMPLETED = {**LAUNCHED, "status": "COMPLETED", "worker_outcome": "SUCCESS", "event_seq": 5}
OUTSIDE = {**{key: value for key, value in LAUNCHED.items() if key not in ("protocol", "expected_transition")},
           "schema_version": 2}
CODEX = {"operator_home": "$root/operator", "captured_digest": "$auth", "implementer": True}
LIMIT = {"resets_at": 1767330000, "rate_limit_type": "five_hour", "window": "5h"}


def _old(record):
    """The record of a release without the orchestration protocol."""
    record = {key: value for key, value in record.items() if key not in ("protocol", "ownership_tag")}
    return {**record, "target_workflow_version": "2.6.0", "expected_transition": {
        "from": "PLANNING", "to_any_of": ["AWAITING_LOCAL_PLAN_REVIEW"]}}


BASES = {
    "planned": PLANNED, "launched": LAUNCHED, "completed": COMPLETED,
    "finished": {**COMPLETED, "status": "FINISHED", "transition_verified": True},
    "old_planned": {**_old(PLANNED), "expected_transition": None}, "old_launched": _old(LAUNCHED),
    "old_completed": _old(COMPLETED),
    "review": {**OUTSIDE, "kind": "review", "worker_route": {"role": "external-review", "harness": "codex"}, "review": {
        "stage": "plan", "harness": "codex", "launched": True, "launched_at": "2026-01-02T03:03:05Z",
        "timeout_seconds": 1800, "operator_home": "$root/operator", "captured_digest": "$auth", "verdicts": []}},
    "functional": {
        **OUTSIDE, "kind": "functional_test", "worker_route": {"role": "functional-tester", "harness": "claude"},
        "functional": {"harness": "claude", "launched": True, "launched_at": "2026-01-02T03:03:05Z",
                       "timeout_seconds": 1800, "operator_home": "$root/operator", "captured_digest": "$auth"}},
    "worker": {**LAUNCHED, "codex_worker": CODEX},
    "worker_done": {**COMPLETED, "codex_worker": CODEX},
    "carry": {**LAUNCHED, "codex_worker": CODEX, "codex_carry": {"stage": "prepared"}},
    "codex_review": {**LAUNCHED, "codex_worker": CODEX, "codex_review": {"stage": "preparing", "read_only": True}},
}


def _set(record, place, value):
    *parents, last = place.split(".")
    for key in parents:
        record = record.setdefault(key, {})
    if isinstance(value, dict) and value.keys() == {"absent"}:
        record.pop(last, None)
    else:
        record[last] = value["json"] if isinstance(value, dict) and value.keys() == {"json"} else value


#: The Workflow of the scene, which also tells which of the Controller's locks are held.
WORKFLOW = external.WORKFLOW.replace('entry = {"asked"', '''import fcntl, glob
held = []
for path in ["repo/.git", *sorted(glob.glob(os.path.join(top, "rt/jobs/*/supervisor.lock")))]:
    lock = os.open(os.path.join(top, path), os.O_RDONLY)
    try: fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError: held.append(os.path.relpath(os.path.join(top, path), top))
    os.close(lock)
entry = {"held": held, "asked"''')


class Scene:
    def __init__(self, root, common, stated, command):
        self.root, self.processes, self.names = root, {}, {"$tag": f"tag-{os.urandom(8).hex()}"}
        self.run = {key: _over(common.get(key), stated.get(key)) for key in common.keys() | stated.keys()}
        carried = "carry" in self.run
        self.repo, self.runtime = (root / "s/m", root / "s/rt") if carried else (root / "repo", root / "rt")
        root.mkdir()
        try:
            self.build(command)
        except BaseException:
            self.end()
            raise

    def carry(self, command):
        stated, root = self.run["carry"], self.root
        for action in carries.scene_files():
            shared.act(root, action)
        role = stated["role"]
        record = carries.record(role, {
            "controller_generation": 5, "target_repo": str(self.repo), "ownership_tag": self.names["$tag"],
            **self.fill(stated.get("record", {}))})
        external.shell(root, f". ./lib.sh; place s {stated['kind']}")
        request = {"op": "jobcarry.run", "args": [[["start", str(root / "s"), role, record]]], "kwargs": {}}
        done = subprocess.run(command, cwd=root, input=json.dumps(request).encode("utf-8"), capture_output=True,
                              timeout=100)
        if done.returncode or json.loads(done.stdout.partition(b"\n")[2]) != [{"ok": None}]:
            raise SystemExit(f"{self.run.get('note')}: the carry did not start: {done.stdout!r} {done.stderr!r}")
        if stated.get("worked", True):
            external.shell(root, f". ./lib.sh; worked s {stated['kind']}")

    def build(self, command):
        root = self.root
        shared.act(root, {"write": f"repo/{SCRIPT}", "text": WORKFLOW})
        self.names["$digest"] = _sha256((root / "repo" / SCRIPT).read_bytes())
        files = {
            "repo/.gitignore": ".workflow-manager/\n.ai-review/\n", "repo/src.txt": "one\n",
            "repo/docs/ai-workflow/WORKFLOW_STATE.json": STATE,
            "repo/.workflow-manager/installation.json": {
                "schema_version": 1, "workflow_version": "2.12.0", "profile": "runtime",
                "managed": {SCRIPT: {"sha256": "$digest"}}},
            "operator/auth.json": '{"tokens": "old"}\n', "operator/.credentials.json": '{"tokens": "old"}\n'}
        self.names["$auth"] = _sha256(files["operator/auth.json"].encode("utf-8"))
        self.write({key: value for key, value in files.items()})
        external.shell(root, "git init -q -b main repo && cd repo && git config maintenance.auto false && git config gc.auto 0"
                             " && git add -A && git commit -q -m init && mkdir -p ../rt/jobs ../tmp")
        if "carry" in self.run:
            self.carry(command)
        self.names["$head"] = external.shell(root, f"git -C {self.repo} rev-parse HEAD").strip()
        for name, stated in (self.run.get("processes") or {}).items():
            self.processes[name] = self.start(stated)
        flow = {name: [{"result": result}] for name, result in FLOW.items()}
        for name, answers in (self.run.get("flow") or {}).items():
            flow[name] = [answer if answer.keys() & {"error", "raw"} else
                          {**answer, "result": external.over(FLOW[name], answer.get("result", {}))} for answer in answers]
        (root / "flow.json").write_text(json.dumps(self.fill(flow)), "utf-8")
        for name, stated in (self.run.get("records") or {}).items():
            record = json.loads(json.dumps({**BASES[stated["base"]], "job_id": name}))
            for place, value in stated.get("set", {}).items():
                _set(record, place, value)
            text = json.dumps(self.fill(record), indent=2, sort_keys=True) + "\n"
            shared.act(root, {"write": f"rt/jobs/{name}.json", "text": text})
        self.write(self.run.get("files") or {})
        if self.run.get("sh"):
            external.shell(root, self.fill(self.run["sh"]))

    def write(self, files):
        for path, value in self.fill(files).items():
            if value is None:
                (self.root / path).unlink()
            elif isinstance(value, dict) and value.keys() == {"hex"}:
                shared.act(self.root, {"write": path, **value})
            else:
                shared.act(self.root, {"write": path, **({"text": value} if isinstance(value, str) else {"json": value})})

    def fill(self, value):
        if isinstance(value, list):
            return [self.fill(item) for item in value]
        if isinstance(value, dict):
            if value.keys() in ({"process"}, {"process", "with"}):
                return {**_identity(self.processes[value["process"]].pid), **value.get("with", {})}
            if value.keys() == {"file"}:
                return str(self.root / value["file"])
            if value.keys() in ({"repeat", "times"}, {"join"}):
                return shared.made(value)
            return {self.fill(key): self.fill(item) for key, item in value.items()}
        if isinstance(value, str):
            for name, text in {"$root": str(self.root), **self.names}.items():
                value = value.replace(name, text)
            for name, process in self.processes.items():
                value = value.replace(f"$pid:{name}", str(process.pid))
        return value

    def start(self, stated):
        env = {"PATH": os.environ["PATH"], "HOME": str(self.root)}
        if "tag" in stated:
            env[TAG] = self.fill(stated["tag"])
        known = json.dumps(self.run) + "2025 2026 1800"
        for _ in range(9):
            process = subprocess.Popen(["/bin/sh", "-c", stated.get("sh", "echo ready; exec sleep 300")], cwd=self.root,
                                       env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                       stderr=subprocess.DEVNULL, start_new_session=True)
            process.child = (process.stdout.readline().split()[1:] or [b"none"])[0].decode("ascii")
            if not re.search(rf"\b({process.pid}|{process.child})\b", known):
                process.ends = stated.get("ends", False)
                return process
            _end(process)
        raise SystemExit("no process id that is not in the case")

    def end(self):
        for process in self.processes.values():
            _end(process)
        subprocess.run(["/bin/chmod", "-R", "u+rwX", str(self.root)], check=True)
        shutil.rmtree(self.root)

    def call(self, command, stop_at=None, stated=None):
        given = {"root": str(self.repo), "runtime_root": str(self.runtime), "generation": 5, "calls": [["resume"]],
                 **((self.run.get("given") or {}) if stated is None else stated)}
        request = {"op": "jobresume.run", "args": [{**self.fill(given), "stop_at": stop_at}], "kwargs": {}}
        env = {**os.environ, "TMPDIR": str(self.root / "tmp")}
        # The modules of the Controller are compiled once in a case, not once in a run.
        env.pop("PYTHONDONTWRITEBYTECODE", None)
        env["PYTHONPYCACHEPREFIX"] = str(self.root.parent / "compiled")
        side = subprocess.Popen(command, cwd=self.root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE)
        try:
            answer, errors = side.communicate(json.dumps(py_call.encode(request)).encode("utf-8"), timeout=100)
        except subprocess.TimeoutExpired:
            side.kill()
            raise SystemExit(f"{self.run.get('note')}: the side did not end") from None
        if side.returncode == STOPPED and stop_at is not None:
            return None
        errors = errors.decode("utf-8", "replace")
        tag, _, payload = answer.partition(b"\n")
        if side.returncode or tag != b"#json":
            raise SystemExit(f"{self.run.get('note')}: the side exited {side.returncode}: {answer!r} {errors}")
        return py_call.decode(json.loads(payload)), errors.splitlines()

    def masked(self, text):
        for key, value in _identity(os.getpid()).items():
            if isinstance(value, str):
                text = text.replace(value, f"<{key}>")
        for name, process in self.processes.items():
            text = re.sub(rf"(?<!\d[-:.])\b({'|'.join(process.ticks)})\b(?![-:.]\d)", f"<start_ticks of {name}>", text)
            text = without_id(text, [str(process.pid)], f"<{name}>")
            text = without_id(text, [process.child], f"<child of {name}>") if process.child != "none" else text
        given = self.run.get("given") or {}
        if any(isinstance(given.get(name), dict) and "hex" in given[name] for name in ("root", "runtime_root")):
            # A byte in the name of a folder: where it is in the path depends on where the scene is.
            length = len(os.fsencode(str(self.root)))
            text = re.sub(r"(?<= in position )\d+", lambda found: f"<ROOT> + {int(found[0]) - length}", text)
        return text.replace(str(self.root), "<ROOT>").replace(self.names["$head"], "<HEAD>").replace(self.names["$tag"], "<TAG>")

    def left(self, before, answers=()):
        """What changed on disk."""
        out, after = [], files_of(self.runtime)
        out += [f"gone {path}" for path in sorted(before.keys() - after.keys())]
        given = {record.get("job_id"): record for answer in answers for record in answer if isinstance(record, dict)}
        for path in sorted(after):
            if before.get(path) == after[path]:
                continue
            mode, data, place = after[path]
            out.append(f"file {mode} {path}")
            if data is None:
                continue
            text = data.decode("utf-8", "backslashreplace")
            record = _json(text) if re.fullmatch(r"jobs/[^/]*\.json", path) else None
            if not isinstance(record, dict):
                lines = external.shown_file(place, path, 0, None)
                out += [f"   {line}" for line in lines]
                continue
            if text != json.dumps(record, indent=2, sort_keys=True) + "\n":
                out.append("   NOT CANONICAL")
            old = _json((before.get(path) or (None, b""))[1].decode("utf-8", "backslashreplace"))
            out += changes(old if isinstance(old, dict) else {}, record, "   ")
            marks = given.pop(record.get("job_id"), None)
            # An answer shows half a surrogate pair as an escape.
            if marks is not None and shown_marks(marks) != shown_marks(record).replace("\\ud", "\\\\ud"):
                out.append(f"   NOT AS ANSWERED {json.dumps(marks)}")
        return out

    def alive(self):
        # A lock is free some milliseconds before the process that held it has ended. It is only looked at and not
        # collected: `_end` still needs its number.
        until = time.monotonic() + ENDS_WITHIN
        while any(process.ends and _runs(process) for process in self.processes.values()) and time.monotonic() < until:
            time.sleep(0.01)
        return [f"process {name} {'runs' if _runs(process) else 'has ended'}" for name, process in self.processes.items()]


#: Where a text names processes by their ids. In a list the name of one process can already stand beside the id of the next.
NAMED = re.compile(r'"(?:[a-z_]*pid|pgid)": \d+|(?:\b[a-z_]*pids|members)"?: \[[^]["{}]*\]|-- -?\d+|-g \d+|'
                   r'(?:\bpids?|\bprocess group:?|\bprocess\(es\)|\bkill) (?:-?\d+|<[^<>]*>)(?:,? (?:\d+|<[^<>]*>))*')


def without_id(text, ids, name):
    """The text with `name` for each of these ids of processes. A small one, which a new PID namespace gives, can also be an
    exit code, a day or an hour, so it is replaced only where the text names processes."""
    ids = sorted(ids)
    small = [one for one in ids if len(one) < 5]
    large = [one for one in ids if len(one) >= 5]
    if large:
        # Not in a time or a fraction.
        text = re.sub(rf"(?<!\d[-:.])\b(?:{'|'.join(large)})\b(?![-:.]\d)", lambda _: name, text)
    if small:
        one = rf"(?:{'|'.join(small)})\b"
        text = NAMED.sub(lambda found: re.sub(rf"\b{one}", lambda _: name, found[0]), text)
        # `: 12 (sleep 300)`, a process with its command line.
        text = re.sub(rf"(?<=[:,] ){one}(?= \()", lambda _: name, text)
    return text


MARKS = ("reconciled_this_call", "resume_marked")


def shown_marks(record):
    """The record without what only an answer has."""
    return json.dumps({key: value for key, value in record.items() if key not in MARKS}, sort_keys=True)


def _over(common, stated):
    return external.over(common, stated) if stated is not None else common


def _sha256(data):
    import hashlib

    return hashlib.sha256(data).hexdigest()


def _json(text):
    try:
        return json.loads(text)
    except (ValueError, RecursionError):
        return None


def _read(path):
    try:
        return Path(path).read_text("utf-8").strip() or None
    except OSError:
        return None


def _ticks(process):
    """When the process and the one it left started: the second may start a tick later."""
    pids = [process.pid] + ([process.child] if Path(f"/proc/{process.child}").exists() else [])
    return sorted({str(_identity(pid)["start_ticks"]) for pid in pids})


def _identity(pid):
    """What a record has of a process: `WorkerProcess.to_dict()`."""
    fields = Path(f"/proc/{pid}/stat").read_text("utf-8").rpartition(")")[2].split()
    machine = _read("/etc/machine-id")
    return {"pid": pid, "pgid": int(fields[2]), "start_ticks": int(fields[19]),
            "boot_id": _read("/proc/sys/kernel/random/boot_id"), "pid_namespace": os.readlink("/proc/self/ns/pid"),
            "hostname": os.uname().nodename or None, "machine_id": None if machine == "uninitialized" else machine}


def _runs(process):
    fields = _read(f"/proc/{process.pid}/stat")
    return fields is not None and fields.rpartition(")")[2].split()[0] not in "ZX"


def _end(process):
    """The process is this script's own child and nobody has waited for it, so its id is still its own."""
    os.killpg(process.pid, signal.SIGKILL)
    process.stdout.close()
    process.wait()


def without_random(text):
    text = re.sub(r"\.[0-9a-f]{16}\.tmp\b", ".<RANDOM>.tmp", text)
    text = re.sub(r"\b(\d{8}T\d{6}Z)-[0-9a-f]{8}\b", r"\1-<RANDOM>", text)
    return re.sub(r"-regeneration-[0-9a-f]{16}\b", "-regeneration-<RANDOM>", text)


def changes(old, new, lead):
    """The fields that are not the same, one or two levels deep."""
    out = []

    def known(value):
        return without_random(json.dumps(value, sort_keys=True))
    for key in sorted({*old, *new}):
        if key not in new:
            out.append(f"{lead}without {key}")
        elif key not in old or known(old[key]) != known(new[key]):
            if isinstance(old.get(key), dict) and isinstance(new[key], dict):
                out += changes(old[key], new[key], f"{lead}{key}.") if lead.count(".") < 1 else [
                    f"{lead}{key}: {json.dumps(new[key])}"]
            else:
                out.append(f"{lead}{key}: {json.dumps(new[key])}")
    return out


def files_of(top):
    found = {}
    for path in sorted(top.rglob("*")) if top.is_dir() else []:
        mode, name = path.lstat().st_mode, os.fsencode(path.relative_to(top)).decode("utf-8", "backslashreplace")
        if name.endswith((".lock", "/decision.json")) or re.search(r"/tree/|/\.git/", name):
            continue
        if stat.S_ISREG(mode):
            found[name] = (f"{stat.S_IMODE(mode):o}", path.read_bytes() if mode & 0o400 else None, path)
        elif not stat.S_ISDIR(mode):
            found[name] = (f"{stat.S_IFMT(mode):o}", None, path)
        elif not any(path.iterdir()) or path.name == "tree":
            found[name] = ("folder", None, path)
    return found


def shown_answer(answer):
    if not isinstance(answer, dict) or "ok" not in answer:
        if isinstance(answer, dict) and "refused" in answer:
            refused = answer["refused"]
            return [f"refused {refused['class']}: {refused['message']}",
                    *(f"   {key}: {json.dumps(value)}" for key, value in refused["evidence"].items())]
        return [json.dumps(answer)]
    items = answer["ok"] if isinstance(answer["ok"], list) else [answer["ok"]]
    out = [f"{len(items)} records" if isinstance(answer["ok"], list) else "the record"]
    for record in items:
        marks = {key: record[key] for key in MARKS if key in record}
        code = (record.get("reconciliation_evidence") or {}).get("code") if isinstance(
            record.get("reconciliation_evidence"), dict) else None
        out.append(f"   {record.get('job_id')!r} {record.get('status')!r} {code} {json.dumps(marks)}")
    return out


def perform(root, common, stated, command):
    out = [f"== {stated['note']}"]
    if stated.get("stops", common.get("stops")):
        return out + stops(root, common, stated, command)
    scene = Scene(root, common, stated, command)
    try:
        for process in scene.processes.values():
            process.ticks = _ticks(process)
        before = files_of(scene.runtime)
        if "lost" in scene.run:
            if scene.call(command, scene.run["lost"], {}) is not None:
                raise SystemExit(f"{stated['note']}: the first side was not lost")
            out += [f"-- lost at reading {scene.run['lost']}", *scene.left(before), "-- then"]
            before = files_of(scene.runtime)
        answers, errors = scene.call(command)
        for call in answers:
            out += shown_answer(call["answer"])
            out += [f"notified {json.dumps(item)}" for item in call.get("notified", [])]
        out += [f"stderr {line}" for line in errors]
        records_ = [call["answer"]["ok"] if isinstance(call["answer"]["ok"], list) else [call["answer"]["ok"]]
                    for call in answers[-1:] if isinstance(call["answer"], dict) and "ok" in call["answer"]]
        out += ended(scene, before, records_)
        out += [f"left in the temporary folder: {path}" for path in sorted(os.listdir(root / "tmp"))]
        return [scene.masked(line) for line in out]
    finally:
        scene.end()


def ended(scene, before, answers):
    out = scene.left(before, answers) + scene.alive()
    log = scene.root / "flow.log"
    out += [f"workflow {line}" for line in log.read_text("utf-8").splitlines()] if log.exists() else []
    look = scene.run.get("look")
    return out + (external.shell(scene.root, scene.fill(look)).splitlines() if look else [])


def stops(root, common, stated, command):
    out, last = [], None
    for number in range(1, 200):
        scene = Scene(root, common, stated, command)
        try:
            for process in scene.processes.values():
                process.ticks = _ticks(process)
            before = files_of(scene.runtime)
            is_lost = scene.call(command, stop_at=number) is None
            state = [scene.masked(line) for line in scene.left(before) + scene.alive()]
            if not is_lost:
                out += [f"-- {number - 1} readings, then the end", *(state if state != last else ["as before"])]
                return out
            if state == last:
                out.append(f"-- lost at reading {number}: as before")
                continue
            last, middle = state, files_of(scene.runtime)
            out += [f"-- lost at reading {number}", *state]
            answers, _ = scene.call(command)
            for call in answers:
                out += [scene.masked(f"then {line}") for line in shown_answer(call["answer"])]
            out += [scene.masked(f"then {line}") for line in ended(scene, middle, [])]
        finally:
            scene.end()
    raise SystemExit("the side reads the clock without end")


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    os.umask(0o022)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    lines = []
    for stated in spec["runs"]:
        lines += perform(root, spec.get("common", {}), stated, argv[2:])
    text = shared.shortened("\n".join(line.rstrip() for line in lines) + "\n")
    text = re.sub(r"workflow-controller-query-\w{8}", "<PRIVATE NAME>", text)
    text = re.sub(r"[\0-\x09\x0b-\x1f\x7f]", lambda found: f"\\x{ord(found[0]):02x}", text)
    # The time of a reading, which is not taken from the clock of the case.
    text = re.sub(r'(drain_detached_at"?: )"[^"]*"', r'\1"<TIME>"', text)
    text = re.sub(r'(observed_at": )1[78]\d{8}\.\d+', r"\1<TIME>", text)
    text = re.sub(r"\.[0-9a-f]{16}\.tmp\b", ".<RANDOM>.tmp", text)
    text = re.sub(r"\b(\d{8}T\d{6}Z)-[0-9a-f]{8}\b", r"\1-<RANDOM>", text)
    text = re.sub(r"-regeneration-[0-9a-f]{16}\b", "-regeneration-<RANDOM>", text)
    for name in base.interpreters():
        text = text.replace(name, "<PYTHON>")
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
