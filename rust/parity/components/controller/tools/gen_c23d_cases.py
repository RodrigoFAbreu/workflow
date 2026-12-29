#!/usr/bin/env python3
"""Write the c23d-* cases: `step` and `run`, as whole commands with a worker.

    gen_c23d_cases.py           write every case.json and input/scene.json
    gen_c23d_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. `adapters/cli_step_wrappers.py` makes the scenes and
says what a run holds; the answers of the Workflow and the records are those of `gen_c23b_cases.py`.
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "adapters"))
import gen_c23b_cases as views
from gen_c23b_cases import (
    ACCEPTANCE, AWAITING, CASES, ENDED, EXTERNAL, FIRST, LIFECYCLE, NOTHING, OLD, PYTHON, RUNNING, RUST, WORKER, action, answer, both,
    ended, installation, item, items, record, refusals, settings)

from job_external_wrappers import MANIFEST, RESERVATION, USAGE

START = ["{PYTHON}", "{COMPONENT}/adapters/cli_step_wrappers.py", "scene.json"]
#: Python with the time of the usage budget from a folder, when a call names one.
CLOCK = ["--pythonpath", "{ORACLE}", "--", "{PYTHON}", "-s", "-S", "-B", "-P", "{COMPONENT}/adapters/cli_usage_clock.py"]
FOUND = {}


#: Slow cases: each gets a limit of its own (`../test_limits.py`).
LIMITED = frozenset((
    "branches-wait", "budget-run", "budget-step", "external", "limit", "options", "routing-config", "run-ends",
    "run-pause-file", "run-refused", "settings", "step-ends", "step-names", "step-pending", "step-refused",
    "step-stops",
))


def case(label, note, runs, common=None, defect=None, python=PYTHON):
    name = f"c23d-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True,
            "argv": {"python": [*START, *python], "rust": [*START, *RUST]}}
    if defect:
        spec["defect"] = defect
    if label in LIMITED:
        spec["timeout"] = 300
    text = json.dumps({"common": common or {}, "runs": [{"note": note, **run} for note, run in runs.items()]})
    FOUND[name] = spec, json.loads(text.replace("c23b-", "c23d-"))


WORK = "turn; eof\n"
#: A worker that stops at once, if one is started.
NONE = "exit 0\n"
STEP, RUN = ["step", "repo"], ["run", "repo"]
NO_PROGRESS = {"reconcile": [{"result": NOTHING}]}
GATE = {"disposition": "human_gate", "action": action("plan.approve", "user", "/approve-review plan wi-1", True),
        "reason": {"code": "plan_needed", "remedy": "read the plan", "text": "a person approves"}, "satisfied_by": "approval"}
DONE = {"row": "40", "disposition": "complete", "action": None, "reason": {"code": "milestone_complete", "text": "it is done"}}
#: An action that is no command for a worker.
OTHER = {"action": action("plan.author", "cook", "/milestone-plan wi-1")}


def next_actions(*found):
    """The answers of `next-action`, one after the other; the last one stays."""
    return {"next-action": [{"result": result} for result in found]}


def then(last, steps=1):
    """`steps` jobs of the planner, for each of which the Workflow is asked three times, and then `last`."""
    return next_actions(*[{}] * (3 * steps), last)


def refused(command):
    found = refusals(command)
    name = "a manager by its name"
    return {**found, name: {**found[name], "claude": WORK, "flow": then(DONE)}}


#: The Workflow says that its answer is of another state than now.
STALE = {"error": {"code": "stale_decision", "message": "moved on", "retryable": False, "native": None}}
#: A program that runs until the Controller waits for the last processes of the job. It starts none itself.
LEFT = """printf '%s\\n' 'import glob, time' 'for _ in range(600):' \\
    '    if any("\\"DRAINING\\"" in open(name).read() for name in glob.glob("../rt/jobs/*.json")): break' \\
    '    time.sleep(0.05)' > "$here/left.py"
