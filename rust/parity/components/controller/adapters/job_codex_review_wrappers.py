#!/usr/bin/env python3
r"""The cases of the job of a review by Codex in `job` (`c21i-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `jobcodexreview.run` does. An
   outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is
       "sh"         runs a script with /bin/sh in the scene; its output is the answer
       "admit"      RUNTIME, BINARY: puts the digest of the build into the record
       "routes"     [[ROLE, HARNESS], ...]: for each, whether it is a review by Codex and whether a step of the implementer
       "notifier"   {"runtime_root"}: installs a notifier with a server that answers 200. From here on an answer of
                    "run" and "reconcile" has the notices too
       "fields"     GIVEN with "ending", the code, cause and evidence of an ending
       "run"        GIVEN: the job from its `LAUNCHED` record to its end; the answer is the status
       "reconcile"  GIVEN: the end of a job whose Controller was lost
       "stops"      GIVEN with "look", a script: see 2.
   GIVEN has the "given" of the scene, "root", "runtime_root" and "operator", and
       "record"          in place of the record on disk
       "clock"           scripts, one for each reading of the clock, each run before it
       "launch"          what the worker does: a STEP of `codex_review_role_wrappers.py` with "message", its final message, and
                         "result"; "spawned": false starts no process, "stays" does not end it
       "real"            the arguments of a launch of `codex_worker_launch_wrappers.py` in place of "launch"
       "state_identity"  in place of that of the record
       "run"             the run that the job belongs to, with "identity"
       "usage_now"       the budget's time: the job has a reservation, which is renewed and accounted for
       "scan"            [ENTRIES, whether all could be judged] in place of a look at the processes
       "timeout", "brief", and "ctrl_c": true for a call that gets a SIGINT, for the Rust side
   The clock starts at a fixed time and is one second later at each reading.

2. "stops" runs the job and copies `target` and `rt` at each reading of the clock, so also between each record and its
   event, and around the worker. That is what a Controller leaves that is killed there. For each copy, it puts it back,
   reconciles a record that has not ended, and tells the point, the status and stage before, and what "look" prints then.

3. `job_codex_review_wrappers.py SCENE SCRIPTS -- COMMAND [ARG ...]` is `codex_review_role_wrappers.py` for these calls, with
   two more scripts in a scene with a "target". `launched.py [CHANGES]` writes the record of a job that is `LAUNCHED`; CHANGES
   has fields to set, by a path with dots; null removes one, "null" sets it to null. `launched.py again CHANGES` changes the
   record on disk. `show.py` prints the fields of the record that differ from
   that record, the events of the job and of the run and the usage account, `show.py brief` one line of facts. `asked` has
   a line for each time that the Workflow was asked to take a verdict.
"""
import copy
import hashlib
import json
import os
import signal
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import codex_review_role_wrappers as roles
import codex_tester_wrappers as tester
import functional_run_wrappers as scenes
import functional_wrappers as shared
import job_notify_wrappers as notices
import job_record_wrappers as records
import review_launch_wrappers as launches
from codex_sandbox_wrappers import path

OP = "jobcodexreview.run"
SPAWN = ("setsid sleep 300 > /dev/null 2>&1 < /dev/null & p=$!; n=0; "
         "while [ \"$(cat /proc/$p/comm)\" != sleep ] || [ \"$(cut -d' ' -f5 /proc/$p/stat)\" != $p ]; do "
         "n=$((n+1)); [ $n -lt 500 ] || exit 1; sleep 0.01; done; echo $p")


# ------------------------------------------------------------------ the wrapper

def route_of(job, given):
    return job.routing.ResolvedRoute(
        role=given["role"], model=given.get("model"), effort=given.get("effort"), single_agent=False,
        model_source="role_default", effort_source="role_default", harness=given["harness"], harness_source="explicit")


def on_disk(runtime):
    return json.loads((runtime / "jobs/job1.json").read_text("utf-8"))


