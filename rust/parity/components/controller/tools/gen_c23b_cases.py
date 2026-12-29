#!/usr/bin/env python3
"""Write the c23b-* cases: `status`, `follow`, `inspect`, `explain`, `resume` and `milestone-binding`, as whole commands.

    gen_c23b_cases.py           write every case.json and input/scene.json
    gen_c23b_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. `adapters/cli_target_wrappers.py` makes the scenes and
says what a run holds.
"""
import argparse
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
START = ["{PYTHON}", "{COMPONENT}/adapters/cli_target_wrappers.py", "scene.json"]
PYTHON = ["--pythonpath", "{ORACLE}", "--", "{PYTHON}", "-s", "-S", "-B", "-P", "-m", "controller"]
RUST = ["--", "{RUST_TARGET}/workflow-controller-parity-cli"]
SCRIPT = "scripts/workflow_protocol.py"
STATE = "repo/docs/ai-workflow/WORKFLOW_STATE.json"
FOUND = {}


#: Slow cases: each gets a limit of its own (`../test_limits.py`).
LIMITED = frozenset((
    "abandon", "binding", "dropped-releases", "explain-branches", "explain-jobs", "explain-refused",
    "explain-review-modes", "follow-ended", "follow-nothing", "inspect-jobs", "resume-ends", "resume-errors",
    "resume-held", "resume-installation", "resume-refused", "status-open-jobs",
))


def case(label, note, runs, common=None, defect=None):
    name = f"c23b-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True,
            "argv": {"python": [*START, *PYTHON], "rust": [*START, *RUST]}}
    if defect:
        spec["defect"] = defect
    if label in LIMITED:
        spec["timeout"] = 300
    runs = [{"note": note, **run} for note, run in runs.items()]
    FOUND[name] = spec, {"common": common or {}, "runs": runs}


def both(*words):
    return [list(words), ["--json", *words]]


def record(name, base="launched", **changes):
    return {name: {"base": base, "set": {key.replace("__", "."): value for key, value in changes.items()}}}


GONE = {"absent": True}
#: The processes of a scene start in different clock ticks.
SLOW = "sleep 0.05; echo ready; exec sleep 300"
WORKER = {"processes": {"w": {"tag": "$tag", "sh": SLOW}}}
#: Its process has ended, and nothing of it runs.
DEAD = {"processes": {"w": {"sh": "echo ready"}}}
RUNNING = {"worker_process": {"process": "w"}}
ENDED = {"worker_process": {"process": "w", "with": {"start_ticks": 1}}}
AWAY = {"json": {"pid": 7, "pgid": 7, "start_ticks": 7, "boot_id": "b", "pid_namespace": "pid:[1]", "hostname": "other",
                 "machine_id": "m"}}
#: Holds a lock until the scene ends.
HOLDER = "exec python3 -c 'import fcntl, os, time; f = os.open(\"%s\", 0); fcntl.flock(f, 2); print(\"ready\", flush=True); " \
         "time.sleep(300)'"
LIFECYCLE = {"sh": HOLDER % "repo/.git"}


def supervisor(job):
    folder = f"rt/jobs/{job}"
    return {"sh": f"mkdir -p {folder}; touch {folder}/supervisor.lock; " + HOLDER % f"{folder}/supervisor.lock"}


def state(name, **more):
    return {"state": name, "since": "2026-01-02T03:00:05Z", **more}


BRACKET = "6ff491e4-0000-4000-8000-000000000001"
WAITING = state("WAITING", turns=1, owned_processes=[], waiting_on={
    "tasks": [{"task_id": "suite", "description": "Run the suite"}], "wakeups": [],
    "command_lifecycles": [{"command_uuid": BRACKET, "turn_seen": False, "stalled_seconds": 1.0}]})
DIAGNOSIS = {"reason": "command_lifecycle_irregular", "secondary_reasons": ["wakeup_not_delivered"],
             "command_lifecycle_anomalies": [{"kind": "wakeup_count_mismatch", "command_uuid": BRACKET, "offset": 7,
                                              "expected_count": 1, "cancelled_wakeups": 2}],
             "wakeups_seen": [{"tool_use_id": "w1", "state": "pending"}], "supervisor_facts": {}}
TELEMETRY = {"json": {"results": 1, "failed": False, "cost_usd": 11.656, "turns": 12, "duration_api_ms": 61500,
                      "job_seconds": 1400, "worker_seconds": 1380,
                      "tokens": {"input": 1000, "output": 2345, "cache_read": 10, "cache_creation": 1}}}


def run_record(name, how="running", **more):
    return {f"rt/runs/{name}.json": {
        "schema_version": 1, "run_id": name, "command": "run", "target_repo": "$root/repo", "state": how,
        "started_at": "2026-01-02T03:00:00Z", "controller_process": {"process": "c"}, "exit_code": None, **more}}


CONTROLLER = {"processes": {"c": {"tag": "$tag-c"}}}


# ---------------------------------------------------------------------- status