turn; eof
setsid python3 "$here/left.py" > /dev/null 2>&1 < /dev/null &
until read -r what < /proc/$!/comm && [ "$what" = python3 ]; do :; done
"""


# -------------------------------------------------------------------- one step

def step_cases():
    see = both("step", "repo")
    case("step-ends", "Each end of the job of a step, and its exit code.", {
        "it finishes": {},
        "no progress": {"flow": NO_PROGRESS},
        "it fails": {"claude": "turn; eof; echo no >&2; exit 3\n", "flow": NO_PROGRESS},
        "it says nothing": {"claude": NONE, "flow": NO_PROGRESS},
        "the state is not valid": {"flow": {"reconcile": [{"result": {"class": "invalid", "invalid_reasons": [
            {"code": "bundle_missing", "text": "there is no bundle"}]}}]}},
        "it was asked for a permission": {"claude": "init; words; result ',\"permission_denials\":[{\"tool_name\":\"Bash\"}]'; eof\n",
                                          "flow": NO_PROGRESS},
    }, {"claude": WORK, "calls": see})
    case("step-stops", "What the Workflow can answer that starts no worker.", {
        "a person decides": {"flow": next_actions(GATE)},
        "blocked": {"flow": next_actions({"disposition": "blocked", "action": None, "reason": {
            "code": "phase_not_legal", "text": "not legal here", "remedy": "amend the plan"}})},
        "complete": {"flow": next_actions(DONE)},
        "an unknown disposition": {"flow": next_actions({"disposition": "later"})},
        "an unknown action": {"flow": next_actions({"action": action("plan.later", invocation="/x")})},
        "an action of a person": {"flow": next_actions({"action": action("plan.author", invocation="/milestone-plan wi-1", user_only=True)})},
        "another role": {"flow": next_actions(OTHER)},
        "an external review": {"flow": next_actions(EXTERNAL), "files": AWAITING},
        "a check fails": {"flow": {"verify": [{"result": {"healthy": False, "checks": [
            {"id": "state_valid", "status": "fail", "detail": "no registry"}]}}]}},
        "the Workflow refuses": {"flow": {"next-action": [{"error": {
            "code": "invalid_state", "message": "the state is odd", "retryable": False, "native": None}}]}},
        "no JSON": {"flow": {"next-action": [{"raw": "words\n", "exit": 0}]}},
        "two jobs without progress": {"records": {**ended("c23d-a", 1), **ended("c23d-b", 2)}},
    }, {"claude": NONE, "calls": see})
    case("step-stale", "The Workflow decides otherwise before the worker starts.", {
        "it moved once": {"flow": {"next-action": [{"result": {}}, STALE, {"result": {"basis": {"state_identity": "sha256:bb"}}}]}},
        "it moved at the last look": {"flow": {"next-action": [{"result": {}}, {"result": {}}, STALE]}},
        "another action at the last look": {"flow": next_actions({}, {}, GATE)},
        "it never stays": {"flow": {"next-action": [
            answer for n in range(3) for answer in ({"result": {"basis": {"state_identity": f"sha256:{n:02}"}}}, STALE)]}},
    }, {"claude": WORK, "calls": [STEP]})
    case("step-refused", "What stops `step` before it decides. Without a target there is no record of the run.", refused("step"),
         {"claude": NONE})
    case("step-first", "The first milestone of a repository.", {
        "no item": {}, "a worker that fails": {"claude": "exit 7\n", "flow": {**FIRST, **NO_PROGRESS}},
    }, {"claude": WORK, "files": items(), "flow": FIRST, "calls": [STEP]})
    pending = {**record("c23d-a", "planned"), **record("c23d-b"), **record("c23d-c", "completed"), **record("c23d-d", "finished"),
               **record("c23d-g", "planned", target_repo="$root/other")}
    case("step-pending", "Open jobs stop a step until `resume` ends them, all at once.", {
        "one": {"records": record("c23d-a"), "calls": [*see, ["resume", "repo"], STEP]},
        "explain tells it until then": {"records": record("c23d-a"), "calls": [
            ["explain", "repo"], STEP, ["resume", "repo"], *both("explain", "repo")]},
        "several": {"records": pending, "calls": [STEP, RUN, ["resume", "repo"], STEP]},
        "several, in the other order": {"records": pending, "calls": [["--json", "resume", "repo"], ["--json", *STEP]]},
        "a file that is no record": {"files": {"rt/jobs/c23d-x.json": "{not json"}, "calls": [
            STEP, ["resume", "--abandon", "c23d-x", "repo"], STEP]},
        "an unknown status": {"records": record("c23d-a", status="ODD"), "calls": [STEP]},
        "a newer Controller": {"records": record("c23d-a", controller_generation=9), "calls": [STEP]},
        "of another target": {"records": record("c23d-a", target_repo="$root/other"), "calls": [STEP]},
    }, {"claude": WORK})
    case("step-held", "Something else has the target: 45 for its lock, and 20 for a job that has not ended.", {
        "the lock is held": {"processes": {"h": LIFECYCLE}, "calls": [*see, RUN]},
        "a worker runs": {**WORKER, "records": record("c23d-a", **RUNNING), "calls": [*see, RUN, ["resume", "repo"]]},
        "a tool still runs": {"processes": {"w": {"sh": "sleep 0.05; echo ready; exec sleep 300"}, "t": {"tag": "$tag-t"}}, "records": record(
            "c23d-a", "completed", **ENDED, ownership_tag="$tag-t"), "calls": [STEP]},
    }, {"claude": NONE})
    case("step-output", "Outputs that nobody reads. The record is written all the same.", {
        "stdout": {"calls": [{"args": STEP, "stdout": "closed"}, {"args": ["--json", *STEP], "stdout": "full"}]},
    }, {"claude": WORK})
    case("step-runtime-root", "Where the records go.", {
        "from the environment": {"calls": [
            {"args": STEP, "runtime_dir": False, "env": {"WORKFLOW_CONTROLLER_HOME": "$root/rt"}}]},
        "no folder yet": {"sh": "rm -rf rt", "calls": [STEP, ["status"]]},
        "a file": {"sh": "rm -rf rt; echo x > rt", "calls": [STEP]},
        "in the repository": {"calls": [{"args": ["--runtime-dir", "$root/repo/rt", *STEP], "runtime_dir": False}, {"sh": "ls repo"}]},
    }, {"claude": WORK})
    case("step-names", "The record has the root of the repository, however it was named.", {
        "a folder below": {"calls": [["step", "repo/docs"], ["run", "--max-steps", "1", "./repo/"]]},
        "a link": {"sh": "ln -s repo link", "calls": [["step", "link"]]},
        "with the display": {"clock": True, "sh": "ln -s repo link", "calls": [
            [*words, name] for name in ("repo/docs", "link") for words in (["step", "--follow"], ["run", "--max-steps", "1", "--follow"])]},
        "no name: the current folder is not taken": {"calls": [{"args": ["step"], "cwd": "repo"}]},
        "a work item": {"files": items(**{"wi-1": item("wi-1"), "wi-2": item("wi-2")}), "calls": [STEP, ["--work-item", "wi-1", "step", "repo"]]},
    }, {"claude": WORK})
    case("step-logs", "A log that nobody can write changes nothing of the step, and is told once.", {
        "the runs": {"sh": "mkdir -p rt; echo x > rt/runs"},
        "the outbox": {"sh": "mkdir -p rt/runs; echo x > rt/usage-events.jsonl; chmod 0400 rt/usage-events.jsonl"},
    }, {"claude": WORK, "calls": [STEP]})
    case("step-left-process", "A process that the worker leaves in a session of its own.", {
        "it ends": {"claude": LEFT},
        # The Controller waits for it and is its parent when it ends. The next worker looks for what is left of it.
        "a run goes on without it": {"claude": "if [ $n = 1 ]; then\n" + LEFT + """echo $! > "$here/left"