def stand_in(given, at, *, runtime_root, job_id, on_spawn):
    from controller import codex_worker_sandbox as ws

    pid = None
    if given.get("spawned") is not False:
        pid = int(scenes.shell(SPAWN))
        on_spawn(pid, pid)
    at("the worker runs")
    if "message" in given:
        ws.WorkerLayout(runtime_root, job_id).last_message.write_bytes(shared.raw(given["message"]))
    try:
        roles.scripted(given)
    finally:
        if pid is not None and not given.get("stays"):
            scenes.shell(f"kill -9 -{pid}")
    at("the worker has ended")
    return roles.result_of(given.get("result") or {})


class Scene:
    def __init__(self, job):
        self.job, self.server = job, None

    def call(self, name, args):
        job = self.job
        if name == "sh":
            return scenes.shell(*args)
        if name == "admit":
            return tester.call(name, args, {})
        if name == "routes":
            return [[self.route_test(test, pair) for test in (job._is_codex_review_route, job._is_codex_implement_route)]
                    for pair in args[0]]
        given, = args
        if name == "notifier":
            self.server = notices._Scene({"root": "", "steps": [], **given})
            self.server.run()
            return None
        if name == "fields":
            ending = given["ending"]
            ending = job.codex_review_role.Ending(ending["code"], ending.get("cause"), None, ending.get("evidence") or {})
            return job._codex_review_fields(ending, given.get("record") or on_disk(path(given["runtime_root"])),
                                            managed_repo=SimpleNamespace(root=path(given["root"])),
                                            runtime_root=path(given["runtime_root"]))
        if name == "stops":
            return self.stops(given)
        answer = self.act(name, given, lambda label: None)
        return answer if self.server is None else {"answer": answer, "notified": self.notified()}

    def route_test(self, test, pair):
        try:
            return test(route_of(self.job, {"role": pair[0], "harness": pair[1]}))
        except self.job.ControllerError as exc:
            return type(exc).__name__

    def notified(self):
        from controller import notify

        self.server.open.set()
        notify.flush()
        self.server.open.clear()
        requests, self.server.requests = self.server.requests, []
        return requests

    def act(self, name, given, at):
        """Runs or reconciles the job whose record is on disk."""
        job, now, scripts = self.job, self.job._now, iter(given.get("clock") or [])
        root, runtime = SimpleNamespace(root=path(given["root"])), path(given["runtime_root"])
        record = given.get("record") or on_disk(runtime)

        def clock():
            at("clock")
            script = next(scripts, None)
            if script:
                scenes.shell(script)
            return now()

        looks = {"_now": clock,
                 "_unverifiable_guidance": lambda job_id, assessment, root: f"<GUIDANCE for {assessment.row}>"}
        if "scan" in given:
            looks["_scan_record_owned"] = lambda record: tuple(copy.deepcopy(given["scan"]))
        with mock.patch.multiple(job, **looks), \
                mock.patch.dict(job.codex_review_role.run_review.__kwdefaults__, clock=clock):
            if name == "run":
                return self.review(root, runtime, record, given, at)
            if name == "reconcile":
                return job._reconcile_codex_review(record, managed_repo=root, runtime_root=runtime)["status"]
        raise SystemExit(f"no call {name}")

    def review(self, root, runtime, record, given, at):
        job, run_id = self.job, None
        if given.get("run") is not None:
            run_id = given["run"]["run_id"]
            with mock.patch.object(job, "_new_job_id", lambda: run_id):
                job.open_run(runtime, command=given["run"]["command"], target_repo=given["root"],
                             max_steps=given["run"].get("max_steps"), ident=records._identity(given["identity"]))
            job._run_job_started(run_id, "job1")
        identity = given.get("state_identity", (record.get("protocol") or {}).get("state_identity"))
        usage_block, usage_end, ticker = record.get("usage"), {}, None
        if given.get("usage_now") is not None:
            job.usage_now = lambda: given["usage_now"]
            ticker = job._usage_ticker(runtime, usage_block["token"], job._usage_reservation_seconds(record))

        def launch(task, *, runtime_root, job_id, operator_home, cwd, timeout, model, effort, prompt, on_spawn):
            if given.get("real"):
                return roles.real(given["real"], task, runtime_root=runtime_root, job_id=job_id, operator_home=operator_home,
                                  cwd=cwd, timeout=timeout, model=model, effort=effort, prompt=prompt, on_spawn=on_spawn)
            return stand_in(given.get("launch") or {}, at, runtime_root=runtime_root, job_id=job_id, on_spawn=on_spawn)

        def account(record, **readings):
            left = iter(range(10 ** 6))
            job.usage_now = lambda: given["usage_now"] + next(left)
            return job._usage_account(runtime, record, **readings)

        try:
            with mock.patch.object(job, "CODEX_HOME_RESOLVER", lambda: path(given["operator"])), \
                    replaced_launch(launch):
                ended = job._run_codex_review(
                    root, runtime_root=runtime, run_id=run_id, job_id="job1", record=record,
                    decision=SimpleNamespace(protocol=SimpleNamespace(state_identity=identity)),
                    route=route_of(job, record["worker_route"]), timeout=given.get("timeout"),
                    pre_state=record["pre_state"], worker_streams=record["worker_streams"], usage_block=usage_block,
                    usage_end=usage_end, ticker=ticker, brief=given.get("brief"))
        except BaseException:
            # As `execute_step` does it.
            if ticker is not None:
                try:
                    account(on_disk(runtime))
                except Exception:
                    pass
            raise
        if ticker is not None:
            last = usage_end.get("last")
            ended = account(ended, end_readings=None if last is None else list(last.values()),
                            stream_start=usage_end.get("first"))
        return ended["status"]

    def stops(self, given):
        points, runtime = [], path(given["runtime_root"])

        def at(label):
            scenes.shell(f"mkdir -p copies/{len(points)} && cp -a target rt copies/{len(points)}")
            points.append(label)

        def failed(exc):
            [(_, value)] = launches.failure(exc).items()
            return value["class"] if isinstance(value, dict) else value

        try:
            self.act("run", given, at)
        except (Exception, KeyboardInterrupt) as exc:
            at(failed(exc))
        at("the end")
        lines = [scenes.shell(given["look"])]
        for number, label in enumerate(points):
            scenes.shell(f"rm -rf target rt && mv copies/{number}/* .")
            record = on_disk(runtime)
            line = f"{label} {json.dumps([record['status'], (record.get('codex_review') or {}).get('stage')])}"
            if record["status"] in ("LAUNCHED", "COMPLETED"):
                try:
                    self.act("reconcile", given, lambda label: None)
                except Exception as exc:
                    line += f" {failed(exc)}"
            lines.append(f"{line} -> {scenes.shell(given['look'])}")
        return "\n".join(lines)


