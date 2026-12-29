#!/usr/bin/env python3
"""Write the c24c1-* cases of whole commands: what the tests of one step ask that no older case runs.

    gen_c24c1_cases.py           write every case.json and input/scene.json
    gen_c24c1_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. `adapters/cli_job_wrappers.py` makes the scenes; the
answers of the Workflow and the records are those of `gen_c23b_cases.py` and `gen_c23d_cases.py`.
"""
import argparse
import hashlib
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "adapters"))
import gen_c23b_cases as views
from gen_c23b_cases import CASES, PYTHON, RUST, action, installation, items, item
from gen_c23d_cases import FAR, NO_PROGRESS, STEP, WORK, next_actions

START = ["{PYTHON}", "{COMPONENT}/adapters/cli_job_wrappers.py", "scene.json"]
FOUND = {}


#: Slow cases: each gets a limit of its own (`../test_limits.py`).
LIMITED = frozenset((
    "limit-conflicts", "limit-moves", "notices-reviews", "step-again", "step-drain", "step-route-sources",
    "step-routes",
))


def case(label, note, runs, common=None):
    name = f"c24c1-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True, "argv": {"python": [*START, *PYTHON], "rust": [*START, *RUST]}}
    if label in LIMITED:
        spec["timeout"] = 300
    text = json.dumps({"common": common or {}, "runs": [{"note": note, **run} for note, run in runs.items()]})
    FOUND[name] = spec, json.loads(text.replace("c23b-", "c24c1-").replace("c23d-", "c24c1-"))


# What a worker leaves is started before its first line: from there on the Controller looks at its processes, and one that
# is not yet what it will be would be seen as something else.

def left(seconds):
    """Leaves a process, which nobody reads, in the group of the worker."""
    return f"(exec sleep {seconds}) > /dev/null 2>&1 < /dev/null & " \
        'until read -r _name < /proc/$!/comm && [ "$_name" = sleep ]; do :; done; '


#: A daemon that the Controller knows by its name, in a session of its own. As a tool of a worker it has none of the
#: worker's open files, so it does not hold the lock of the target. It is a shell, which does not look at the name it is
#: started with as some versions of `sleep` do. Its script, the file `30`, waits for a pipe that nobody opens; the end of the
#: scene ends it.
DAEMON = "(cd $here/.. && exec setsid python3 -c 'import os; os.closerange(3, 1024); os.execvp(\"sh\", [\"gpg-agent\", \"30\"])')" \
         " > /dev/null 2>&1 < /dev/null & " \
         "until grep -qa gpg-agent /proc/$!/cmdline; do sleep 0.01; done; "
#: A worker that starts a task in the background, and whose next turn is what the end of the task starts. The task ends when
#: the scene writes to `go`.
TASK = r'''mkfifo $here/go; at=2026-01-02T03:04:06.000Z
tool() { say '{"type":"assistant","session_id":"s","parent_tool_use_id":null,"timestamp":"'$at'","message":{"role":"assistant","content":[{"type":"tool_use","id":"'"$1"'","name":"'"$2"'","input":'"$3"'}]}}'; }
tasks() { say '{"type":"system","subtype":"background_tasks_changed","session_id":"s","tasks":['"$1"']}'; }
init; words; tool t_suite Bash '{"command":"x","run_in_background":true}'
tasks '{"task_id":"suite","task_type":"local_bash","description":"full suite"}'
say '{"type":"system","subtype":"task_started","session_id":"s","task_id":"suite","tool_use_id":"t_suite","description":"full suite","is_backgrounded":true,"task_type":"local_bash"}'
say '{"type":"user","session_id":"s","parent_tool_use_id":null,"timestamp":"'$at'","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t_suite","content":"running","is_error":false}]}}'
result; read go < $here/go; tasks
say '{"type":"system","subtype":"task_updated","session_id":"s","task_id":"suite","patch":{"status":"completed","end_time":1}}'
say '{"type":"system","subtype":"task_notification","session_id":"s","task_id":"suite","tool_use_id":"t_suite","status":"completed","summary":"x"}'
init; words; result ',"origin":{"kind":"task-notification"}'; eof
'''
#: What the record says while the worker waits, from a copy of that moment.
KEPT = '''python3 -c "
import json
job = json.load(open('kept.json'))
print(job['status'], job['worker_state']['state'], sorted(job['worker_state']))
print(job['worker_state']['waiting_on']['tasks'], [key for key in ('ending_offset', 'worker_outcome', 'worker') if key in job])"'''
#: A process that the worker leaves in its group. A folder takes the place of the log of the job until the end of the worker is
#: in the record. It looks without starting a process, and tells the worker at a pipe that the log is gone.
AWAY = """import glob, os, time
[record] = glob.glob("rt/jobs/*.json")
log = record[:-5] + "/events.jsonl"
def until(path, word):
    while word not in open(path).read():
        time.sleep(0.01)
open("work/ready", "w").close()
until(log, "worker_running")
os.rename(log, "kept.log")
os.mkdir(log)
open("work/go", "w").write("go\\n")
until(record, "worker_group_drain")
time.sleep(0.5)
os.rmdir(log)
os.rename("kept.log", log)
"""
WITHOUT_LOG = "mkfifo $here/go; (cd $here/.. && exec python3 away.py) > /dev/null 2>&1 < /dev/null & " \
              "until [ -e $here/ready ]; do sleep 0.01; done; init; words; read go < $here/go; result; eof\n"