else
    read left < "$here/left"; i=0
    while [ -e /proc/$left ] && [ $i -lt 500 ]; do i=$((i + 1)); pause; done
    if [ -e /proc/$left ]; then echo "it is still there" >> "$here/log"; else echo "it is gone" >> "$here/log"; fi
    turn; eof
fi
""", "calls": [["run", "--max-steps", "2", "repo"]]},
    }, {"calls": [STEP]})


# --------------------------------------------------------------------- options

def option_cases():
    model = ["--model", "claude-sonnet-5-5", "--effort", "low"]
    case("options", "What the options change of the worker.", {
        "a model": {"calls": [[*model, *STEP], [*model, "run", "--max-steps", "1", "repo"]]},
        "one role": {"calls": [["--role-model", "milestone-plan=claude-sonnet-5-5", "--role-effort", "milestone-plan=max", *STEP]]},
        "a permission mode": {"calls": [["--permission-mode", mode, *command] for mode in ("acceptEdits", "bypassPermissions")
                                        for command in (STEP, ["run", "--max-steps", "1", "repo"])]},
        "a program": {"calls": [{"sh": "mv bin/claude other"}, ["--claude-binary", "$root/other", *STEP], ["--claude-binary", "none", *STEP]]},
        "a time limit": {"claude": "init; exec sleep 300\n", "flow": NO_PROGRESS, "calls": [["--timeout", "4", *STEP]]},
    }, {"claude": WORK})
    good = {"schema_version": 1, "default": {"effort": "low"}, "roles": {"milestone-plan": {"model": "claude-sonnet-5-5"}}}
    bad = {"no JSON": "{", "another format": {"schema_version": 2}, "an unknown role": {"schema_version": 1, "roles": {"review-everything": {}}},
           "an unknown key": {"schema_version": 1, "default": {"single_agent": False}}}
    given = ["--routing-config", "routes.json"]
    case("routing-config", "A file with routes is read once, before a job is planned.", {
        "a good one": {"files": {"routes.json": good}, "calls": [[*given, *STEP], [*given, "--role-effort", "milestone-plan=high", *STEP]]},
        **{name: {"files": {"routes.json": text}, "calls": [[*given, *STEP], [*given, *RUN]]} for name, text in bad.items()},
        "none": {"calls": [[*given, *STEP], [*given, *RUN]]},
        "a model of nobody": {"calls": [["--model", "nonsense", *STEP], ["--model", "nonsense", *RUN]]},
    }, {"claude": WORK})
    codex = ["--role-harness", "review-plan=codex", "--role-effort", "review-plan=high", "--role-model"]
    listed = "#!/bin/sh\necho \"$*\" >> $root/asked\necho '{\"models\": [{\"slug\": \"gpt-6.1-terra\", \"visibility\": \"list\", " \
             "\"supported_reasoning_levels\": [{\"effort\": \"high\"}]}]}'\n"
    case("model-lookup", "Codex is asked for its models when a route names one that the Controller does not know.", {
        "codex fails": {"calls": [[*codex, "review-plan=gpt-6.1-terra", *STEP], [*codex, "review-plan=gpt-6.1-terra", *RUN]]},
        "codex knows it": {"files": {"bin/codex": listed}, "calls": [
            [*codex, "review-plan=gpt-6.1-terra", *STEP], [*codex, "review-plan=gpt-6.1-none", *STEP], {"sh": "cat asked"}]},
        "a known one": {"calls": [[*codex, "review-plan=gpt-6.1-sol", *STEP]]},
    }, {"claude": WORK})
    rows = {"worker": {"timeout_seconds": 300, "drain_detach_seconds": 120}, "run": {"max_steps": 2}, "review": {"local_round_cap": 2},
            "functional": {"automated": False}, "merge": {"auto": False}}
    file = "home/.config/workflow-controller/settings.json"
    case("settings", "The settings are in the record of the job.", {
        "of the file": {"files": settings(**rows), "calls": [STEP, RUN, {
            "sh": f"python3 -c 'import glob, hashlib, json; f = \"{file}\"; print([json.load(open(job))[\"controller_settings\"][\"sha256\"] "
                  "== hashlib.sha256(open(f, \"rb\").read()).hexdigest() for job in glob.glob(\"rt/jobs/*.json\")])'"}]},
        "options win": {"files": settings(**rows), "calls": [["--timeout", "70", "step", "--review-round-cap", "9", "repo"],
                                                             ["run", "--max-steps", "1", "repo"]]},
        "a round over the cap": {"files": settings(**rows), "flow": next_actions({
            "row": "9", "action": action("plan.apply_review", "applier", "/apply-plan-review wi-1"),
            "snapshot": {"review_round": {"plan_local": 2, "plan_external": 1}}}), "calls": [STEP, ["step", "--review-round-cap", "7", "repo"]]},
        "another file": {"files": {"mine.json": {"run": {"max_steps": 1}}}, "calls": [["--settings", "mine.json", *RUN]]},
        "a file that nobody can read": {"files": settings(run=7), "calls": [STEP, RUN]},
        "a number that is too small": {"files": settings(run={"max_steps": 0}), "calls": [STEP, RUN, {"sh": f"cat {file}"}]},
        "a program that no worker can be": {"files": settings(routing={"roles": {"milestone-plan": {"harness": "codex"}}}), "calls": [STEP, RUN]},
    }, {"claude": WORK})
    brief = {"reviewer": {"harness": "codex", "brief": "Only crashes."}}
    case("brief", "A brief for the reviewer from a file that the branch could have written is not used, and that is told once.", {
        "in the repository": {"files": {"repo/.git/s.json": brief}, "calls": [
            ["--settings", "repo/.git/s.json", *STEP], ["--settings", "repo/.git/s.json", "run", "--max-steps", "2", "repo"]]},
        "of the user": {"files": settings(**brief), "calls": [STEP]},
    }, {"claude": WORK})


# --------------------------------------------------------------------- the run

def run_cases():
    two = ["run", "--max-steps", "2", "repo"]
    case("run-ends", "What ends a run, and its exit code.", {
        "the number of steps": {"calls": [two, ["--json", *two]]},
        "a gate": {"flow": then(GATE, 2), "calls": [RUN]},
        "a gate at once": {"flow": next_actions(GATE), "calls": [RUN]},
        "another role": {"flow": then(OTHER), "calls": [RUN]},
        "nothing is left": {"flow": then(DONE), "calls": [RUN]},
        "a job that fails": {"claude": "[ $n = 1 ] || exit 3; turn; eof\n", "flow": {"reconcile": [{"result": {}}, {"result": NOTHING}]},
                             "calls": [RUN]},
        "the Workflow refuses": {"flow": {"next-action": [*then({})["next-action"], {"error": {
            "code": "invalid_state", "message": "the state is odd", "retryable": False, "native": None}}]}, "calls": [RUN]},
        "an open job": {"records": record("c23d-a"), "calls": [RUN]},
    }, {"claude": WORK})
    case("run-max-steps", "The number of steps, of any size.", {
        "numbers": {"calls": [["run", "--max-steps", number, "repo"] for number in ("0", "-1", "x", "1")]},
        "a large one": {"flow": then(GATE), "calls": [["run", "--max-steps", "9" * 40, "repo"]]},
    }, {"claude": WORK})
    case("run-refused", "What stops `run` before its first step.", refused("run"), {"claude": NONE})
    hooks = {"env": {"WORKFLOW_CONTROLLER_TEST_HOOKS": "1"}}
    held = ["run", "--max-steps", "3", "--pause-file", "$root/pause", "repo"]
    stop = {"claude": f"[ $n = 2 ] || touch $root/pause; {WORK}"}
    done = "[ -e pause ] && grep -q job_ended rt/runs/*/events.jsonl && grep -q '\"current_job_id\": null' rt/runs/*.json && sleep 1"
    kept = ".workflow-manager/installation.json"
    case("run-pause-file", "A file holds the run between two steps, when the tests ask for it. The target can change meanwhile.", {
        "it goes on": {**stop, "flow": then(GATE, 2), "calls": [{"args": held, **hooks, "when": done, "then": "rm pause"}]},
        "without the variable": {**stop, "calls": [held, {"args": held, "env": {"WORKFLOW_CONTROLLER_TEST_HOOKS": "yes"}}]},
        "an empty name": {"calls": [["run", "--max-steps", "1", "--pause-file", "", "repo"]]},
        "another release": {**stop, "calls": [{"args": held, **hooks, "when": done, "then": f"sed -i s/2.12.0/2.13.0/ repo/{kept}; rm pause"}]},
        "no installation": {**stop, "calls": [{"args": held, **hooks, "when": done, "then": f"rm repo/{kept} pause"}]},
        "an installation that is no JSON": {**stop, "calls": [{"args": held, **hooks, "when": done, "then": f"echo '{{' > repo/{kept}; rm pause"}]},
        "a Ctrl-C": {**stop, "calls": [{"args": held, **hooks, "when": done, "then": "INT"}, ["status"], ["follow", "repo"]]},
    }, {"claude": WORK})
    alone = "init; echo go > $root/go; [ $n = 2 ] || read end < $root/end; words; result; eof\n"
    see = {"when": "[ -e go ] && grep -q worker_running rt/jobs/*/events.jsonl", "claude": alone}
    case("run-live", "What others see while a job runs.", {
        "a second run": {"sh": "mkfifo end", "claude": alone, "calls": [{"args": two, "when": see["when"], "then":
            "cp rt/runs/*.json seen; grep -A1 -E '\"(state|exit_code|job_ids|current_job_id)\"' seen > look; "
            "grep -h -E '\"(job_id|run_id|status)\"' rt/jobs/*.json >> look; echo > end"}, {"sh": "cat look"}]},
    }, {"claude": WORK})
    #: The scene waits, not the worker: a `sleep` of the worker would be one of its processes.
    works = "init; words; exec sleep 300\n"
    ctrl_c = {"when": "grep -q worker_running rt/jobs/*/events.jsonl && sleep 1", "then": "INT"}
    case("run-ctrl-c", "A Ctrl-C: the worker goes on, and the next command says so.", {
        "while a worker runs": {"claude": works, "calls": [{"args": RUN, **ctrl_c}, ["status"], STEP]},
        "in a step": {"claude": works, "calls": [{"args": STEP, **ctrl_c}]},
        "while the Workflow is asked": {"sh": "printf '#!/bin/sh\\n[ $1 = verify ] && { touch asked; sleep 5; }; exit 0\\n' > bin/workflow-manager",
                                        "calls": [{"args": RUN, "when": "[ -e asked ]", "then": "INT"}]},
        "while Git runs": {"sh": "printf '#!/bin/sh\\ncase \"$*\" in *worktree*|*status*) touch asked; exec sleep 20 ;; esac; exec '$(command -v git)' \"$@\"\\n'"
                                 " > bin/git; chmod +x bin/git", "calls": [{"args": STEP, "when": "[ -e asked ]", "then": "INT"}]},
    }, {"claude": WORK})
    case("run-follow", "The display beside the run changes nothing of it.", {
        "a step": {"calls": [["step", "--follow", "repo"]]},
        "a run": {"calls": [["run", "--follow", "--max-steps", "2", "repo"]]},
        "a gate": {"flow": next_actions(GATE), "calls": [["step", "--follow", "repo"]]},
    }, {"claude": WORK, "clock": True})
    case("run-notices", "What is told to the user without a hub.", {
        "a gate": {"flow": next_actions(GATE), "calls": [STEP, RUN]},
        "turned off": {"files": settings(notifications={"enabled": False}), "calls": [STEP]},
        "a refusal": {"records": record("c23d-a", controller_generation=9), "calls": [STEP]},
    }, {"claude": WORK})


# ------------------------------------------------------------------- the budget

FAR = 4102444800


def reading(percent, left=FAR, provider="claude"):
    return {"sh": f"python3 reading.py {percent} {left} {provider}"}


def clocked(command):
    """The time of the usage budget comes from the folder of `cli_usage_clock.py`: it goes on in the pauses alone, so that a
    slow machine changes nothing. The window ends after five seconds. The script `clock/next` runs in the first pause."""
    return [{"sh": "mkdir -p clock; date +%s > clock/now"}, reading(80, 5),
            {"args": command, "env": {"WORKFLOW_CONTROLLER_PARITY_CLOCK": "$root/clock"}},
            {"sh": "awk '{ all += $1 } END { print all, \"seconds of pauses\" }' clock/pauses"}]


def rollout(home, percent, at):
    """What a session of Codex wrote about its limits."""
    window = {"used_percent": percent, "window_minutes": 300, "resets_at": FAR}
    limits = {"primary": window, "secondary": {**window, "used_percent": 1.0, "window_minutes": 10080}}
    line = {"timestamp": at, "type": "event_msg", "payload": {"type": "token_count", "rate_limits": limits}}
    return {f"{home}/sessions/2026/10/09/rollout-2026-10-09T08-00-00-x.jsonl": json.dumps(line) + "\n"}


def budget_cases():
    one = ["run", "--max-steps", "1", "repo"]
    soon = settings(usage={"resume_grace_seconds": 1})
    case("budget-step", "A step never waits: 17, and nothing starts.", {
        "under the limit": {"calls": [reading(10), STEP]},
        "a window is full": {"calls": [reading(80), *both("step", "repo")]},
        "the window ends soon": {"files": soon, "calls": [reading(80, 60), STEP]},
        "a cap of the run": {"calls": [["step", "--usage-cap", "5", "repo"]]},
        "a cap of the repository": {"files": settings(usage={"repository_cap_percent": 5}), "calls": [STEP, reading(10), STEP]},
        "after other jobs": {"files": settings(usage={"repository_cap_percent": 12}), "calls": [STEP, STEP]},
        "work of another run": {"files": {**settings(usage={"repository_cap_percent": 12}), "rt/usage.json": {**USAGE, "reservations": {
            "c23d-other": {**RESERVATION, "provider": "claude", "repository": "$root/repo", "run_id": "c23d-other", "expires_at": FAR}}}}, "calls": [STEP]},
        "it is off": {"files": settings(usage={"enabled": False}), "calls": [reading(99), STEP]},
        "it is off, and nobody can read its record": {"files": {**settings(usage={"enabled": False}), "rt/usage.json": "{not json"}, "calls": [STEP]},
        "it is off, and its record is newer": {"files": {**settings(usage={"enabled": False}), "rt/usage.json": {"version": 3, "readings": {}}},
                                               "calls": [STEP]},
        "another zone": {"calls": [reading(80), {"args": STEP, "env": {"TZ": "EST5EDT,M3.2.0,M11.1.0"}}]},
        "a record that nobody can read": {"files": {"rt/usage.json": "{"}, "calls": [STEP]},
        # The worker starts no program: the Controller could see it.
        "nobody can read it when the worker ends": {"calls": [reading(10), STEP, {"sh": "cp kept rt/usage.json"}, *[["resume", "repo"]] * 2],
            "claude": "init; words; cd \"$here/..\"; while IFS= read -r line; do printf '%s\\n' \"$line\"; done < rt/usage.json > kept; "
                      "echo '{\"version\": 3}' > rt/usage.json; result; eof\n"},
        **{f"a reading {words}": {"calls": [reading(10), {
            "sh": f"python3 -c 'import json; r = json.load(open(\"rt/usage.json\")); w = r[\"readings\"][\"claude\"][\"five_hour\"]; {change}; "
                  "json.dump(r, open(\"rt/usage.json\", \"w\"))'"}, STEP], "claude": f"init; window five_hour allowed {FAR} 0.1; words; result; eof\n"}
           for words, change in (("without a time", "del w[\"observed_at\"]"), ("whose time is null", "w[\"observed_at\"] = None"))},
    }, {"claude": WORK})
    case("budget-run", "A run waits for the end of a window when that is soon enough, with no lock held.", {
        "it waits, and takes its one step": {"files": soon, "calls": clocked(one)},
        "too long": {"files": settings(usage={"max_wait_seconds": 60}), "calls": [reading(80, 3600), one]},
        "far away": {"calls": [reading(80), one]},
        "the next window is full too": {"files": {
            **settings(usage={"resume_grace_seconds": 1, "max_wait_seconds": 12}), "clock/next": reading(90, 60)["sh"]}, "calls": clocked(one)},
        "a cap": {"calls": [["run", "--max-steps", "1", "--usage-cap", "5", "repo"]]},
        "the lock is free": {"files": {**soon, "clock/next": "python3 -c \"import fcntl, os; fcntl.flock(os.open('repo/.git', 0), 6); "
                                                             "print('free')\" > free"}, "calls": [*clocked(one), {"sh": "cat free"}]},
        "the next window is full too, and there is time for both": {"files": {
            **settings(usage={"resume_grace_seconds": 1, "max_wait_seconds": 60}), "clock/next": reading(90, 8)["sh"]}, "calls": clocked(one)},
        "another item after it": {"files": {
            **soon, **items("wi-1", **{"wi-1": item("wi-1"), "wi-2": item("wi-2")}), "clock/next":
                f"sed -i 's/\"active_work_item_id\": \"wi-1\"/\"active_work_item_id\": \"wi-2\"/' {views.STATE}"}, "flow": next_actions(
            {}, {}, {"basis": {"work_item_id": "wi-2"}, "action": {
                **action("plan.author", invocation="/milestone-plan wi-2"), "arguments": {"work_item_id": "wi-2"}}}), "calls": clocked(one)},
        "another decision after it": {"files": soon, "flow": next_actions({}, {}, GATE), "calls": clocked(RUN)},
    }, {"claude": WORK}, python=CLOCK)
    pause = "grep -q usage_paused rt/usage-events.jsonl && sleep 1"
    case("budget-ctrl-c", "A Ctrl-C in the pause: one line and 130, and no job.", {
        "in the pause": {"files": soon, "calls": [reading(80, 600), {"args": one, "when": pause, "then": "INT"}, ["status"]]},
    }, {"claude": WORK})

    def limited(left):
        """Says that the window is full until `left` seconds from now, and ends."""
        # Before the first line: from there on the Controller looks for other processes of the worker.
        first, at = ("", left) if left >= FAR else (f"at=$(($(date +%s) + {left})); ", "$at")
        return f"{first}init; window five_hour rejected {at} 1.0; result ',\"is_error\":true,\"result\":\"limit\",\"api_error_status\":429'; eof; exit 1\n"
    case("limit", "A job that met the usage limit and changed nothing.", {
        "a step": {"claude": limited(FAR), "calls": both("step", "repo")},
        "a run that cannot wait": {"claude": limited(FAR), "calls": [one]},
        "a run that waits and repeats it": {"files": soon, "claude": f"[ $n = 1 ] && {{ {limited(3).strip()}; }}; {WORK}",
                                            "flow": {"reconcile": [{"result": NOTHING}, {"result": {}}]}, "calls": [one]},
        "three times": {"files": settings(usage={"resume_grace_seconds": 1, "enabled": False}), "claude": limited(1), "calls": [one]},
        "a Ctrl-C in the wait": {"files": soon, "claude": limited(600), "calls": [{"args": one, "when": pause, "then": "INT"}]},
        "the budget is off": {"files": settings(usage={"enabled": False}), "claude": limited(FAR), "calls": [STEP, one]},
        "a job without a limit": {"claude": NONE, "calls": [one]},
    }, {"flow": NO_PROGRESS})


# -------------------------------------------------------------- the old releases

def other_cases():
    case("dropped-releases", "A target of a release that the program serves no more (D-031): Python still takes a step.", {
        f"Workflow {version}": {"files": {"repo/.workflow-manager/installation.json": {**OLD, "workflow_version": version}},
                                "calls": [STEP, RUN]}
        for version in ("2.5.1", "2.6.0")}, {"claude": NONE}, defect="DIV-CONTROLLER-STEP-DROPPED-RELEASES")
    enabled = [[["milestone_branches", "enabled"], True], [["milestone_branches", "pull_request", "merge_method"], "squash"]]
    remote = {"sh": "git clone -q --bare repo origin.git && cd repo && git remote add origin ../origin.git && git fetch -q origin"}
    pull = {"number": 12, "url": "https://github.com/owner/name/pull/12", "is_draft": False, "head_oid": "$head"}
    #: The first commit of the item is one that the branch can start at.
    based = {"sh": "cd repo && sed -i \"0,/\\\"work_item_id\\\": \\\"wi-1\\\"/s//&, \\\"base_commit\\\": \\\"$(git rev-parse HEAD)\\\"/\" "
                   "docs/ai-workflow/WORKFLOW_STATE.json && GIT_AUTHOR_DATE='2026-01-02T03:00:00Z' GIT_COMMITTER_DATE='2026-01-02T03:00:00Z' "
                   "git -c user.name=t -c user.email=t@example.com commit -qam Base"}
    case("branches", "What a step does with the branches first.", {
        "a policy without branches": {"policy": True}, "a policy that contradicts itself": {"policy": enabled[:1]},
        "no remote": {"policy": enabled, "calls": [based, STEP]}, "a bind": {"policy": enabled, "calls": [based, remote, STEP]},
        "closed": {"binding": {"state": "PR_CLOSED_UNMERGED", "pr": pull}, "sh": views.at_github("CLOSED", pull["url"])},
        "abandoned": {"binding": {"state": "ABANDONED"}},
    }, {"claude": WORK, "calls": [STEP]})
    merges = [*enabled, [["milestone_branches", "pull_request", "auto_merge"], True]]
    ready = {"state": "READY", "accepted_head": "$head", "pr": pull}
    #: The pull request at GitHub, whose checks are those of the file `checks`.
    shown = json.dumps({"number": 12, "state": "OPEN", "isDraft": False, "headRefName": "milestone/wi-1", "headRefOid": "@HEAD@",
                        "baseRefName": "main", "isCrossRepository": False, "url": pull["url"], "mergedAt": None, "mergeCommit": None,
                        "title": "feat: it", "body": "", "mergeStateStatus": "CLEAN"})
    checks = '[{"name": "ci", "state": "S", "bucket": "%s"}]'
    forge = {"sh": "git clone -q --bare repo origin.git && git -C repo remote add origin ../origin.git && printf '%s\\n' '#!/bin/sh' "
                   "'echo \"gh $1 $2\" >> $root/work/log; cd $root; case $2 in view) cat pull ;; checks) cat checks ;; *) exit 9 ;; esac'"
                   " > bin/gh && printf '%s' '" + shown + "' | sed \"s/@HEAD@/$(git -C repo rev-parse HEAD)/\" > pull && mkdir -p work && echo '"
                   + checks % "pending" + "' > checks"}
    waiting = "grep -q '\"waiting\"' rt/runs/*/events.jsonl"
    merge = settings(merge={"wait_seconds": 3})
    case("branches-wait", "A run waits for GitHub at the pull request; a step does not.", {
        "a step": {"calls": [forge, STEP]},
        "a check fails meanwhile": {"files": merge, "calls": [forge, {"args": RUN, "when": waiting, "then": f"echo '{checks % 'fail'}' > checks"}]},
        "the time is over": {"files": merge, "calls": [forge, RUN]},
        "a Ctrl-C": {"calls": [forge, {"args": RUN, "when": waiting + " && sleep 1", "then": "INT"}, ["status"]]},
        "no wait": {"files": settings(merge={"wait_seconds": 0}), "calls": [forge, RUN]},
        "it asks every ten seconds": {"files": settings(merge={"wait_seconds": 15, "poll_seconds": 10}), "calls": [forge, RUN]},
        "the settings leave the merge to a person": {"files": settings(merge={"auto": False}), "calls": [
            forge, {"sh": f"echo '{checks % 'pass'}' > checks"}, STEP, RUN]},
    }, {"claude": NONE, "policy": merges, "binding": ready})
    released = {"state": "ALREADY_RELEASED", "version": "1.0.0", "tag": "v1.0.0", "url": "https://github.com/owner/name/releases/tag/v1.0.0"}
    merged = {"state": "MERGED", "accepted_head": "$head", "merged_head": "$head", "pr": pull, "release": released}
    case("branches-closed", "A milestone that is merged and released is closed, and that ends a step and a run.", {
        "a step": {"calls": [forge, ["--json", *STEP]]}, "a run": {"calls": [forge, RUN]},
        "without a release: it is closed, and the step goes on": {
            "binding": {**merged, "release": None}, "calls": [forge, STEP], "claude": WORK},
    }, {"claude": NONE, "policy": merges, "binding": merged})
    case("functional", "At the gate of the functional review, without a program for the test.", {
        "the setting is off": {"files": {**ACCEPTANCE, **settings(functional={"automated": False})}},
        "no checklist": {"files": ACCEPTANCE},
    }, {"claude": NONE, "flow": answer(**views.FUNCTIONAL), "calls": [STEP]})
    codex = settings(reviewer={"harness": "codex"})
    bundle = {**AWAITING, "repo/docs/bundle/MANIFEST.md": MANIFEST, "repo/docs/feedback/plan.md": "none\n"}
    case("external", "The review at an external gate, where the reviewer is not signed in: the Controller takes the step itself.", {
        "Codex": {"files": {**bundle, **codex}, "calls": [STEP, RUN]},
        "nobody is the reviewer": {"files": bundle},
        "the mode asks for Claude": {"files": {**bundle, **codex}, "calls": [["step", "--review-mode", "single-provider", "repo"]]},
        "over the cap of its rounds": {"files": {**bundle, **codex}, "calls": [["step", "--review-external-round-cap", "1", "repo"], STEP]},
        "the budget has no room": {"files": {**bundle, **codex}, "calls": [reading(90, FAR, "codex"), STEP, ["run", "--max-steps", "1", "repo"]]},
        "an earlier review used it up": {"files": {
            **bundle, **codex, **rollout("home/.codex", 20.0, "2026-10-08T00:00:00Z"),
            **rollout("rt/reviews/c23d-old/codex-home", 99.0, "2026-10-09T21:50:53Z")}, "calls": [STEP]},
        "another program used it up between two steps": {"files": {**bundle, **codex}, "calls": [
            STEP, {"sh": "mkdir -p home/.codex/sessions/2026/10/09 && cp used home/.codex/sessions/2026/10/09/rollout-2026-10-09T08-00-00-x.jsonl"}, STEP],
            "sh": "printf '%s\\n' '" + "".join(rollout("", 99.0, "2026-10-09T21:50:53Z").values()).strip() + "' > used"},
        "a tester, but there is no checklist: it cannot run": {"files": ACCEPTANCE, "flow": answer(**views.FUNCTIONAL)},
    }, {"claude": NONE, "codex": "exit 1\n", "flow": answer(**EXTERNAL), "calls": [STEP]})
    waits = {"rt/handoff.json": {"schema_version": 1, "running": {"generation": 1}, "approved": {"generation": 2}}}
    case("handoff-waits", "A newer Controller was found before: 50, once there is something to start.", {
        "an action": {"calls": [*both("step", "repo"), RUN]}, "a gate": {"flow": next_actions(GATE)},
        "nothing is left": {"flow": next_actions(DONE)}, "a file that is no JSON": {"files": {"rt/handoff.json": "{"}},
    }, {"claude": NONE, "files": waits, "calls": [STEP]})
    case("installation", "The scripts of the Workflow are not those of the installation.", {
        "a script that changed": {"sh": "echo '#' >> repo/scripts/workflow_protocol.py"},
        "an unknown digest": {"files": installation(managed={views.SCRIPT: {"sha256": "00"}})},
    }, {"claude": WORK, "calls": [STEP]})


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    for build in (step_cases, option_cases, run_cases, budget_cases, other_cases):
        build()
    wanted = {}
    for name, (spec, scene) in FOUND.items():
        wanted[CASES / name / "case.json"] = json.dumps(spec, indent=2, ensure_ascii=False) + "\n"
        wanted[CASES / name / "input/scene.json"] = views.scene_text(scene)
    known = {path.name for path in CASES.glob("c23d-*")}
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