def status_cases():
    see = both("status")
    fresh = [part for call in see for part in ({"sh": "rm -rf rt"}, call)]
    case("status-nothing", "A runtime root that is not there, one that is empty, and one that is none.", {
        "no folder": {"calls": fresh},
        "an empty folder": {"calls": [part for call in see for part in ({"sh": "rm -rf rt; mkdir rt"}, call)]},
        "a file": {"calls": [{"sh": "rm -rf rt; echo x > rt"}, *see]},
        "a link to a folder": {"calls": [{"sh": "rm -rf rt; mkdir other; ln -s other rt"}, *see]},
        "from the environment": {"calls": [
            {"args": ["status"], "runtime_dir": False, "env": {"WORKFLOW_CONTROLLER_HOME": "$root/rt2"}},
            {"args": ["status"], "runtime_dir": False, "env": {"XDG_STATE_HOME": "$root/state"}},
            {"args": ["status"], "runtime_dir": False}]},
        "output that nobody reads": {"calls": [{"args": ["status"], "stdout": "closed"}, {"args": ["status"], "stdout": "full"},
                                               {"args": ["--json", "status"], "stdout": "full"}]},
    })
    identity = {"source_kind": "commit", "source_commit": "a" * 40, "generation": 7, "tree_digest": "b" * 64}
    case("status-identity", "What an earlier Controller wrote about itself, and a handoff.", {
        "both": {"files": {"rt/identity.json": identity, "rt/handoff.json": {"from": 3, "é": [1.5, None, True]}}},
        "little is known": {"files": {"rt/identity.json": {"generation": None}, "rt/handoff.json": "0"}},
        "an empty identity": {"files": {"rt/identity.json": {}, "rt/handoff.json": {}}},
        "a list": {"files": {"rt/identity.json": [1]}},
        "a text": {"files": {"rt/identity.json": "\"words\""}},
        "null": {"files": {"rt/identity.json": "null", "rt/handoff.json": "null"}},
        "no JSON": {"files": {"rt/identity.json": "{"}},
        "a handoff that is no JSON": {"files": {"rt/handoff.json": "{"}},
        "no UTF-8": {"files": {"rt/identity.json": {"hex": "7b22ff227d"}}},
    }, {"calls": see})
    finished = {"base": "finished", "set": {"updated_at": "2026-01-02T03:10:00Z"}}
    several = {f"c23b-{number:02}": {"base": "finished", "set": {
        "created_at": f"2026-01-02T03:{number:02}:00Z", "updated_at": f"2026-01-02T04:{number:02}:01Z"}} for number in range(13)}
    reconcile = {"class": "invalid", "invalid_reasons": [{"code": "bundle_missing", "text": "no bundle"}, "x", {}]}
    case("status-jobs", "The newest jobs, one line for each, and the last one with figures.", {
        "one that ended": {"records": {"c23b-a": finished}},
        "more than are shown": {"records": several},
        "figures": {"records": {**record("c23b-a", "finished", telemetry=TELEMETRY),
                                **record("c23b-b", "finished", telemetry={"json": {"failed": True}},
                                         created_at="2026-01-02T03:01:00Z")}},
        "figures of other types": {"records": {**record("c23b-a", "finished", telemetry={"json": {
            "results": "1", "cost_usd": "x", "turns": True, "tokens": [], "job_seconds": 1.5}})}},
        "what the Workflow said": {"records": record("c23b-a", "finished", status="FAILED", protocol__reconcile=reconcile)},
        "no command and no item": {"records": record("c23b-a", "completed", selected_action=GONE, work_item_id=GONE,
                                                     protocol=GONE)},
        "a review and a test": {"records": {**record("c23b-a", "review"), **record("c23b-b", "functional")}},
        # The settings are read after the state that `status` shows, and nobody writes them before the second job is there.
        "a job that is recorded while it starts": {"records": record("c23b-a", "finished"), "sh": "mkfifo slow", "calls": [
            part for call in see for part in ({"args": ["--settings", "slow", *call], "when": "[ -e rt/identity.json ]", "then":
                "sed s/c23b-a/c23b-b/ rt/jobs/c23b-a.json > rt/jobs/c23b-b.json; echo {} > slow"}, {"sh": "rm rt/jobs/c23b-b.json"})]},
    }, {"calls": see})
    case("status-open-jobs", "What each open job is doing, on every target.", {
        "the worker runs": {**WORKER, "records": record("c23b-a", **RUNNING)},
        "the worker is gone": {**DEAD, "records": record("c23b-a", **ENDED)},
        "another machine": {"records": record("c23b-a", worker_process=AWAY)},
        "no worker": {"records": {**record("c23b-a"), **record("c23b-b", "planned", target_repo="/elsewhere")}},
        "the group of the worker": {**WORKER, "records": record("c23b-a", **ENDED, worker_group_drain={"remaining_pids": [7, 8]})},
        "a worker that says little": {**WORKER, "records": record("c23b-a", **RUNNING, worker_state=state("RUNNING", turns=3))},
        "it waits": {**WORKER, "records": record("c23b-a", **RUNNING, worker_state=WAITING)},
        "it waits, with its Controller": {"processes": {**WORKER["processes"], "h": supervisor("c23b-a")},
                                          "records": record("c23b-a", **RUNNING, worker_state=WAITING)},
        "a tool still runs": {"processes": {"w": {"sh": SLOW}, "t": {"tag": "$tag"}},
                              "records": record("c23b-a", "completed", **ENDED, worker_state=state("ENDED"))},
        "a tool still runs after the wait": {"processes": {"w": {"sh": SLOW}, "t": {"tag": "$tag"}}, "records": record(
            "c23b-a", **ENDED, worker_state=state("ENDED"), drain_detached_at="2026-01-02T03:09:00Z")},
        "nothing runs": {**DEAD, "records": record("c23b-a", "completed", ownership_tag="$tag-nobody", **ENDED,
                                                     worker_state=state("ENDED"))},
        "a state of another type": {"records": record("c23b-a", worker_state=[1], ownership_tag="$tag-nobody")},
        "a process of another type": {"records": record("c23b-a", worker_process="words", ownership_tag="$tag-nobody")},
    }, {"calls": see})
    case("status-runs", "The runs whose record says that they run.", {
        "one": {"files": run_record("c23b-r")},
        "its Controller is gone": {"files": run_record("c23b-r", controller_process={"process": "c", "with": {"start_ticks": 1}})},
        "on another machine": {"files": run_record("c23b-r", controller_process=AWAY["json"])},
        "no process": {"files": run_record("c23b-r", controller_process=None)},
        "ended, and a job": {"files": {**run_record("c23b-r", "ended", exit_code=0), **run_record("c23b-s")},
                             "records": record("c23b-a")},
        "no target": {"files": {"rt/runs/c23b-r.json": {"run_id": "c23b-r", "state": "running"}}},
        "a target that is no text": {"files": run_record("c23b-r", target_repo=7)},
    }, {**CONTROLLER, "calls": see})
    case("status-bindings", "The branches of milestones.", {
        "bound": {"binding": {}},
        "with a pull request": {"binding": {"state": "PR_OPEN", "pr": {"number": 12, "url": "https://github.com/owner/name/pull/12"}}},
        "merged and released": {"binding": {"state": "MERGED_SQUASHED", "merge": {"state": "accepted", "attempts": 1},
                                            "release": {"state": "PUBLISHED", "tag": "v1.0.0", "version": "1.0.0"}}},
        "abandoned": {"binding": {"state": "ABANDONED"}},
        "damaged": {"binding": {}, "calls": [{"sh": "for f in rt/repositories/*/milestones/*.json; do echo '{' > $f; done"}, *see]},
        "an unknown state": {"binding": {"state": "ODD"}},
    }, {"calls": see})
    odd = {"rt/jobs/c23b-a.json": "{", "rt/jobs/c23b-b.json": "[]", "rt/jobs/c23b-c.json": "null", "rt/jobs/c23b-d.json": "",
           "rt/jobs/c23b-e.json": {"hex": "ff"}, "rt/jobs/notes.txt": "x", "rt/jobs/c23b-f/x.json": "{}"}
    case("status-damaged", "Records that nobody can read count as jobs and are not shown.", {
        "files": {"files": odd},
        "records without fields": {"files": {"rt/jobs/c23b-a.json": {}, "rt/jobs/c23b-b.json": {"job_id": "c23b-b"},
                                             "rt/jobs/c23b-c.json": {"job_id": "c23b-other", "status": "FINISHED"}}},
        "fields of other types": {"files": {"rt/jobs/c23b-a.json": {
            "job_id": "c23b-a", "status": 5, "created_at": [], "selected_action": [], "target_repo": "/r", "work_item_id": 0}}},
        "a list as job_id": {"files": {"rt/jobs/c23b-a.json": {"job_id": [1], "status": "FINISHED"}}},
        "a status that is a list": {"files": {"rt/jobs/c23b-a.json": {"job_id": "c23b-a", "status": [1]}}},
        "the folder of the jobs is a file": {"calls": [{"sh": "rmdir rt/jobs; echo x > rt/jobs"}, *see]},
        "a link": {"calls": [{"sh": "echo '{\"job_id\": \"c23b-l\", \"status\": \"FINISHED\"}' > o; ln -s ../../o rt/jobs/c23b-l.json"}, *see]},
    }, {"calls": see})
    good = record("c23b-b", "finished")
    calls = {"calls": [*see, ["inspect", "repo"], ["explain", "repo"]]}
    case("only-python-reads-surrogates", "A record with half a surrogate pair, beside a good one: Rust shows it as a file that "
         "nobody can read.", {"one": {"records": good, "files": {
             "rt/jobs/c23b-a.json": '{"job_id": "c23b-a", "status": "PLANNED", "target_repo": "$root/repo", "x": "\\ud800"}'}}},
         calls, defect="DIV-CONTROLLER-CLI-RECORD-SURROGATES")
    case("only-python-reads-nesting", "The same for a record with more than 1000 levels.", {"one": {"records": good, "files": {
        "rt/jobs/c23b-a.json": '{"job_id": "c23b-a", "status": "PLANNED", "target_repo": "$root/repo", "x": ' + "[" * 1001 + "]" * 1001
                               + "}"}}}, calls, defect="DIV-CONTROLLER-CLI-RECORD-NESTING")
    case("status-runtime", "The first line says which program runs.", {"both forms": {"calls": see}}, {"runtime": True},
         defect="DIV-CONTROLLER-SELF-COPY")


# ---------------------------------------------------------------------- follow

def event(name, at="2026-01-02T03:00:01Z", **fields):
    return json.dumps({"at": at, "event": name, **fields}) + "\n"