#: Makes the record of the ended job again what it was before the Controller judged it.
AGAIN = """import glob, json
[path] = glob.glob("rt/jobs/*.json")
record = json.load(open(path))
print("the step said", record["status"], "| the limit is", "of the record" if "usage_limit" in record else
      "in the evidence" if "usage_limit" in record.get("reconciliation_evidence", {}) else "not told")
for key in ("reconciliation_evidence", "usage_limit", "observed_phase_after"):
    record.pop(key, None)
record["status"], record["protocol"]["reconcile"] = "COMPLETED", None
# The times are in whole seconds, and the next one is to differ.
record["updated_at"] = "2026-01-02T03:04:05Z"
open(path, "w").write(json.dumps(record, indent=2, sort_keys=True) + "\\n")
"""


def figures():
    """A worker with three tasks in the background, each of whose ends starts a turn: four results with every figure."""
    lines = [TASK.partition("init;")[0].replace("mkfifo $here/go; ", "") + "init; words"]
    known = [{"task_id": name, "task_type": "local_bash", "description": name} for name in "abc"]
    listed = lambda tasks: "tasks '" + ",".join(json.dumps(task) for task in tasks) + "'"
    for number, name in enumerate("abc", 1):
        lines += [f"""tool t_{name} Bash '{{"command":"x","run_in_background":true}}'""", listed(known[:number])]
        lines += ["say '" + json.dumps(line) + "'" for line in (
            {"type": "system", "subtype": "task_started", "session_id": "s", "task_id": name, "tool_use_id": f"t_{name}",
             "description": name, "is_backgrounded": True, "task_type": "local_bash"},
            {"type": "user", "session_id": "s", "parent_tool_use_id": None, "timestamp": "2026-01-02T03:04:06.000Z", "message": {
                "role": "user", "content": [{"type": "tool_result", "tool_use_id": f"t_{name}", "content": "running", "is_error": False}]}})]
    for index, turns in enumerate((107, 18, 11, 8)):
        if index:
            name = "abc"[index - 1]
            lines += [listed(known[index:])] + ["say '" + json.dumps(line) + "'" for line in (
                {"type": "system", "subtype": "task_updated", "session_id": "s", "task_id": name,
                 "patch": {"status": "completed", "end_time": 1}},
                {"type": "system", "subtype": "task_notification", "session_id": "s", "task_id": name, "tool_use_id": f"t_{name}",
                 "status": "completed", "summary": "x"})] + ["init; words"]
        cost = 1.5 * (index + 1)
        lines.append("say '" + json.dumps({
            "type": "result", "subtype": "success", "is_error": False, "session_id": "s", "terminal_reason": "completed",
            "stop_reason": "end_turn", "result": "done", "num_turns": turns, "permission_denials": [], "total_cost_usd": cost,
            "duration_ms": 1000 * turns, "duration_api_ms": 500 * (index + 1), "queued_turn_count": 0,
            "usage": {"input_tokens": turns, "output_tokens": 10 * turns, "cache_creation_input_tokens": 100,
                      "cache_read_input_tokens": 1000},
            "modelUsage": {"claude-test": {"inputTokens": 2 * turns, "outputTokens": 20 * turns, "cacheCreationInputTokens": 200,
                                           "cacheReadInputTokens": 2000, "costUSD": cost}},
            **({"origin": {"kind": "task-notification"}} if index else {})}) + "'")
    return "\n".join(lines) + "\neof\n"


# It waits at a pipe: a wait that looks again and again starts processes, and a scan sees one of them now and then.
WAITS = "[ $n = 1 ] && mkfifo $here/go; init; words; [ $n = 1 ] && echo $$ > $here/pid && read go < $here/go; result; eof\n"
RUNS = "[ -e work/pid ] && grep -q worker_running rt/jobs/*/events.jsonl"