def replaced_launch(launch):
    """`launch` in place of the start of Codex, which itself can start the "real" one."""
    from controller import codex_worker

    own = codex_worker.launch_codex_worker

    def once(task, **options):
        with mock.patch.object(codex_worker, "launch_codex_worker", own):
            return launch(task, **options)

    return mock.patch.object(codex_worker, "launch_codex_worker", once)


def run(requests):
    from controller import job

    records._patched([])
    scene, out = Scene(job), []
    for name, *args in requests:
        try:
            answer = {"ok": scene.call(name, args)}
        except (Exception, KeyboardInterrupt) as exc:
            answer = launches.failure(exc)
        out.append(scenes.clean(answer))
    return out


# -------------------------------------------------------------------- the scene

LAUNCHED = r'''
import hashlib, json, os, subprocess, sys
from pathlib import Path
here = Path(__file__).resolve().parent
target, runtime = here / "target", here / "rt"
# Of this scene alone: a Controller ends every process that has the tag of its job.
tag = "review-" + hashlib.sha256(str(here).encode()).hexdigest()[:16]
*again, changes = sys.argv[1:] or ["{}"]
def told(*argv): return subprocess.run(argv, cwd=target, check=True, capture_output=True, text=True).stdout
def launched():
    answer = json.loads(told("python3", "-B", "scripts/workflow_protocol.py", "next-action", "--work-item", "wi-1"))
    document = answer["result"]
    managed = json.loads((target / ".workflow-manager/installation.json").read_bytes())["managed"]
    scripts = [key for key in sorted(managed)
               if key == "scripts/workflow" or key.endswith(".py") and not key.endswith("_test.py")]
    phase = document["basis"]["phase"]
    role = "review-plan" if "PLAN" in phase else "review-implementation"
    logs = runtime / "jobs/job1"
    logs.mkdir(mode=0o700, parents=True, exist_ok=True)
    for name in ("stdout", "stderr"):
        os.close(os.open(logs / f"worker.{name}", os.O_CREAT | os.O_WRONLY, 0o600))
    return {
        "schema_version": 1, "job_id": "job1", "controller_runtime": {"kind": "installed", "version": "1.35.1"},
        "target_repo": str(target), "target_workflow_version": "2.29.22", "work_item_id": "wi-1",
        "observed_phase_before": phase,
        "pre_state": {"phase": phase, "target_head": told("git", "rev-parse", "HEAD").strip(), "tracked_changes": None},
        "status": "LAUNCHED", "human_gate_pending": None, "handoff_pending": False,
        "selected_action": {"command": document["action"]["invocation"]},
        "expected_transition": {"from": phase, "to_any_of": []},
        "worker_route": {"role": role, "model": "gpt-x", "effort": "high", "harness": "codex"},
        "created_at": "2026-01-02T03:00:00Z", "updated_at": "2026-01-02T03:00:00Z", "ownership_tag": tag,
        "worker_state": {"state": "starting", "since": "2026-01-02T03:00:00Z"},
        "worker_streams": {"stdout_path": str(logs / "worker.stdout"), "stderr_path": str(logs / "worker.stderr")},
        "protocol": {
            "decision": document, "action_id": document["action"]["id"],
            "state_identity": document["basis"]["state_identity"], "workflow_release": answer["workflow_release"],
            "protocol_version": answer["protocol"]["version"], "decided_ns": 1, "reconcile": None,
            "script_sha256": {key: hashlib.sha256((target / key).read_bytes()).hexdigest() for key in scripts}},
    }
record = json.loads((runtime / "jobs/job1.json").read_text()) if again else launched()
for place, value in json.loads(changes).items():
    *parents, last = place.split(".")
    at = record
    for key in parents: at = at.setdefault(key, {})
    if value is None: at.pop(last, None)
    else: at[last] = None if value == "null" else value
text = json.dumps(record, indent=2, sort_keys=True) + "\n"
for path in (here / "launched.json", runtime / "jobs/job1.json"):
    path.write_text(text)
    path.chmod(0o600)
(here / "asked").write_text("")
'''