def follow_cases():
    started = {"rt/runs/c23b-r/events.jsonl": event("run_started", run_id="c23b-r")}
    case("follow-nothing", "Nothing runs on the target: the last run is named. Nothing is made, also not the runtime root.", {
        "no run": {"calls": [["follow", "repo"], ["--json", "follow", "repo"], ["follow", "repo/docs"], ["follow", "./repo/"]]},
        "no runtime root": {"calls": [{"sh": "rm -rf rt"}, ["follow", "repo"], {"sh": "ls"}]},
        "the last run ended": {"files": {**run_record("c23b-r", "ended", exit_code=20),
                                         **run_record("c23b-s", "ended", exit_code=0, started_at="2026-01-02T03:01:00Z")}},
        "it was interrupted": {"files": run_record("c23b-r", "interrupted")},
        "it was not closed": {"files": run_record("c23b-r", controller_process={"process": "c", "with": {"start_ticks": 1}})},
        "a state of another type": {"files": run_record("c23b-r", 7)},
        "no exit code": {"files": run_record("c23b-r", "ended")},
        "a run of another target": {"files": run_record("c23b-r", target_repo="/elsewhere")},
        "no repository": {"calls": [["follow", "home"], ["follow", "nowhere"], ["follow", ""], ["follow", "repo/src.txt"]]},
        "the current folder": {"calls": [["follow"], ["follow", "repo", "--from-start"]]},
        "the repository of the current folder": {"calls": [{"args": ["follow"], "cwd": "repo"}, {"args": ["follow"], "cwd": "repo/docs"}]},
        "the last run, from a folder of the repository": {"files": {**run_record("c23b-r", "ended", exit_code=0), **started}, "calls": [
            {"args": ["follow", *more], "cwd": where} for where in ("repo", "repo/docs") for more in ([], ["--run", "c23b-r"])]},
        "a settings file that is not complete": {"files": settings(follow={"replay_events": 3})},
        "settings that cannot be read": {"files": {"home/.config/workflow-controller/settings.json": "{"}},
        "the outputs": {"calls": [{"args": ["follow", "repo"], "stdout": "closed"}, {"args": ["follow", "repo"], "stdout": "full"}]},
    }, {**CONTROLLER, "calls": [["follow", "repo"]]})
    case("follow-refused", "A record that is not there, or belongs to another target.", {
        "no such record": {"calls": [["follow", "--run", "c23b-x", "repo"], ["follow", "--job", "c23b-x", "repo"],
                                     ["--json", "follow", "--job", "it's", "repo"], ["follow", "--run", "../runs/c23b-r", "repo"],
                                     ["follow", "--run", "", "repo"], ["follow", "--job", "", "repo"]]},
        "another target": {"files": run_record("c23b-r", target_repo="/elsewhere"), "records": record("c23b-a", target_repo=None),
                           "calls": [["follow", "--run", "c23b-r", "repo"], ["follow", "--job", "c23b-a", "repo"]]},
        "no target": {"files": {"rt/runs/c23b-r.json": {"run_id": "c23b-r"}, "rt/runs/c23b-s.json": "{", "rt/runs/c23b-t.json": "[]"},
                      "calls": [["follow", "--run", name, "repo"] for name in ("c23b-r", "c23b-s", "c23b-t")]},
    }, CONTROLLER)
    log = {"rt/runs/c23b-r/events.jsonl": event("run_started", run_id="c23b-r") + "".join(
        event("job_selected", job_id="c23b-a", n=n) for n in range(30)) + event("run_ended", exit_code=0)}
    done = {**run_record("c23b-r", "ended", exit_code=0), **log}
    case("follow-ended", "A run and a job that ended: their last events, or all of them.", {
        "a run": {"files": done, "calls": [["follow", "--run", "c23b-r", "repo"], ["follow", "--run", "c23b-r", "--from-start", "repo"],
                                           ["--json", "follow", "--run", "c23b-r", "repo"]]},
        "a job": {"records": record("c23b-a", "finished"),
                  "files": {"rt/jobs/c23b-a/events.jsonl": event("job_started") + event("job_finished")},
                  "calls": [["follow", "--job", "c23b-a", "repo"], ["--json", "follow", "--job", "c23b-a", "--from-start", "repo"]]},
        "fewer events by a setting": {
            "files": {**done, "home/.config/workflow-controller/settings.json": {"follow": {"replay_events": 3}}},
            "calls": [["follow", "--run", "c23b-r", "repo"]]},
        "a job that nobody ended, and its worker said no state": {**DEAD, "clock": True, "records": record("c23b-a", **ENDED), "files": {
            "rt/jobs/c23b-a/events.jsonl": event("launched") + event("worker_spawned", pid=7, pgid=7)},
            "calls": [["follow", "--job", "c23b-a", "repo"], ["--json", "follow", "--job", "c23b-a", "--from-start", "repo"]]},
        "no log": {"files": run_record("c23b-r", "ended", exit_code=1), "calls": [["follow", "--run", "c23b-r", "repo"]]},
        "a log with other lines": {"clock": True, "files": {**run_record("c23b-r", "interrupted"), "rt/runs/c23b-r/events.jsonl": "{\n[]\n7\n" + event("x")},
                                   "calls": [["follow", "--run", "c23b-r", "--from-start", "repo"]]},
        "the outputs": {"files": done, "calls": [{"args": ["follow", "--run", "c23b-r", "repo"], "stdout": "closed"},
                                                 {"args": ["follow", "--run", "c23b-r", "repo"], "stdout": "full"}]},
        "nobody reads a long log": {"files": {**done, "rt/runs/c23b-r/events.jsonl": event("job_selected", job_id="c23b-a") * 200}, "calls": [
            {"args": ["follow", *more, "repo"], "stdout": "closed"} for more in (["--run", "c23b-r", "--from-start"], ["--run", "c23b-r"], [])]},
    }, CONTROLLER)
    seen = {"when": "grep -q started out", "stdout": "file"}
    # The last line that comes by itself: one that follows it at once would come too late or in time by chance.
    unattended = {**seen, "when": "grep -q 'no Controller' out"}
    closed = "python3 - <<'E'\nimport json, os\nf = 'rt/runs/c23b-r.json'\nr = json.load(open(f))\nr.update(state='ended', exit_code=30)\n" \
             "json.dump(r, open(f + '.new', 'w'))\nopen('rt/runs/c23b-r/events.jsonl', 'a').write('{\"at\": \"2026-01-02T03:00:09Z\", " \
             "\"event\": \"run_ended\", \"exit_code\": 30}\\n')\nos.rename(f + '.new', f)\nE"
    waiting = {**WORKER, "records": record("c23b-a", **RUNNING, worker_state=state("RUNNING", turns=3))}
    case("follow-live", "A run that goes on: a Ctrl-C ends the display with 0, and so does the end of the run. It needs "
         "the first PID namespace: in another one `/proc/locks` does not say who has a lock, and the program says so.", {
        "a Ctrl-C": {"calls": [{"args": ["follow", "repo"], **seen, "then": "INT"},
                               {"args": ["--json", "follow", "--run", "c23b-r", "--from-start", "repo"], **seen, "then": "INT"}]},
        "the run ends": {"calls": [{"args": ["follow", "repo"], **seen, "then": closed}]},
        "the newest run": {"files": {**run_record("c23b-q", started_at="2026-01-02T02:00:00Z"), **run_record("c23b-r"), **started},
                           "calls": [{"args": ["follow", "repo"], **seen, "then": closed}]},
        "the worker of a job ends": {**waiting, "files": {"rt/jobs/c23b-a/events.jsonl": event("job_started")}, "sh": "rm -r rt/runs/c23b-r*",
                                     "calls": [{"args": ["follow", "repo"], **unattended, "then": f"{MINE} && kill $pid:w"}]},
        "a job without a Controller": {**waiting, "files": {
            "rt/jobs/c23b-a/events.jsonl": event("job_started")}, "sh": "rm -r rt/runs/c23b-r*",
            "calls": [{"args": ["follow", "repo"], **unattended, "then": "INT"}]},
    }, {**CONTROLLER, "clock": True, "files": {**run_record("c23b-r"), **started}})


# --------------------------------------------------------------------- inspect

def installation(**changes):
    return {"repo/.workflow-manager/installation.json": {
        "schema_version": 1, "workflow_version": "2.12.0", "profile": "runtime", "managed": {SCRIPT: {"sha256": "$digest"}},
        **changes}}


def items(active=None, **found):
    return {STATE: {"schema_version": 1, "active_work_item_id": active, "work_items": found}}


def item(name, phase="PLANNING", **more):
    return {"work_item_id": name, "phase": phase, "governing_workflow_version": "2.2", "checkpoints": {}, **more}


WI = {"wi-1": item("wi-1")}
FULL = item("wi-1", "IMPLEMENTING", work_item_type="milestone", work_item_kind="feature", plan_revision=3, implementation_revision=2,
            functional_review_round=1, current_checkpoint_id="CP2", last_completed_checkpoint_id="CP1",
            checkpoints={"CP1": {"status": "COMPLETED"}, "CP2": {"status": "IN_PROGRESS"}}, checkpoint_registry=["CP1", "CP2"])
OLD = {"schema_version": 1, "profile": "runtime", "managed": {}}


def refusals(command, without_items="a state without items"):
    see = [[command, "repo"]]
    return {
        "no repository": {"calls": [[command, "home"], [command, "nowhere"], ["--json", command, "home"]]},
        "no installation": {"sh": "rm repo/.workflow-manager/installation.json", "calls": see},
        "an installation that is no JSON": {"files": {"repo/.workflow-manager/installation.json": "{"}, "calls": see},
        "an installation that is a list": {"files": {"repo/.workflow-manager/installation.json": "[]"}, "calls": see},
        "another format": {"files": installation(schema_version=2), "calls": see},
        "no version": {"files": installation(workflow_version=7), "calls": see},
        "no profile": {"files": installation(profile=""), "calls": see},
        "another profile": {"files": installation(profile="odd"), "calls": see},
        "an odd version": {"files": installation(workflow_version="latest", managed={}), "calls": see},
        "a release without the protocol": {"files": installation(workflow_version="99.1.0", managed={}), "calls": see},
        "an unknown release of a known line": {"files": installation(workflow_version="2.6.1", managed={}), "calls": see},
        "another protocol": {"flow": {"describe": [{"result": {"supported_protocol_majors": [2]}}]}, "calls": see},
        "the Workflow fails": {"flow": {"describe": [{"raw": "words\n", "exit": 5}]}, "calls": see},
        "no manager": {"sh": "rm bin/workflow-manager", "calls": [["--workflow-manager", "bin/none", command, "repo"],
                                                                   {"args": see[0], "env": {"WORKFLOW_CONTROLLER_WORKFLOW_MANAGER": "none"}}]},
        "a manager by its name": {"calls": [["--workflow-manager", "$root/bin/workflow-manager", command, "repo"]], "whole": False},
        "the manager finds a drift": {"sh": "printf '#!/bin/sh\\necho $1; echo why >&2; exit 3\\n' > bin/workflow-manager", "calls": see},
        "no state": {"sh": f"rm {STATE}", "calls": see},
        "a state that is no JSON": {"files": {STATE: "{"}, "calls": see},
        without_items: {"files": {STATE: {"schema_version": 1}}, "calls": see},
        "an item that is not there": {"calls": [["--work-item", "wi-9", command, "repo"]]},
        "several items": {"files": items(**WI, **{"wi-2": item("wi-2")}), "calls": see},
    }