def step_cases():
    case("step-again", "The step after one that left nothing to end.", {
        "after a program that is not there": {"calls": [["--claude-binary", "none", *STEP], STEP]},
        "three without progress": {"flow": NO_PROGRESS, "calls": [STEP, STEP, STEP]},
        "after a worker that left a process of its own": {
            "claude": "setsid sleep 1 > /dev/null 2>&1 & until grep -qa '^sleep' /proc/$!/cmdline; do sleep 0.05; done; turn; eof\n",
            "calls": [STEP, STEP]},
        "a folder of jobs that were given up": {"sh": "mkdir -p rt/jobs/abandoned; echo '{' > rt/jobs/abandoned/old.json", "calls": [STEP]},
        "a folder with the name of a record": {"sh": "mkdir -p rt/jobs/d.json", "calls": [STEP]},
        "a planned job of a Controller before the protocol": {
            "records": views.record("c24c1-a", "old_planned"), "calls": [STEP, ["resume", "repo"], STEP]},
    }, {"claude": WORK})
    case("step-drain", "Processes that the worker leaves in its group are waited for, and that is told.", {
        "one that ends by itself": {"claude": f"{left(3)}turn; eof\n", "calls": [STEP], "events": True},
        "the time is over meanwhile": {"claude": f"{left(300)}turn; eof\n", "flow": NO_PROGRESS, "calls": [["--timeout", "4", *STEP]]},
        # Both sides end with 120, as Python does when it cannot write what it still has for stderr at its end.
        "nobody reads what is told: the job is finished, and the command ends with 120": {"claude": f"{left(3)}turn; eof\n", "calls": [{"args": STEP, "stderr": "closed"}]},
        "a daemon that is known": {"seen": False, "files": {"30": "read -r _ < held\n"}, "sh": "mkfifo held", "claude": f"{DAEMON}turn; eof\n",
                                   "calls": [STEP, STEP]},
    })
    second = {"args": STEP, "after": "cat second; echo go > work/go; rm work/go"}
    stopped = {"args": STEP, "before": "kill -STOP $(cat work/pid)", "after": "cat second; kill -CONT $(cat work/pid); echo go > work/go; rm work/go"}
    case("step-second", "A second step while the worker of the first one runs: 45, and nothing is started.", {
        "the worker runs": {"calls": [{"args": STEP, "when": RUNS, "then": second}, {"sh": "cat second"}, STEP]},
        "the worker is stopped": {"calls": [{"args": STEP, "when": RUNS, "then": stopped}, {"sh": "cat second"}, STEP]},
    }, {"claude": WAITS})
    case("step-progress", "What the Workflow says of the state decides, not how the worker ended.", {
        "its time is over, and the Workflow sees progress": {"claude": "init; exec sleep 300\n", "calls": [["--timeout", "4", *STEP]]},
        "a class that nobody knows": {"flow": {"reconcile": [{"result": {"class": "surprise"}}]}, "calls": [STEP]},
    }, {"claude": WORK})
    case("step-waits", "A worker that waits for a task of its own: each state is in the record and in the log before the next one.", {
        "a task in the background": {"claude": TASK, "events": True, "calls": [
            {"args": STEP, "when": "grep -q WAITING rt/jobs/*.json", "then": "cp rt/jobs/*.json kept.json; echo go > work/go"}, {"sh": KEPT}]},
    })
    case("step-events", "The log of a job: what happened in order, and that it changes nothing when it cannot be written.", {
        "a finished job": {"claude": WORK},
        "a failed job": {"claude": "turn; eof; exit 3\n"},
        "it cannot be written from the first state of the worker to its end": {"claude": WITHOUT_LOG, "files": {"away.py": AWAY}},
    }, {"calls": [STEP], "events": True})
    case("step-run-record", "A record of the run that nobody can write: the job and the numbers of its events are those of any other "
         "step, and it is told once.", {
             "a file has the name of its folder": {"sh": "mkdir -p rt; echo x > rt/runs"},
         }, {"claude": WORK, "calls": [STEP], "events": True})
    bare = '{"type":"result","subtype":"success","is_error":false,"session_id":"s","terminal_reason":"completed","stop_reason":"end_turn",' \
           '"result":"done","num_turns":1,"permission_denials":[]}'
    case("step-figures", "The figures of a job whose worker told none.", {
        "a result without figures": {"claude": f"init; words; say '{bare}'; eof\n", "calls": [STEP]},
        "four results with every figure": {"claude": figures(), "calls": [STEP]},
    })
    note = {"row": "37", "action": action("functional.prepare", "planner", "/prepare-functional-review wi-1"),
            "basis": {"phase": "AWAITING_FUNCTIONAL_REVIEW"}}
    case("step-addendum", "The writer of the checklist is told the limits of the sandbox in which a tester runs.", {
        "the writer": {"flow": next_actions(note), "files": views.ACCEPTANCE},
    }, {"claude": WORK, "calls": [STEP]})