SHOW = r'''
import json, sys
from pathlib import Path
here = Path(__file__).resolve().parent
runtime, target = here / "rt", here / "target"
def read(path): return json.loads(path.read_text()) if path.exists() else None
def lines(path): return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
def plain(value): return json.dumps(value, sort_keys=True)
record, first = read(runtime / "jobs/job1.json"), read(here / "launched.json")
events = lines(runtime / "jobs/job1/events.jsonl")
asked = len((here / "asked").read_text().splitlines())
(here / "asked").write_text("")
state = read(target / "docs/ai-workflow/WORKFLOW_STATE.json")["work_items"]["wi-1"]
worker = record.get("worker_process")
def lives(pid):
    try: return Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()[0] not in "ZX"
    except OSError: return False
if isinstance(worker, dict) and "start_ticks" in worker:
    spawned = [{"pid": event["pid"], "pgid": event["pgid"]} for event in events if event["event"] == "worker_spawned"]
    same = spawned[-1:] == [{"pid": worker["pid"], "pgid": worker["pgid"]}]
    record["worker_process"] = {"is_in_event": same, "has": sorted(worker), "lives": lives(worker["pid"])}
if sys.argv[1:] == ["brief"]:
    evidence = record.get("reconciliation_evidence") or {}
    counts = state["review_round_counts"]
    area = target / ".ai-review/wi-1/feedback"
    left = [name for name in ("tree", "codex-home/auth.json", "last-message.md") if (runtime / "worker/job1" / name).exists()]
    print(plain([record["status"], evidence.get("code"), evidence.get("cause"), evidence.get("reason"),
                 record.get("observed_phase_after"), [event["event"] for event in events][-1:]]),
          "asked", asked, "state", state["phase"], plain([counts["plan"]["local"], counts["implementation"]["local"]]),
          "feedback", area.exists() and any(area.iterdir()), "verdict", (runtime / "reviews/job1-verdict.md").exists(),
          "left", *left, end="")
    sys.exit()
for block, keys in (("worker", ["duration_ms"]), ("telemetry", ["job_seconds"]), ("usage_record", ["wall_ms"])):
    for key in keys:
        if isinstance(record.get(block), dict) and key in record[block]:
            value = record[block][key]
            record[block][key] = value if value in (1, 0.001) else f"<{type(value).__name__}>"
for key in sorted({*record, *first}):
    old, new = first.get(key), record.get(key)
    if old == new and (key in record) == (key in first): continue
    if key not in record: print("gone", key)
    elif isinstance(old, dict) and isinstance(new, dict):
        for name in sorted({*old, *new}):
            if name not in new: print("gone", key, name)
            elif old.get(name) != new[name] or name not in old: print("record", key, name, plain(new[name]))
    else: print("record", key, plain(new))
for event in events:
    if event["event"] == "worker_spawned": event.update(pid="<PID>", pgid="<PID>")
    print("event", plain(event))
for run in sorted((runtime / "runs").glob("*.json")):
    print("run", plain({key: value for key, value in read(run).items() if key in ("current_job_id", "job_ids", "state")}))
    for event in lines(run.with_suffix("") / "events.jsonl"): print("run event", plain(event))
usage = read(runtime / "usage.json")
for key in sorted(usage or {}): print("usage", key, plain(usage[key]))
for name in ("stdout", "stderr"):
    path = runtime / f"jobs/job1/worker.{name}"
    print(name, f"{path.stat().st_mode & 0o777:o}", plain(path.read_text()))
print("asked", asked, "state", state["phase"], plain(state.get("review_round_counts")))
'''