def environment_runs():
    real = "$root/repo/.git"
    named = {"GIT_DIR": real}

    def run(env, *calls, **more):
        folder = {"files": {"plain/file": ""}}
        return {"calls": [{"args": list(words), "env": env} for words in calls], **folder, **more}

    nowhere = ["inspect", "plain"]
    return {
        "no variable": run({}, nowhere),
        "the folder of the repository": run(named, nowhere, ["--json", *nowhere], ["step", "plain"]),
        "the work tree": run({"GIT_WORK_TREE": "$root/repo"}, nowhere),
        "both": run({"GIT_DIR": real, "GIT_WORK_TREE": "$root/repo"}, nowhere),
        "empty": run({"GIT_DIR": ""}, nowhere),
        "other variables of Git": run({"GIT_INDEX_FILE": f"{real}/index", "GIT_COMMON_DIR": real}, nowhere),
        "no such folder": run(named, ["inspect", "nowhere"]),
        "a refusal in a repository": run(named, ["inspect", "repo"], sh="rm repo/.workflow-manager/installation.json"),
        "a command that names no repository": {
            "files": {"plain/broken.json": "{"},
            "calls": [{"args": ["settings", "show"], "cwd": "plain",
                       "env": {**named, "WORKFLOW_CONTROLLER_SETTINGS": "$root/plain/broken.json"}}]},
    }


def inspect_cases():
    see = both("inspect", "repo")
    case("inspect-timeout", "A script of the Workflow that does not answer ends after the time of the settings.", {
        "ten seconds": {"flow": {"describe": [{"sh": "kill -STOP $PPID"}]}, "files": settings(timeouts={"workflow_query_seconds": 10}),
                        "calls": see[:1]},
    })
    case("inspect-refused", "What stops every command on a target, by name.", refusals("inspect"))
    case("inspect-environment", "The line about a variable that names a repository where none is.", environment_runs())
    case("inspect-items", "The work item, chosen by its name, by the state, or because it is the only one.", {
        "every field": {"files": items("wi-1", **{"wi-1": FULL})},
        "no item": {"files": items()},
        "only one that ended": {"files": items(**{"wi-1": item("wi-1", "MILESTONE_COMPLETE")})},
        "one that ended, by its name": {"files": items(**{"wi-1": item("wi-1", "MILESTONE_COMPLETE")}),
                                        "calls": [["--work-item", "wi-1", "inspect", "repo"]]},
        "by its name": {"files": items("wi-1", **WI, **{"wi-2": item("wi-2")}), "calls": [["--work-item", "wi-2", "inspect", "repo"]]},
        "with children": {"files": items("wi-1", **WI, **{name: item(name, phase, parent_work_item_id="wi-1") for name, phase in (
            ("wi-2", "PLANNING"), ("wi-3", "MILESTONE_COMPLETE"), ("wi-4", "IMPLEMENTING"))})},
        "values of other types": {"files": items(**{"wi-1": item("wi-1", work_item_type=[1], plan_revision=1.5, checkpoints=None,
                                                                 current_checkpoint_id=True)})},
        "from a folder below": {"calls": [["inspect", "repo/docs"]]},
    }, {"calls": see})
    case("inspect-target", "The lock of the target and what the Workflow lists.", {
        "the lock is held": {"processes": {"h": LIFECYCLE}},
        "unknown actions": {"flow": {"describe": [{"result": {"capabilities": {"action_ids": ["plan.author", "b.new", "a.new", "a.new"]}}}]}},
        "several scripts": {"sh": "echo x > repo/scripts/other.py", "files": installation(managed={
            SCRIPT: {"sha256": "$digest"}, "scripts/other.py": {"sha256": "73cb3858a687a8494ca3323053016282f3dad39d42cf62ca4e79dda2aac7d9ac"},
            "docs/x.md": {"sha256": "00"}})},
        "a script that changed": {"sh": "echo '#' >> repo/scripts/workflow_protocol.py"},
        "the outputs": {"calls": [{"args": ["inspect", "repo"], "stdout": "closed"}, {"args": ["--json", "inspect", "repo"], "stdout": "full"}]},
    }, {"calls": see})
    case("inspect-jobs", "The open jobs of the target, and the last one with figures.", {
        "one that runs": {**WORKER, "records": record("c23b-a", **RUNNING, worker_state=state("RUNNING", turns=3))},
        "one that waits, with its Controller": {"processes": {**WORKER["processes"], "h": supervisor("c23b-a")},
                                                "records": record("c23b-a", **RUNNING, worker_state=WAITING)},
        "a tool still runs": {"processes": {"w": {"sh": SLOW}, "t": {"tag": "$tag"}},
                              "records": record("c23b-a", "completed", **ENDED, worker_state=state("ENDED"))},
        "without a state of the worker": {**WORKER, "records": {**record("c23b-a", **RUNNING), **record("c23b-b", "planned")}},
        "of another target": {"records": {**record("c23b-a", target_repo="$root/other"),
                                          **record("c23b-b", "finished", telemetry=TELEMETRY, target_repo="$root/other")}},
        "figures": {"records": {**record("c23b-a", "finished", telemetry=TELEMETRY), **record("c23b-b", "finished")}},
        "no item, and jobs": {**WORKER, "files": items(), "records": {**record("c23b-a", **RUNNING), **record("c23b-b", "finished", telemetry=TELEMETRY)}},
        "damaged files": {"files": {"rt/jobs/c23b-a.json": "{", "rt/jobs/c23b-b.json": "[]"}},
    }, {"calls": see})
    seen = {"tip": "$head", "remote_branch": "$head", "remote_trunk": "$head", "observed_at": "2026-01-02T03:09:00Z"}
    pull = {"number": 12, "url": "https://github.com/owner/name/pull/12", "draft": True, "is_draft": True, "head_oid": "$head"}
    case("inspect-branches", "The policy of the repository and the branch of the milestone.", {
        "a policy": {"policy": True},
        "a policy, and no item": {"policy": True, "files": items()},
        "bound": {"binding": {}},
        "bound, and no item": {"binding": {}, "files": items()},
        "a draft that is behind": {"binding": {"state": "PR_OPEN", "pr": pull, "last_observation": {**seen, "fresh": False, "behind": 2}}},
        "a pull request that is ready": {"binding": {"state": "READY", "pr": {**pull, "draft": False, "is_draft": False},
                                                     "last_observation": {**seen, "fresh": True, "behind": 0}}},
        "merged": {"binding": {"state": "MERGED_SQUASHED", "pr": pull, "merge": {"state": "accepted", "head": "$head", "attempts": 1},
                               "release": {"state": "PUBLISHED", "tag": "v1.0.0", "version": "1.0.0", "url": "https://github.com/x"}}},
        "another branch": {"binding": {}, "calls": [{"sh": "git -C repo switch -q main"}, *see]},
        "a policy that nobody can read": {"policy": True, "calls": [
            {"sh": "cd repo && echo '{' > .workflow-controller/policy.json && git commit -qam Bad"}, *see]},
        "a damaged binding": {"binding": {}, "calls": [{"sh": "for f in rt/repositories/*/milestones/*.json; do echo '{' > $f; done"}, *see]},
    }, {"calls": see})
    case("dropped-releases", "A target of a release that the program serves no more (D-031): Python still answers.", {
        f"Workflow {version}": {"files": {"repo/.workflow-manager/installation.json": {**OLD, "workflow_version": version}},
                                "records": record("c23b-a", "old_launched"), "calls": [
                                    ["status"], ["inspect", "repo"], ["explain", "repo"], ["--json", "explain", "repo"],
                                    ["follow", "repo"], ["resume", "--abandon", "c23b-a", "repo"], ["resume", "repo"]]}
        for version in ("2.5.1", "2.6.0")}, defect="DIV-CONTROLLER-CLI-DROPPED-RELEASES")


# --------------------------------------------------------------------- explain

IDENTITY = "sha256:aa"


def answer(**result):
    return {"next-action": [{"result": result}]}


def action(name, role="planner", invocation=None, user_only=False, **more):
    return {"id": name, "invocation": invocation, "worker": {"role": role, "user_only": user_only}, **more}