def route_cases():
    def decided(name, role, command, phase):
        return {"flow": next_actions({"action": action(name, role, f"/{command} wi-1"), "basis": {"phase": phase}}),
                "files": items(**{"wi-1": item("wi-1", phase)})}
    case("step-routes", "Each action has its role, and the route of the role is in the record and on the command line of the worker.", {
        "the review of a plan": decided("plan.review.local", "independent_reviewer", "review-plan", "AWAITING_LOCAL_PLAN_REVIEW"),
        "a plan is revised": decided("plan.apply_review", "applier", "apply-plan-review", "REVISING_PLAN"),
        "a checkpoint": decided("implementation.checkpoint", "implementer", "milestone-implement", "IMPLEMENTING"),
        "the last look of the implementer": {**decided("implementation.self_review", "self_reviewer", "milestone-implement",
                                                       "SELF_REVIEWING_IMPLEMENTATION"), "sh": "cd repo && " + COMMIT},
        "the review of an implementation": decided("implementation.review.local", "independent_reviewer", "review-implementation",
                                                   "AWAITING_LOCAL_IMPLEMENTATION_REVIEW"),
        "an implementation is revised": decided("implementation.apply_review", "applier", "apply-implementation-review",
                                                "APPLYING_REVIEW_FEEDBACK"),
    }, {"claude": WORK, "calls": [STEP]})
    review = decided("plan.review.local", "independent_reviewer", "review-plan", "AWAITING_LOCAL_PLAN_REVIEW")
    routes = {"schema_version": 1, "default": {"effort": "max"}, "roles": {"review-plan": {"model": "claude-sonnet-5-5"}}}
    harness = {"schema_version": 1, "roles": {"review-plan": {"harness": "claude-code"}}}
    given = ["--routing-config", "routes.json"]
    case("step-route-sources", "Where the model, the effort and the harness of a route come from: the level that wins is named.", {
        "options": {**review, "calls": [
            ["--role-model", "review-plan=claude-sonnet-5-5", "--effort", "low", *STEP],
            ["--model", "claude-sonnet-5-5", "--role-effort", "review-plan=high", *STEP]]},
        "a file": {**review, "files": {**review["files"], "routes.json": routes}, "calls": [
            [*given, *STEP], [*given, "--role-model", "apply-plan-review=claude-opus-5-5", *STEP]]},
        "a file with a harness": {**review, "files": {**review["files"], "routes.json": harness}, "calls": [[*given, *STEP]]},
    }, {"claude": WORK})


def checkpoint_cases():
    state = "docs/ai-workflow/WORKFLOW_STATE.json"
    work = {"row": "20", "action": action("implementation.checkpoint", "implementer", "/milestone-implement wi-1"),
            "basis": {"phase": "IMPLEMENTING"}}
    done = f"sed -i s/PENDING/COMPLETE/ {state}; "
    case("step-checkpoint", "A checkpoint that the worker completed counts when it is committed.", {
        "completed in the files only": {"claude": done + WORK},
        "completed and committed": {"claude": done + COMMIT + WORK},
        "nothing is completed": {"claude": WORK},
        "completed in the files only, and the Workflow sees no progress": {"claude": done + WORK, "flow": {**next_actions(work), **NO_PROGRESS}},
    }, {"flow": next_actions(work), "calls": [STEP],
        "files": items(**{"wi-1": item("wi-1", "IMPLEMENTING", checkpoints={"CP1": {"status": "PENDING"}})})})


#: Writes the digest of a changed script into the installation record, as an update of the Workflow does.
RECORDED = """import hashlib, json, pathlib
root, name = pathlib.Path("."), "scripts/workflow_protocol.py"
path = root / ".workflow-manager/installation.json"
record = json.loads(path.read_text())
record["managed"][name]["sha256"] = hashlib.sha256((root / name).read_bytes()).hexdigest()
path.write_text(json.dumps(record))"""


def release_cases():
    other = "scripts/workflow_state.py"
    two = {**installation(managed={views.SCRIPT: {"sha256": "$digest"}, other: {"sha256": hashlib.sha256(b"# state\n").hexdigest()}})}
    case("release-moves", "The worker changes the scripts of the Workflow while it runs.", {
        "the script of the protocol": {"claude": "echo '#' >> scripts/workflow_protocol.py; turn; eof\n"},
        "and the worker fails": {"claude": "echo '#' >> scripts/workflow_protocol.py; turn; eof; exit 3\n"},
        "a script that is not the Workflow's": {"claude": "echo x > scripts/extra.py; turn; eof\n"},
        "another script of the Workflow": {"files": {"repo/" + other: "# state\n", **two},
                                           "claude": f"echo '#' >> {other}; turn; eof\n"},
        "the next step takes the scripts as they are then": {"claude": f"if [ $n = 1 ]; then echo '#' >> scripts/workflow_protocol.py; python3 -c '{RECORDED}'; fi; turn; eof\n",
                                                             "calls": [STEP, STEP]},
    }, {"calls": [STEP]})


#: `native.py BODY [record]` writes the native executable of the Workflow, and with `record` its digest into the installation.
NATIVE = """import hashlib, json, os, sys
body = ("#!/bin/sh\\necho " + sys.argv[1] + ' "$@"\\n').encode()
with open("repo/scripts/workflow.new", "wb") as file:
    file.write(body)
os.chmod("repo/scripts/workflow.new", 0o755)
os.rename("repo/scripts/workflow.new", "repo/scripts/workflow")
if sys.argv[2:] == ["record"]:
    path = "repo/.workflow-manager/installation.json"
    record = json.load(open(path))
    record["managed"]["scripts/workflow"] = {"sha256": hashlib.sha256(body).hexdigest(), "executable": True}
    with open(path + ".new", "w") as file:
        json.dump(record, file)
    os.rename(path + ".new", path)
"""