COUNT = b'''
import sys
if sys.argv[1:2] == ["record"] and Path("../asked").exists():
    with open("../asked", "a") as log: log.write("record\\n")
'''


def build_target(root, scripts, stage):
    with mock.patch.object(roles, "FAULT", COUNT + roles.FAULT):
        BUILD(root, scripts, stage)
    (root / "launched.py").write_text(LAUNCHED)
    (root / "show.py").write_text(SHOW)


def lines_of(kind, value):
    """The decision and the scripts of a `protocol` block as their digests: they are long, and no call changes them. What
    tells this machine, and this start of it, from another is not shown."""
    liveness = isinstance(value, dict) and isinstance(value.get("evidence"), dict) and value["evidence"].get("worker_liveness")
    if isinstance(liveness, dict) and isinstance(liveness.get("current"), dict):
        current = {key: item and "<MACHINE>" for key, item in liveness["current"].items()}
        value = {**value, "evidence": {**value["evidence"], "worker_liveness": {**liveness, "current": current}}}
    if isinstance(value, dict) and isinstance(value.get("protocol"), dict):
        block = {key: hashlib.sha256(json.dumps(item).encode("utf-8")).hexdigest()[:12]
                 if key in ("decision", "script_sha256") else item for key, item in value["protocol"].items()}
        value = {**value, "protocol": block}
    return LINES_OF(kind, value)


BUILD, LINES_OF = roles.build_target, roles.lines_of


def end_left(root):
    """Ends the `sleep` of `SPAWN` that still runs in the folder of the scene, by its pid: a run whose record cannot take
    the pid of its worker leaves that worker behind. The side has ended, so nothing looks at it any more."""
    for entry in Path("/proc").glob("[0-9]*"):
        try:
            if os.readlink(entry / "cwd") == str(root) and (entry / "cmdline").read_bytes() == b"sleep\x00300\x00":
                os.kill(int(entry.name), signal.SIGKILL)
        except OSError:
            pass


def main(argv):
    try:
        with mock.patch.multiple(roles, build_target=build_target, lines_of=lines_of):
            return roles.main(argv, op=OP, merged=("run", "reconcile", "stops", "fields"))
    finally:
        if home := os.environ.get("HOME"):  # without one the failure of the case itself shows
            end_left(Path(home).resolve() / "scene")


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