APPLY = {"row": "9", "action": action("plan.apply_review", "applier", "/apply-plan-review wi-1")}
EXTERNAL = {"row": "14", "disposition": "external_gate", "action": action("plan.review.external", "external"),
            "satisfied_by": "plan_review_verdict", "basis": {"phase": "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW"},
            "reason": {"code": "awaiting_external_review", "text": "awaiting the external review"},
            "snapshot": {"phase": "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "review_round": {"plan_local": 1, "plan_external": 1}}}
AWAITING = items(**{"wi-1": item("wi-1", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", current_bundle_id="b" * 64)})
POLICY = {"source": "policy.json", "digest": "3" * 64, "gate": "acceptance", "mode": "automatic"}
FUNCTIONAL = {**EXTERNAL, "row": "38e", "satisfied_by": "functional_evidence", "policy": POLICY,
              "action": action("functional.evidence.external", "external"), "basis": {"phase": "AWAITING_FUNCTIONAL_REVIEW"},
              "reason": {"code": "awaiting_functional_evidence", "text": "the gate awaits functional evidence"}}
REPORT = {**FUNCTIONAL, "row": "38f", "satisfied_by": "pr_review_result", "action": action("pr.review.external", "external"),
          "reason": {"code": "awaiting_pr_fact", "text": "the acceptance gate awaits a pull-request fact: ci_green: no fact yet"}}
ACCEPTANCE = items(**{"wi-1": item("wi-1", "AWAITING_FUNCTIONAL_REVIEW", reviewed_implementation_head="5" * 40)})
CHECKLIST = "# M\n\n## Functional review checklist\n\n1. Run it.\n\n   ```host-rerun\n   cat README.md\n   ```\n\n2. Read it.\n\n## Notes\n"


def ended(name, minute, start=IDENTITY, end=IDENTITY, report="nothing to do here", act="plan.author", **more):
    """A job that ended without progress."""
    return record(name, "finished", created_at=f"2026-01-02T03:{minute:02}:00Z", updated_at=f"2026-01-02T03:{minute:02}:30Z",
                  protocol__action_id=act, protocol__state_identity=start, protocol__reconcile={
                      "class": "no_progress", "from": {"phase": "PLANNING", "state_identity": start},
                      "to": {"phase": "PLANNING", "state_identity": end}, "evidence": {}, "invalid_reasons": []},
                  worker={"result_excerpt": report}, **more)


FIRST = {"next-action": [{"result": {
    "row": "1", "basis": None, "snapshot": {"work_item_ids": []}, "reason": {"code": "no_work_item", "text": "nothing is planned"},
    "action": {"id": "plan.start", "arguments": {}, "invocation": "/milestone-plan"}}}]}


def settings(**sections):
    return {"home/.config/workflow-controller/settings.json": sections}


def explain_cases():
    see = both("explain", "repo")
    case("explain-refused", "What stops `explain`. The jobs and the lock are printed before the state is read.", refusals(
        "explain", without_items="a state without items, and the Workflow names one"))
    alternative = {**action("plan.author", invocation="/milestone-plan wi-1"), "arguments": {"work_item_id": "wi-1"},
                   "allowed_results": []}
    alternative["worker"].update(fresh_session=False, independent_of=[])
    case("explain-decisions", "Every disposition that the Workflow can answer.", {
        "a step that writes the checklist": {"flow": answer(action=action("functional.prepare", "implementer", "/prepare-functional-review wi-1"))},
        "a validation": {"flow": answer(disposition="validation", action=action("plan.satisfy", "validator", "/satisfy-gate plan wi-1"))},
        "a person decides": {"flow": answer(disposition="human_gate", action=action("plan.approve", "user", "/approve-review plan wi-1", True),
                                            reason={"remedy": "read the plan"}, satisfied_by="approval")},
        "blocked": {"flow": answer(disposition="blocked", action=None, alternatives=[alternative], reason={
            "code": "phase_not_legal", "text": "not legal here", "remedy": "amend the plan"})},
        "complete": {"flow": answer(row="40", disposition="complete", action=None, reason={"code": "milestone_complete", "text": "it is done"})},
        "an unknown disposition": {"flow": answer(disposition="later")},
        "an unknown action": {"flow": answer(action=action("plan.later", invocation="/x"))},
        "an action of a person": {"flow": answer(action=action("plan.author", invocation="/milestone-plan wi-1", user_only=True))},
        "another role": {"flow": answer(action=action("plan.author", "cook", "/milestone-plan wi-1"))},
        "another command": {"flow": answer(action=action("plan.author", invocation="/milestone-plan wi-1 now"))},
        "another item": {"flow": answer(basis={"work_item_id": "wi-2"})},
        "no action": {"flow": answer(action=None)},
    }, {"calls": see})
    case("explain-failures", "The Workflow is not well, or does not answer.", {
        "a check fails": {"flow": {"verify": [{"result": {"healthy": False, "checks": [
            {"id": "state_valid", "status": "fail", "detail": "no registry"}, {"id": "git", "status": "warn", "detail": "old"}]}}]}},
        "a check warns": {"flow": {"verify": [{"result": {"checks": [{"id": "git", "status": "warn", "detail": "old"}]}}]}},
        "no cause": {"flow": {"verify": [{"result": {"healthy": False, "checks": []}}]}},
        "a refusal": {"flow": {"next-action": [{"error": {"code": "invalid_state", "message": "the state is odd", "retryable": False, "native": None}}]}},
        "no JSON": {"flow": {"next-action": [{"raw": "words\n", "exit": 0}]}},
        "a missing field": {"flow": {"next-action": [{"raw": "{}\n", "exit": 0}]}},
        "the outputs": {"calls": [{"args": ["explain", "repo"], "stdout": "closed"}, {"args": ["--json", "explain", "repo"], "stdout": "full"}]},
    }, {"calls": see})
    enabled = [[["milestone_branches", "enabled"], True], [["milestone_branches", "pull_request", "merge_method"], "squash"]]
    first = {"files": items()}
    case("explain-branches", "What the next step does with the branches first.", {
        "no item and no policy": {**first, "flow": FIRST},
        "a policy without branches": {"policy": True},
        "a policy that contradicts itself": {"policy": enabled[:1]}, "a bind": {"policy": enabled},
        "a first milestone": {**first, "flow": FIRST, "policy": enabled},
        "the first milestone with a remote": {**first, "flow": FIRST, "policy": enabled, "calls": [
            {"sh": "git clone -q --bare repo origin.git && cd repo && git remote add origin ../origin.git && git fetch -q origin"}, *see]},
        "a branch to adopt": {"policy": enabled, "calls": [{"sh": "git -C repo switch -q -c milestone/wi-1"}, *see]},
        "an odd branch": {"policy": enabled, "calls": [{"sh": "git -C repo switch -q -c odd"}, *see]},
        "no branch": {"policy": enabled, "calls": [{"sh": "git -C repo switch -q --detach"}, *see]},
        "bound": {"binding": {}},
        "closed": {"binding": {"state": "PR_CLOSED_UNMERGED", "pr": {"number": 12, "url": "u"},
                               "last_observation": {"observed_at": "2026-01-02T03:09:00Z"}}},
        "abandoned": {"binding": {"state": "ABANDONED"}},
        "a merge by the setting": {"policy": MERGES, "binding": READY},
        "no merge by the setting": {"policy": MERGES, "binding": READY, "files": settings(merge={"auto": False})},
        "another item": {"binding": {}, "files": items(**WI, **{"wi-2": item("wi-2")}), "calls": [["--work-item", "wi-2", "explain", "repo"]],
                         "flow": {"next-action": [{"result": {"basis": {"work_item_id": "wi-2"}, "action": {
                             "id": "plan.author", "arguments": {"work_item_id": "wi-2"}, "invocation": "/milestone-plan wi-2"}}}]}},
    }, {"calls": see})
    dead = {"ownership_tag": "$tag-nobody", **ENDED}
    case("explain-jobs", "The files that stop a step, and what the last job said.", {
        "one that runs": {**WORKER, "records": record("c23b-a", **RUNNING, worker_state=WAITING)},
        "one with a diagnosis": {**DEAD, "records": record("c23b-a", "completed", **dead, worker_outcome="AMBIGUOUS",
                                                             worker_state=state("ENDED"), worker={"stream_diagnosis": DIAGNOSIS})},
        "a launched one with a diagnosis": {**DEAD, "records": record("c23b-a", **dead, worker_state=state("ENDED"),
                                                                        worker={"stream_diagnosis": DIAGNOSIS})},
        "several": {"records": {**record("c23b-a", "planned"), **record("c23b-b", "completed"), **record("c23b-c", status="ODD"),
                                **record("c23b-d", controller_generation=9), **record("c23b-e", target_repo="$root/other"),
                                **record("c23b-f", status=GONE), **record("c23b-g", status=""), **record("c23b-h", status=5)},
                    "files": {"rt/jobs/c23b-x.json": "{", "rt/jobs/c23b-y.json": "[]"}},
        "the last one has a diagnosis": {"records": record("c23b-a", "finished", status="FAILED", worker_outcome="AMBIGUOUS", worker={
            "stream_diagnosis": {**DIAGNOSIS, "reason": "command_lifecycle_unterminated",
                                 "supervisor_facts": {"command_lifecycle_overdue_command_uuid": BRACKET}}})},
        "the last one was quiet": {"records": record("c23b-a", "finished", worker={"stream_diagnosis": {
            "reason": "quiescent_terminal_turn", "secondary_reasons": [], "command_lifecycle_anomalies": [], "wakeups_seen": []}})},
        "an older one has a diagnosis": {"records": {**record("c23b-a", "finished", status="FAILED", worker={"stream_diagnosis": DIAGNOSIS}),
                                                     **record("c23b-b", "finished", created_at="2026-01-02T03:09:00Z")}},
        "a file that may not be read": {"records": record("c23b-a"), "sh": "chmod 0 rt/jobs/c23b-a.json",
                                        "calls": [*see, ["resume", "--abandon", "c23b-a", "repo"]]},
        "a broken file and no item": {"files": {**items(), "rt/jobs/c23b-x.json": "{not json"}, "flow": FIRST},
        "the lock is held": {"processes": {"h": LIFECYCLE}},
        "the state cannot be read": {"files": {STATE: "{"}, "records": record("c23b-a", "planned")},
    }, {"calls": see})
    case("explain-bounds", "Jobs without progress and the caps on rounds of review.", {
        "one without progress": {"records": ended("c23b-a", 1)},
        "one, and the item moved": {"records": ended("c23b-a", 1, end="sha256:zz")},
        "two without progress": {"records": {**ended("c23b-a", 1), **ended("c23b-b", 2)}},
        "a round over the cap": {"flow": answer(**APPLY, snapshot={"plan_review_round": 9, "review_round": 9})},
        "the local cap": {"flow": answer(**APPLY, snapshot={"review_round": {"plan_local": 6, "plan_external": 1}})},
        "a cap of the settings": {"flow": answer(**APPLY, snapshot={"review_round": {"plan_local": 2, "plan_external": 1}}),
                                  "files": settings(review={"local_round_cap": 2})},
        "the external cap": {"flow": answer(**EXTERNAL), "files": {**AWAITING, **settings(
            review={"external_round_cap": 1}, reviewer={"harness": "codex"})}},
    }, {"calls": see})
    brief = {"reviewer": {"harness": "codex", "brief": "Only crashes."}}
    unknown = {"routing": {"roles": {"review-plan": {"harness": "codex", "model": "gpt-9", "effort": "high"}}}}
    modes = [["explain", "--review-mode", mode, "repo"] for mode in ("manual", "auto", "single-provider", "cross-model")]
    case("explain-review-modes", "At the gate of an external review: what the next step does, and why.", {
        "no reviewer": {"calls": [*see, *modes]},
        "a reviewer": {"files": settings(reviewer={"harness": "codex"}), "calls": [*see, *modes]},
        "a mode of the settings": {"files": settings(review={"mode": "single-provider"})},
        "a model that nobody declared": {"files": settings(**unknown, reviewer={"harness": "codex"})},
        "a lowered policy": {"flow": {**answer(**EXTERNAL), "verify": [{"result": {"checks": [{
            "id": "gate_policy", "status": "warn",
            "detail": "gate-lowering event: the adoption ab12 (commit cd34) lowers plan_approval.require"}]}}]}, "calls": [*see, *modes]},
        "a brief in the repository": {"files": {"repo/.git/s.json": brief}, "calls": [
            ["--settings", "repo/.git/s.json", "explain", "repo"], ["--settings", "repo/.git/s.json", "--json", "explain", "repo"]]},
        "a brief of the user": {"files": settings(**brief)},
    }, {"flow": answer(**EXTERNAL), "files": AWAITING, "calls": see})
    bound = {"rt/repositories/$key/milestones/wi-1.json": {
        "schema_version": 1, "state": "PR_OPEN", "work_item_id": "wi-1", "branch": "milestone/wi-1", "trunk": "main",
        "binding_generation": 1, "pr": {"number": 12}, "repository": {"forge_repository": "owner/name"}}}
    earlier = {"rt/jobs/c23b-a.json": {
        "job_id": "c23b-a", "kind": "pr_report", "target_repo": "$root/repo", "work_item_id": "wi-1", "status": "FINISHED",
        "created_at": "2026-01-01T00:00:00Z", "pr_report": {"outcome": "reported", "raw_sha256": "sha"}}}
    case("explain-pull-requests", "At a gate that waits for a fact about the pull request.", {
        "a first report": {"flow": answer(**REPORT)},
        "after a report": {"flow": answer(**{**REPORT, "row": "38g"}), "files": earlier},
        "no pull request": {"flow": answer(**REPORT), "sh": "rm -r rt/repositories"},
        "a person accepts": {"flow": answer(**{**REPORT, "policy": {**POLICY, "mode": "human"}})},
    }, {"files": {**ACCEPTANCE, **bound}, "calls": see})

    def tested(name, **block):
        return {f"rt/jobs/{name}.json": {
            "schema_version": 2, "kind": "functional_test", "job_id": name, "target_repo": "$root/repo", "work_item_id": "wi-1",
            "created_at": f"2026-01-01T00:00:0{name[-1]}Z", "status": "FINISHED",
            "functional": {"launched": True, "head": "0" * 40, "checklist_blob": "1" * 40, "outcome": "findings", **block}}}

    commit = {"sh": "cd repo && git add -A && git commit -q -m Checklist"}
    list_ = {"repo/docs/ACTIVE_MILESTONE.md": CHECKLIST, "repo/README.md": "hello\n"}
    case("explain-functional", "At the gate of the functional review: what the tester would do.", {
        "a first test": {},
        "after findings": {"files": tested("c23b-1")},
        "after four rounds": {"files": {**tested("c23b-1"), **tested("c23b-2"), **tested("c23b-3"), **tested("c23b-4")}},
        "no checklist": {"files": {"repo/docs/ACTIVE_MILESTONE.md": "# M\n"}},
        "the setting is off": {"files": settings(functional={"automated": False})},
        "lines of .gitignore, and a sandbox that stays": {"files": {
            "repo/.gitignore": ".workflow-manager/\nbuild/\n*.pyc\n!keep\n[a]b\n", "rt/functional/b/ITEM": "wi-1", "rt/functional/a/ITEM": "wi-1",
            "rt/functional/c/ITEM": "wi-2"}},
        "a last test that says little": {"files": tested("c23b-1", head=None, outcome=7)},
        "a last test without a block": {"files": {"rt/jobs/c23b-1.json": {
            "schema_version": 2, "kind": "functional_test", "job_id": "c23b-1", "target_repo": "$root/repo", "work_item_id": "wi-1",
            "status": "FINISHED", "created_at": "2026-01-01T00:00:01Z", "functional": "words"}}},
    }, {"flow": answer(**FUNCTIONAL), "files": {**ACCEPTANCE, **list_}, "calls": [commit, *see]})


MERGES = [[["milestone_branches", "enabled"], True], [["milestone_branches", "pull_request", "merge_method"], "squash"],
          [["milestone_branches", "pull_request", "auto_merge"], True]]
READY = {"state": "READY", "accepted_head": "$head", "pr": {"number": 12, "url": "u", "is_draft": False, "head_oid": "$head"},
         "last_observation": {"tip": "$head", "remote_branch": "$head", "remote_trunk": "$head", "fresh": True, "behind": 0,
                              "observed_at": "2026-01-02T03:09:00Z"}}


# ---------------------------------------------------------------------- resume

LIMIT = {"usage_limit": {"resets_at": 1767330000, "rate_limit_type": "five_hour", "window": "5h"}}
NOTHING = {"class": "no_progress", "to": {"phase": "PLANNING", "state_identity": IDENTITY}}
#: Whether the process `w` of a scene is a child of the adapter, as the shell is that asks.
MINE = "grep -q \"^PPid:[[:space:]]*$PPID$\" /proc/$pid:w/status"
SUCCESS = json.dumps({"type": "result", "subtype": "success", "is_error": False, "terminal_reason": "completed", "stop_reason": "end_turn",
                      "result": "done", "num_turns": 1, "permission_denials": [], "total_cost_usd": 0.0, "duration_ms": 1,
                      "queued_turn_count": 0, "session_id": "s"})


def attached(script, **more):
    """A worker whose Controller was lost, and that does `script` once `resume` watches it."""
    until = "until [ -e rt/jobs/c23b-a/supervisor.lock ]; do sleep 0.05; done; sleep 0.3; "
    return {"processes": {"w": {"tag": "$tag-a", "sh": script.replace("WAIT; ", until)}}, "records": record("c23b-a", **{
        **RUNNING, "ownership_tag": "$tag-a", "worker_state": state("RUNNING"), "worker_streams": {
            "stdout_path": "$root/said/stdout", "stderr_path": "$root/said/stderr", "events_path": "$root/rt/jobs/c23b-a/events.jsonl",
            "format": "stream-json"}}), "files": {
        "said/stdout": json.dumps({"type": "system", "subtype": "init", "cwd": "/r", "model": "fake", "tools": [], "session_id": "s"}) + "\n",
        "said/stderr": "", **more}}


def anchored(script, **more):
    """`attached`, with the process at the other end of the worker's input, which the record names: only such a worker is
    watched. It ignores the signal that asks an anchor to let go, and the scene ends it."""
    run = attached(script, **more)
    run["processes"] = {"h": {"tag": "$tag-a", "sh": "exec python3 -c 'import signal, time; signal.signal(signal.SIGUSR1, lambda *_: "
                              "None); print(\"ready\", flush=True); [time.sleep(1) for _ in range(300)]'"}, **run["processes"]}
    [job] = run["records"].values()
    job["set"] = {"worker_process": job["set"]["worker_process"], "worker_anchor": {"process": "h"}, **job["set"]}
    return run


def resume_cases():
    see = both("resume", "repo")
    refused = refusals("resume")
    for name in ("no state", "a state that is no JSON", "a state without items"):
        refused[name] = {**refused[name], "records": record("c23b-a"), "calls": [["resume", "repo"]]}
    case("resume-refused", "What stops `resume` before it looks at a job, and a state that stops it at a job. An item that is not "
                           "there and several items stop nothing.", refused)
    kinds = {**record("c23b-a", "planned"), **record("c23b-b"), **record("c23b-c", "completed"), **record("c23b-d", "finished"),
             **record("c23b-e", "review"), **record("c23b-f", "functional"), **record("c23b-g", "planned", target_repo="$root/other"),
             **record("c23b-h", "completed", status="FAILED"), **record("c23b-i", "completed", status="GATE_BLOCKED")}
    case("resume-ends", "Each open job gets its end, in the order of the names. 40 says that one was interrupted now, and only now.", {
        "no job": {"calls": see},
        "every kind": {"records": kinds, "calls": [*see, ["status"]]},
        "every kind, as JSON": {"records": kinds, "calls": [["--json", "resume", "repo"], ["resume", "repo"]]},
        "one that finishes": {"records": record("c23b-a", "completed"), "calls": see},
        "one that was interrupted before": {"records": record("c23b-a", "completed", status="INTERRUPTED"), "calls": see},
        "one that never started": {"records": record("c23b-a", "planned"), "calls": see},
        "keys of its usage": {"records": {**record("c23b-a", "completed", usage_record={"json": {"input": 1}}),
                                          **record("c23b-b", "completed", usage_record_failed="RuntimeError: x")}, "calls": see[1:]},
        "logs that nobody reads": {"records": {**record("c23b-a"), **record("c23b-b"), **record("c23b-c", "finished")}, "files": {
            f"rt/jobs/c23b-{name}/events.jsonl": '{"v": 1, "seq": 99}\n' for name in "abc"}, "sh": "mkdir -p rt/runs; mkfifo rt/runs/r1.json",
            "calls": [["resume", "--abandon", "c23b-b", "repo"], ["resume", "repo"]]},
        "one that failed": {"records": record("c23b-a", "completed", worker_outcome="FAILURE"), "calls": see,
                            "flow": {"reconcile": [{"result": NOTHING}]}},
        "an invalid end": {"records": record("c23b-a", "completed"), "calls": see, "flow": {"reconcile": [{"result": {
            "class": "invalid", "invalid_reasons": [{"code": "bundle_missing", "text": "there is no bundle"}]}}]}},
        "from a folder below": {"records": record("c23b-a", "completed"), "calls": [["resume", "repo/docs"]]},
    })
    limited = {"worker_outcome": "FAILURE", "worker__stream_diagnosis": LIMIT}
    case("resume-usage-limit", "A job that reached the usage limit and changed nothing: the time of the reset is told.", {
        "one": {"records": record("c23b-a", "completed", **limited), "calls": see},
        "as JSON": {"records": record("c23b-a", "completed", **limited), "calls": see[1:]},
        "two in another zone": {"records": {**record("c23b-a", "completed", **limited), **record("c23b-b", "completed", **limited)},
                                "calls": [{"args": ["resume", "repo"], "env": {"TZ": "EST5EDT,M3.2.0,M11.1.0"}}]},
        "a time beyond the calendar": {"records": record("c23b-a", "completed", worker_outcome="FAILURE", worker__stream_diagnosis={
            "usage_limit": {**LIMIT["usage_limit"], "resets_at": 10 ** 17}}), "calls": see},
        "it was told before": {"records": record("c23b-a", "completed", status="INTERRUPTED", usage_limit={"json": LIMIT["usage_limit"]}),
                               "calls": see},
    }, {"flow": {"reconcile": [{"result": NOTHING}]}})
    beside = {**record("c23b-b", "planned"), **record("c23b-c")}
    case("resume-held", "A job of which something runs stays as it is, and 45 goes before 40.", {
        "the worker runs": {**WORKER, "records": {**record("c23b-a", **RUNNING), **beside}, "calls": [*see, ["status"], ["explain", "repo"]]},
        "nobody can tell": {"records": {**record("c23b-a", worker_process=AWAY), **beside}, "calls": see},
        "a tool still runs": {"processes": {"w": {"sh": SLOW}, "t": {"tag": "$tag-t"}}, "records": {
            **record("c23b-a", "completed", **ENDED, ownership_tag="$tag-t", worker_state=state("ENDED")), **beside},
            "calls": [["resume", "--drain-timeout", "1", "repo"], ["--json", "resume", "--drain-timeout", "1", "repo"]]},
        "another Controller has it": {"processes": {**WORKER["processes"], "h": supervisor("c23b-a")}, "records": {
            **record("c23b-a", **RUNNING, worker_state=state("RUNNING")), **beside}, "calls": see},
        "the lifecycle lock is held": {"processes": {"h": LIFECYCLE}, "records": beside, "calls": see},
        "the lock is held by a run": {"processes": {"h": LIFECYCLE, "c": {"tag": "$tag-c"}}, "files": {
            **run_record("c23b-r"), "rt/runs/c23b-r/events.jsonl": event("waiting", gate="checks_pending", deadline="2026-01-02T04:00:00Z")},
            "records": beside, "calls": see},
    })
    # Any process of the machine that cannot be read for a moment makes the Controller wait once more, which is right.
    # A wait for a process that was found is no such case.
    unsure = {"again": '"event": "worker_draining", "job_id": "c23b-a", "owned_processes": 0'}
    case("resume-attached", "A worker that still runs is watched to its end.", {
        "it leaves by itself after its result": {**unsure, **anchored(f"echo ready; WAIT; echo '{SUCCESS}' >> said/stdout"),
                                                 "calls": [["resume", "repo"]]},
        "it ends well": {**unsure, **anchored(f"echo ready; WAIT; echo '{SUCCESS}' >> said/stdout; exec python3 -c 'import time; "
                                    "[time.sleep(0.05) for _ in range(600) if \"\\\"ENDING\\\"\" not in open(\"rt/jobs/c23b-a.json\").read()]'"),
                         "calls": [["resume", "repo"]]},
        "it ends without a result": {**unsure, **anchored("echo ready; WAIT; true"), "calls": [["--json", "resume", "repo"]]},
        "a tool stays": {**anchored(f"sleep 300 > /dev/null & echo ready $!; WAIT; echo '{SUCCESS}' >> said/stdout"),
                         "calls": [["resume", "--drain-timeout", "1", "repo"], ["status"]]},
        "a setting that bounds the wait too shortly is refused": {**anchored(f"sleep 300 > /dev/null & echo ready $!; WAIT; echo '{SUCCESS}' >> said/stdout",
                                                 **settings(worker={"drain_detach_seconds": 1})), "calls": [["resume", "repo"]]},
        "a Ctrl-C": {**anchored("echo ready; exec sleep 300"), "calls": [
            {"args": ["resume", "repo"], "when": "[ -e rt/jobs/c23b-a/supervisor.lock ] && sleep 1", "then": "INT"}, ["status"]]},
    })
    case("resume-errors", "A record that cannot be judged ends the command with an error. What was done before stays.", {
        "a newer Controller": {"records": {**record("c23b-a", "planned"), **record("c23b-b", controller_generation=9), **record("c23b-c")}},
        "an unknown status": {"records": {**record("c23b-a", "planned"), **record("c23b-b", status="RUNNING")}},
        "no JSON": {"records": record("c23b-a", "planned"), "files": {"rt/jobs/c23b-b.json": "{"}},
        "the Workflow refuses": {"records": {**record("c23b-a"), **record("c23b-b", "planned")}, "flow": {
            "reconcile": [{"error": {"code": "invalid_state", "message": "the state is odd", "retryable": False, "native": None}}]}},
        "the release changed": {"records": record("c23b-a", target_workflow_version="2.11.0")},
        "output that nobody reads": {"records": record("c23b-a", "planned"), "calls": [
            {"args": ["resume", "repo"], "stdout": "closed"}, {"args": ["resume", "repo"], "stdout": "full"}]},
    }, {"calls": see})
    case("resume-installation", "Without the file of the installation, or with a damaged one, nothing is reconciled. With it again the job is.", {
        "the installation is gone, and comes back": {"records": record("c23b-a", "completed"), "calls": [
            {"sh": "mv repo/.workflow-manager/installation.json kept"}, *see, {"sh": "mv kept repo/.workflow-manager/installation.json"}, *see]},
        "the installation is damaged, and comes back": {"records": {**record("c23b-a", "completed"), **record("c23b-b")}, "calls": [
            {"sh": "cp repo/.workflow-manager/installation.json kept; echo '{not json' > repo/.workflow-manager/installation.json"},
            see[0], {"sh": "mv kept repo/.workflow-manager/installation.json"}, see[0]]},
        "it is gone while a job is launched": {"records": record("c23b-a"), "calls": [
            {"sh": "mv repo/.workflow-manager/installation.json kept"}, see[0], {"sh": "mv kept repo/.workflow-manager/installation.json"}, see[0]]},
    }, {"calls": see})
    case("resume-final-records", "The record of a job that ended: what it says of an earlier resume is shown, and an odd one ends the command.", {
        "an odd final record": {"records": {**record("c23b-a", "finished", target_repo="$root/repo", created_at=5),
                                            **record("c23b-b", "finished", status="ODD")}},
        "a mark on disk": {"records": record("c23b-a", "finished", resume_marked={"outcome": "worker_active", "reason": "said on disk"})},
        "a mark of another type": {"records": record("c23b-a", "finished", resume_marked="words")},
        "a mark without a reason": {"records": record("c23b-a", "finished", resume_marked={"outcome": "x"})},
        "a mark of this call on disk": {"records": record("c23b-a", "completed", status="INTERRUPTED", reconciled_this_call=True)},
    }, {"calls": see})
    drift = "printf '#!/bin/sh\\necho $1 is not well; exit 3\\n' > bin/workflow-manager"
    changed = {"scripts/workflow_protocol.py": "00"}
    case("resume-drift", "Under an installation that is not well only the jobs of the old scripts end.", {
        "no job": {}, "the same scripts": {"records": record("c23b-a")},
        "the scripts changed": {"records": {**record("c23b-a", protocol__script_sha256=changed),
                                            **record("c23b-b", "completed", protocol__script_sha256=changed), **record("c23b-c", "finished")},
                                "calls": [*see, {"sh": "cat flow.log || echo no script of the Workflow ran"}]},
        "one of two changed": {"records": {**record("c23b-a", protocol__script_sha256=changed), **record("c23b-b")}},
        "the worker runs": {**WORKER, "records": record("c23b-a", **RUNNING, protocol__script_sha256=changed)},
        "given up": {"records": record("c23b-a", protocol__script_sha256=changed), "calls": [["resume", "--abandon", "c23b-a", "repo"]]},
    }, {"sh": drift, "calls": see})
    give = ["resume", "--abandon", "c23b-a"]
    sure = [*give, "--acknowledge-unverifiable-worker"]
    case("abandon", "One job is given up, and nothing else is touched.", {
        "each status": {"records": {**record("c23b-a"), **record("c23b-b", "planned"), **record("c23b-c", "completed")},
                        "calls": [[*give, "repo"], ["--json", "resume", "--abandon", "c23b-b", "repo"], [*give, "repo"]]},
        "a file that is no record": {"files": {"rt/jobs/c23b-a.json": "{", "rt/jobs/c23b-b.json": "[]"},
                                     "calls": [[*give, "repo"], ["--json", "resume", "--abandon", "c23b-b", "repo"], ["status"]]},
        "nobody can check the worker": {"records": record("c23b-a", worker_process=AWAY), "calls": [
            [*give, "repo"], [*sure, "repo"], ["resume", "repo"]]},
        "nobody can check it, as JSON": {"records": record("c23b-a", worker_process=AWAY), "calls": [["--json", *sure, "repo"]]},
        "the worker is gone": {**DEAD, "records": record("c23b-a", **ENDED), "calls": [[*sure, "repo"]]},
        "the worker runs": {**WORKER, "records": record("c23b-a", **RUNNING), "calls": [[*give, "repo"], [*sure, "repo"]]},
        "a tool still runs": {"processes": {"w": {"sh": SLOW}, "t": {"tag": "$tag-t"}}, "records": record(
            "c23b-a", "completed", **ENDED, ownership_tag="$tag-t", worker_state=state("ENDED")), "calls": [[*sure, "repo"]]},
        "the lock is held": {"processes": {"h": LIFECYCLE}, "records": record("c23b-a"), "calls": [[*give, "repo"]]},
        "no such job": {"records": record("c23b-b"), "calls": [[*give, "repo"], ["resume", "--abandon", "../x", "repo"],
                                                              ["resume", "--abandon", "", "repo"], ["resume", "--abandon", "c23b-b.json", "repo"]]},
        "of another target": {"records": record("c23b-a", target_repo="$root/other"), "calls": [[*give, "repo"]]},
        "of a newer Controller": {"records": record("c23b-a", controller_generation=9), "calls": [[*give, "repo"]]},
    })
    url = "home/.config/signalhub/url"
    case("resume-notices", "Without a hub the notices are only noted down, also those of a refusal.", {
        "an end": {"records": record("c23b-a", run_id="c23b-r")},
        "a refusal": {"records": record("c23b-a", controller_generation=9)},
        "a URL and no key": {"files": {url: "http://127.0.0.1:9\n"}, "records": record("c23b-a", "completed", worker_outcome="FAILURE")},
        "turned off": {"files": settings(notifications={"enabled": False}), "records": record("c23b-a")},
        "settings that cannot be read": {"files": settings(worker=7), "records": record("c23b-a")},
        "another settings file": {"records": record("c23b-a"), "calls": [["--settings", "mine.json", "resume", "repo"], {"sh": "ls"}]},
    }, {"calls": [["resume", "repo"]]})


# ---------------------------------------------------------- milestone-binding

def at_github(how, url):
    """A `gh` for which the pull request is as `how` says."""
    view = {"number": 12, "state": how, "isDraft": False, "headRefName": "milestone/wi-1", "headRefOid": "0" * 40,
            "baseRefName": "main", "isCrossRepository": False, "url": url, "mergedAt": None, "mergeCommit": None,
            "title": "t", "body": "b", "mergeStateStatus": "CLEAN"}
    return f"cat > bin/gh <<'E'\n#!/bin/sh\ncat <<'F'\n{json.dumps(view)}\nF\nE\n"


def binding_cases():
    new, give = (["--work-item", "wi-1", "milestone-binding", flag, "repo"] for flag in ("--new-pr", "--abandon"))
    pull = {"number": 12, "url": "https://github.com/owner/name/pull/12", "is_draft": False, "head_oid": "$head"}
    closed = {"state": "PR_CLOSED_UNMERGED", "pr": pull, "superseded_prs": [3], "merge": {"state": "sending", "attempts": 1}}

    remote = {"sh": "git clone -q --bare --single-branch -b main repo origin.git && cd repo && git remote add origin "
                    "../origin.git && git fetch -q origin"}

    def forge(how):
        return at_github(how, pull["url"])

    case("binding", "A person says what becomes of a branch whose pull request was closed.", {
        "a new pull request": {"binding": closed, "sh": forge("CLOSED"), "calls": [new, new]},
        "a new pull request, as JSON": {"binding": closed, "sh": forge("CLOSED"), "calls": [["--json", *new]]},
        "given up, but the trunk has the plan": {"binding": closed, "sh": forge("CLOSED"), "calls": [remote, give, ["explain", "repo"]]},
        "given up": {"binding": closed, "sh": forge("CLOSED"), "calls": [remote, give, ["explain", "repo"]], "files": items(), "flow": FIRST},
        "open again": {"binding": closed, "sh": forge("OPEN"), "calls": [new]},
        "merged": {"binding": closed, "sh": forge("MERGED"), "calls": [new]},
        "gh fails": {"binding": closed, "calls": [new]},
        "a bound branch": {"binding": {}, "calls": [remote, new, give]},
        "a bound branch without a plan": {"binding": {}, "files": items(), "calls": [remote, give, give]},
        "a bound branch without a plan, as JSON": {"binding": {}, "files": items(), "calls": [remote, ["--json", *give]]},
        "another branch": {"binding": closed, "sh": forge("CLOSED"), "calls": [{"sh": "git -C repo switch -q -c odd"}, new]},
        "from the trunk": {"binding": closed, "sh": forge("CLOSED"), "calls": [{"sh": "git -C repo switch -q main"}, new]},
        "no binding": {"calls": [new, ["--work-item", "wi-9", "milestone-binding", "--abandon", "repo"]]},
        "the lock is held": {"binding": closed, "processes": {"h": LIFECYCLE}, "calls": [new]},
        "an odd installation": {"files": installation(profile="odd"), "calls": [new]},
    })
    look = ("scene=${0%/*}/..\n"
            "if flock -n $scene/repo/.git true; then echo free; else echo held; fi >> $scene/gh-saw\n")
    case("binding-lock", "The lock of the target is held while a person's word on a closed pull request is carried out.", {
        "its `gh` tries to take the lock": {
            "binding": closed, "sh": forge("CLOSED").replace("#!/bin/sh\n", "#!/bin/sh\n" + look),
            "calls": [new, {"sh": "cat gh-saw; flock -n repo/.git echo free after it"}]},
    })


def scene_text(scene):
    runs = ",\n".join("  " + json.dumps(run, ensure_ascii=False) for run in scene["runs"])
    return f'{{\n "common": {json.dumps(scene["common"], ensure_ascii=False)},\n "runs": [\n{runs}\n ]\n}}\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    for build in (status_cases, follow_cases, inspect_cases, explain_cases, resume_cases, binding_cases):
        build()
    wanted = {}
    for name, (spec, scene) in FOUND.items():
        wanted[CASES / name / "case.json"] = json.dumps(spec, indent=2, ensure_ascii=False) + "\n"
        wanted[CASES / name / "input/scene.json"] = scene_text(scene)
    known = {path.name for path in CASES.glob("c23b-*")}
    wrong = sorted(str(path.relative_to(CASES)) for path, text in wanted.items()
                   if not path.exists() or path.read_text("utf-8") != text)
    wrong += sorted(known - FOUND.keys())
    if check:
        print("\n".join(wrong) or f"{len(FOUND)} cases are as the generator makes them")
        return 1 if wrong else 0
    if known - FOUND.keys():
        print("no longer made:", *sorted(known - FOUND.keys()))
    for path, text in wanted.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, "utf-8")
    print(f"{len(FOUND)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