def native_cases():
    made = "python3 native.py native record && git -C repo add -A && git -C repo commit -q -m native"
    # The Workflow is asked `describe` when the target is admitted, and again under the lock: the file changes at the second time.
    def after(script):
        return {"describe": [{}, {"sh": script}]}
    unwell = made + " && printf '#!/bin/sh\\necho $1 is not well; exit 3\\n' > bin/workflow-manager"
    left = {**views.record("c24c1-a", protocol__script_sha256={views.SCRIPT: "$digest", "scripts/workflow": "00"}),
            **views.record("c24c1-b", "completed", protocol__script_sha256={views.SCRIPT: "$digest", "scripts/workflow": "00"})}
    case("native-executable", "The native executable of the Workflow is one of the files that a job is decided under.", {
        "a step": {"sh": made, "calls": [STEP]},
        "it is edited after the target was admitted": {"sh": made, "flow": after("python3 native.py edited"), "calls": [STEP]},
        "it is replaced with its record after the target was admitted": {
            "sh": made, "flow": after("python3 native.py coherent record"), "calls": [STEP]},
        "jobs that were decided under another one": {"sh": made, "records": left, "calls": [["resume", "repo"]]},
        "the same, and the installation is not well": {"sh": unwell, "records": left, "calls": [["resume", "repo"]]},
    }, {"claude": WORK, "files": {"native.py": NATIVE}})


#: A commit of the worker, which has no name of its own: Git would tell the name of the user and of the machine.
COMMIT = "GIT_AUTHOR_DATE=2026-01-01T00:00:00Z GIT_COMMITTER_DATE=2026-01-01T00:00:00Z git -c user.name=t -c user.email=t@invalid " \
         "commit -q -a -m work; "


def limit_cases():
    limit = f"init; window five_hour rejected {FAR} 1.0; result ',\"is_error\":true,\"result\":\"limit\",\"api_error_status\":429'; eof; exit 1\n"
    unmerged = "cd repo && blob=$(git rev-parse HEAD:src.txt) && printf '0 0000000000000000000000000000000000000000\\tsrc.txt\\n" \
               "100644 %s 1\\tsrc.txt\\n100644 %s 2\\tsrc.txt\\n' $blob $blob | git update-index --index-info"
    again = "blob=$(echo other | git hash-object -w --stdin); printf '0 0000000000000000000000000000000000000000\\tsrc.txt\\n" \
            "100644 %s 1\\tsrc.txt\\n100644 %s 2\\tsrc.txt\\n' $blob $blob | git update-index --index-info; "
    case("limit-moves", "A worker that met the usage limit: what it changed decides between a job to repeat and a failed one.", {
        "a file that Git does not know": {"claude": "echo x > scratch.txt; " + limit},
        "a file of the repository": {"claude": "echo more >> src.txt; " + limit},
        "a commit": {"claude": "echo more >> src.txt; " + COMMIT + limit},
        "a change from before, left alone": {"sh": "echo before >> repo/src.txt", "claude": limit, "calls": [{"args": STEP, "stale": True}]},
        "a change from before, changed again": {"sh": "echo before >> repo/src.txt", "claude": "echo more >> src.txt; " + limit,
                                                "calls": [{"args": STEP, "stale": True}]},
        "only the index": {"sh": "cd repo && echo a >> src.txt && git add src.txt && echo b >> src.txt", "claude": "git add src.txt; " + limit,
                           "calls": [{"args": STEP, "stale": True}]},
        "only the mode": {"sh": "cd repo && echo a >> src.txt && chmod 755 src.txt", "claude": "chmod 644 src.txt; " + limit,
                          "calls": [{"args": STEP, "stale": True}]},
        # The two end alike: a file with a conflict cannot be compared, so whether its sides changed is not asked.
        "a conflict, and other sides after it": {"sh": unmerged, "claude": again + limit, "calls": [{"args": STEP, "stale": True}]},
        "a conflict, left alone": {"sh": unmerged, "claude": limit, "calls": [{"args": STEP, "stale": True}]},
        "the Workflow sees progress": {"claude": limit, "flow": {"reconcile": [{"result": {}}]}},
        "a worker that ends well all the same": {"claude": f"init; window five_hour rejected {FAR} 1.0; words; result; eof\n"},
    }, {"flow": NO_PROGRESS, "calls": [STEP]})
    case("limit-stopped", "A worker that names the usage limit and does not end: its time is over, which is no end at the limit.", {
        "its time is over": {"claude": limit.partition("eof;")[0] + "exec sleep 300\n"},
    }, {"flow": NO_PROGRESS, "calls": [["--timeout", "4", *STEP]]})
    again = {"sh": "python3 again.py"}
    case("limit-resumed", "The same jobs as a Controller finds them that comes after the end of the worker: `resume` decides as the "
         "step did.", {
             "nothing changed": {"claude": limit, "calls": [STEP, again, ["resume", "repo"]]},
             "only the index": {
                 "sh": "cd repo && echo a >> src.txt && git add src.txt && echo b >> src.txt", "claude": "git add src.txt; " + limit,
                 "calls": [{"args": STEP, "stale": True}, again, ["resume", "repo"]]},
             "only the mode": {
                 "sh": "cd repo && echo a >> src.txt && chmod 755 src.txt", "claude": "chmod 644 src.txt; " + limit,
                 "calls": [{"args": STEP, "stale": True}, again, ["resume", "repo"]]},
         }, {"flow": NO_PROGRESS, "files": {"again.py": AGAIN}})


    def staged(stages, version):
        """A script that makes `src.txt` a conflict with these sides; `version` is in the text of each."""
        lines = "".join(f"printf '100644 %s {number}\\tsrc.txt\\n' $(echo side {number} of {version} | git hash-object -w --stdin); " for number in stages)
        return "{ printf '0 0000000000000000000000000000000000000000\\tsrc.txt\\n'; " + lines + "} | git update-index --index-info; "
    stale = [{"args": STEP, "stale": True}, {"sh": "python3 again.py"}, ["resume", "repo"], {"sh": "git -C repo status --porcelain src.txt"}]
    case("limit-conflicts", "A worker that changed the sides of a conflict and met the usage limit: a failed job for each kind of conflict, "
         "in the step and in a `resume` after it.", {
             f"the status {status}": {"sh": "cd repo && " + staged(stages, "before"), "claude": staged(stages, "after") + limit, "calls": stale}
             for status, stages in {"DD": (1,), "AU": (2,), "UD": (1, 2), "UA": (3,), "DU": (1, 3), "AA": (2, 3), "UU": (1, 2, 3)}.items()},
         {"flow": NO_PROGRESS, "files": {"again.py": AGAIN}})


def rollout(number, percent, helper=None):
    """A session of Codex as its program writes it; `helper` is the session that started this one as a sub-agent."""
    at = f"2026-10-15T08:00:0{number}Z"
    source = {"subagent": {"thread_spawn": {"parent_thread_id": helper, "depth": 1}}} if helper else "exec"
    limits = {"primary": {"used_percent": percent, "window_minutes": 300, "resets_at": 1900000000},
              "secondary": {"used_percent": 3.0, "window_minutes": 10080, "resets_at": 1900500000}}
    lines = [{"timestamp": at, "type": "session_meta", "payload": {"id": f"t{number}", "source": source, "originator": "codex_exec"}},
             {"timestamp": at, "type": "event_msg", "payload": {"type": "token_count", "rate_limits": limits, "info": {
                 "total_token_usage": {"input_tokens": 43000, "output_tokens": 234, "total_tokens": 43234}}}},
             {"timestamp": at, "type": "event_msg", "payload": {"type": "task_complete", "last_agent_message": None}}]
    return f"rollout {number} '" + "\n".join(json.dumps(line) for line in lines) + "'\n"


def review_cases():
    """The cases of `job_external_wrappers.py`, whose program of Codex writes the sessions of a run."""
    name = "c24c1-review-subagents"
    spec = json.loads((CASES / "c21j-review-codex/case.json").read_text("utf-8"))
    spec.update(id=name, note="A reviewer of Codex that started a sub-agent: its tokens are in the record, however the review ends.")
    helped = rollout(1, 14.0) + rollout(2, 15.0, "t1")
    again = rollout(3, 16.0) + rollout(4, 17.0, "t3")
    runs = {
        "it approves": {"files": {"bin/run": helped + "verdict APPROVE\n"}},
        "an exact verdict only after the retry, and a sub-agent in each run": {"files": {
            "bin/run.1": helped + "verdict APPROVE '/Reviewed bundle ID/d'\n", "bin/run.2": again + "verdict APPROVE\n"}},
        "the program fails": {"files": {"bin/run": helped + "exit 3\n"}},
        "no verdict": {"files": {"bin/run": helped}},
        "the retry is refused": {"files": {"bin/run": helped + "verdict APPROVE '/Reviewed bundle ID/d'\necho 'x = 1' > $here/../etc/config.toml\n"}},
        "a Ctrl-C at the state after the run": {"files": {"bin/run": helped + "verdict APPROVE\n"}, "given": {"ctrl_c": True},
                                                "flow": {"next-action": [{}, {}, {"sh": "kill -INT $1; sleep 30"}]}},
    }
    scene = {"common": {"given": {"job_id": name, "watch": True}}, "runs": [{"note": note, **run} for note, run in runs.items()]}
    FOUND[name] = spec, scene

    name = "c24c1-review-changes"
    path, head = "repo/docs/CHANGES_SINCE_REVIEW.md", f"review_content_id: {'d' * 64}\n\n## MANUAL_EXTERNAL_PLAN_REVIEW\n\n"
    FOUND[name] = {**spec, "id": name, "note": "The file of what changed is named to the reviewer only when it is of this bundle and says "
                   "something of the round before."}, {
        "common": {"given": {"job_id": name, "watch": True}, "files": {"bin/run": "verdict APPROVE\n"}}, "runs": [
            {"note": note, "files": {"bin/run": "verdict APPROVE\n", path: text}, "look": "cat bin/prompt.1"} for note, text in {
                "a change is told": head + "- a change\n",
                "there was no round before": head + "not available (no previous round): review the whole bundle.\n",
                "it is of another bundle": head.replace("d" * 64, "e" * 64) + "- a change\n",
                "it has no section for this review": head.replace("MANUAL_EXTERNAL", "LOCAL_MODEL") + "- a change\n"}.items()]}

    name = "c24c1-review-state-lost"
    common = json.loads((CASES / "c21j-review-claude/input/scene.json").read_text("utf-8"))["common"]
    common["given"].update(job_id=name, watch=True)
    unasked = {"error": {"code": "state_unreadable", "message": "no state", "retryable": False, "native": None}}
    spec = {**spec, "id": name, "note": "A reviewer of Claude whose verdict cannot be given on: its figures are in the failed record."}
    FOUND[name] = spec, {"common": common, "runs": [
        {"note": "the state cannot be asked after the run", "flow": {"next-action": [{}, {}, unasked, {}]}}]}


#: The process that a worker leaves in its group. It puts a pipe in the place of the log of the job, so that the Controller waits
#: at the event of the detach until somebody reads it, and tries meanwhile whether the lock of the supervisor is free. Another
#: event of the supervision can come before that: any process of the machine that `/proc` cannot show for a moment makes one.
#: So when the detach is far too late, a waiting event goes into the log that was moved away.
HOLDS = """import fcntl, glob, json, os, select, time
[record] = glob.glob("../rt/jobs/*.json")
log, lock = record[:-5] + "/events.jsonl", record[:-5] + "/supervisor.lock"
def until(true):
    end = time.monotonic() + 30
    while not true():
        assert time.monotonic() < end
        time.sleep(0.01)
def is_free():
    file = os.open(lock, os.O_RDONLY)
    try:
        fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        return False
    finally:
        os.close(file)
    return True
def told(line):
    print(line, file=open("../work/told", "a"))
def detached():
    global late
    if "drain_detached_at" in json.load(open(record)):
        return True
    if time.monotonic() > late:
        # Without a writer this opens and reads nothing.
        pipe = os.open(log, os.O_RDONLY | os.O_NONBLOCK)
        if select.select([pipe], [], [], 0.5)[0]:
            with open("../kept.log", "ab") as kept:
                kept.write(os.read(pipe, 65536))
        os.close(pipe)
        late = time.monotonic() + 1
    return False
open("../work/ready", "w").close()
until(lambda: "worker_draining" in open(log).read())
os.rename(log, "../kept.log")
os.mkfifo(log, 0o600)
late = time.monotonic() + 15
until(detached)
time.sleep(0.5)
job = json.load(open(record))
told(f"the record says {job['status']}, {job['worker_state']['state']}; the lock of the supervisor is free: {is_free()}")
with open(log) as pipe, open("../kept.log", "a") as kept:
    line = pipe.readline()
    kept.write(line)
os.rename("../kept.log", log)
told(f"then the event {json.loads(line)['event']}")
until(is_free)
told("then it is free")
until(lambda: os.path.exists("../work/go"))
"""


def detach_cases():
    """A case of `job_step_wrappers.py`, where a step can be told after how long it leaves such a job."""
    name = "c24c1-step-detach"
    spec = json.loads((CASES / "c21m-step-detach/case.json").read_text("utf-8"))
    spec.update(id=name, note="A step that leaves a job whose processes do not end: it gives the lock of the supervisor back only after the event.")
    told = "n=0; until grep -q 'then it is free' work/told || [ $n -ge 3000 ]; do n=$((n + 1)); sleep 0.01; done; cat work/told"
    FOUND[name] = spec, {"common": {}, "runs": [{
        "note": "the lock while the event is written", "asks": "checkpoint", "files": {"work/watch.py": HOLDS},
        "claude": "python3 $here/watch.py > $here/problem 2>&1 < /dev/null & until [ -e $here/ready ]; do pause; done; turn; eof\n",
        "given": {"drain_detach_seconds": 3, "calls": [
            ["step"], ["sh", told], ["step"], ["sh", "touch work/go; cat work/problem"], ["resume"]]}}]}


def gate_cases():
    """What one step writes down of a gate, and what the hub of the user is told from that record (`cli_lifecycle_wrappers.py`)."""
    def lifecycle(label, note, runs, common):
        case(label, note, runs, common)
        spec, _scene = FOUND[f"c24c1-{label}"]
        spec["argv"] = json.loads(json.dumps(spec["argv"]).replace("cli_job_wrappers", "cli_lifecycle_wrappers"))

    phase = "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"
    built = {**views.EXTERNAL, "row": "28", "action": action("implementation.review.external", "external"),
             "satisfied_by": "implementation_review_verdict", "basis": {"phase": phase},
             "snapshot": {"phase": phase, "review_round": {"implementation_local": 1, "implementation_external": 1}}}
    building = items(**{"wi-1": item("wi-1", phase, current_bundle_id="b" * 64)})

    def block(row, before):
        return {"basis": before["basis"], "snapshot": before["snapshot"], "row": row, "disposition": "human_gate", "action": action("review.resolve_block", "user", "/resolve-review-block wi-1", True),
                "reason": {"code": "review_blocked", "text": "the review has the verdict BLOCK"}, "satisfied_by": None}
    stopped = {"row": "22", "disposition": "blocked", "action": None, "satisfied_by": None,
               "reason": {"code": "plan_not_approved", "text": "the plan is not approved"}}
    hub = {"notifications": {"attempts": 1, "retry_seconds": 1, "timeout_seconds": 2}}
    codex = {"home/.config/workflow-controller/settings.json": {**hub, "reviewer": {"harness": "codex"}}}
    ours = {"home/.config/workflow-controller/settings.json": hub}
    capped = ["step", "--review-external-round-cap", "1", "repo"]
    lifecycle("notices-reviews", "What the user is told of the gate that a step wrote down: a review that is waited for is no question to "
              "the user, a verdict that blocks and a stop of the Controller itself at the same gate are, and a blocked item is a blocker.", {
                  "the review of a plan, and then it blocks": {"flow": next_actions(views.EXTERNAL, block("11", views.EXTERNAL)), "calls": [STEP, STEP]},
                  "the review of an implementation, and then it blocks": {
                      "flow": next_actions(built, block("25", built)), "files": {**building, **ours}, "calls": [STEP, STEP]},
                  "the item is blocked": {"flow": next_actions(stopped)},
                  "no reviewer of the asked mode": {"files": {**views.AWAITING, **ours}, "calls": [["step", "--review-mode", "cross-model", "repo"]]},
                  "over the cap, for a plan": {"files": {**views.AWAITING, **codex}, "calls": [capped]},
                  "over the cap, for an implementation": {"flow": next_actions(built), "files": {**building, **codex}, "calls": [capped]},
              }, {"claude": "exit 0\n", "hub": True, "flow": next_actions(views.EXTERNAL), "files": {**views.AWAITING, **ours}, "calls": [STEP]})

    commit = {"sh": "cd repo && git add -A && git commit -q -m Checklist"}
    list_ = {"repo/docs/ACTIVE_MILESTONE.md": views.CHECKLIST, "repo/README.md": "hello\n"}

    def tested(number, **block):
        return {f"rt/jobs/c24c1-{number}.json": {
            "schema_version": 2, "kind": "functional_test", "job_id": f"c24c1-{number}", "target_repo": "$root/repo", "work_item_id": "wi-1",
            "created_at": f"2026-01-01T00:00:0{number}Z", "status": "FINISHED",
            "functional": {"launched": True, "head": "0" * 40, "checklist_blob": "1" * 40, "outcome": "findings", **block}}}
    here = {"sh": "cd repo && NOW=$(git rev-parse HEAD) LIST=$(git rev-parse HEAD:docs/ACTIVE_MILESTONE.md) && "
                  "sed -i \"s/HEAD/$NOW/; s/BLOB/$LIST/\" ../rt/jobs/c24c1-1.json"}
    see = [["explain", "repo"], STEP]
    case("explain-then-step", "Where the next step stops before a functional test, `explain` names the same stop before it, and the step "
         "starts nothing.", {
             "no flow is recognised": {"files": {"repo/docs/ACTIVE_MILESTONE.md": "# M\n\n## Functional review checklist\n\nNo flows.\n"}},
             "the bound of its rounds": {"files": {**tested(1), **tested(2), **tested(3)}},
             "every flow was recorded at this commit": {
                 "files": tested(1, head="HEAD", checklist_blob="BLOB", outcome="recorded", all_recorded=True), "calls": [commit, here, *see]},
         }, {"claude": "exit 0\n", "flow": next_actions(views.FUNCTIONAL), "files": {**views.ACCEPTANCE, **list_}, "calls": [commit, *see]})
    older = {"target_workflow_version": "2.11.0", "protocol__workflow_release": "2.11.0"}
    case("release-between", "A job that a step of another release of the Workflow left: the first step after the change is refused and "
         "leaves it as it is, `resume` ends it as failed for that reason, and the step after that has the release of now.", {
             "a job whose worker has ended": {"records": views.record("c24c1-a", "completed", **older)},
             "a job that was started": {"records": views.record("c24c1-a", **older)},
         }, {"claude": WORK, "calls": [STEP, ["resume", "repo"], STEP]})


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    for build in (step_cases, route_cases, checkpoint_cases, release_cases, native_cases, limit_cases, review_cases, detach_cases, gate_cases):
        build()
    wanted = {}
    for name, (spec, scene) in FOUND.items():
        wanted[CASES / name / "case.json"] = json.dumps(spec, indent=2, ensure_ascii=False) + "\n"
        wanted[CASES / name / "input/scene.json"] = views.scene_text(scene)
    known = {path.name for path in CASES.glob("c24c1-*") if (path / "input/scene.json").exists()} - EXTRA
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


#: Cases of this slice that another generator makes.
EXTRA = set()

if __name__ == "__main__":
    sys.exit(main())
