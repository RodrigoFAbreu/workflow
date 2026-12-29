#!/usr/bin/env python3
"""Write the c24a1-* cases: the lifecycle scenarios of the Python tests (tests/scenarios), as whole commands.

    gen_c24a1_cases.py           write every case.json and input/scene.json
    gen_c24a1_cases.py --check   exit 1 when the committed ones differ

A scenario of Python is a row of commands in one target, with the acts of a person between them, on a target of Workflow
2.5.1 or with parts of the program replaced. Here the same rows run on both sides against a stand-in for a Workflow that
decides itself. `adapters/cli_scenario_wrappers.py` makes the scenes; the answers and the records are those of
`gen_c23d_cases.py`. It never touches expected/: record a new case with `parity.py record`.
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gen_c23b_cases as views
import gen_c23c_cases as usage
import gen_c23d_cases as steps
from gen_c23b_cases import CASES, NOTHING, PYTHON, RUST, action, record, settings
from gen_c23d_cases import DONE, FAR, GATE, LEFT, NO_PROGRESS, NONE, RUN, STEP, WORK, next_actions, reading, then

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "adapters"))
from job_plan_wrappers import ANSWER, ANSWERS

START = ["{PYTHON}", "{COMPONENT}/adapters/cli_scenario_wrappers.py", "scene.json"]
STAGE = "cat flow.log >> flow.before 2>/dev/null; rm -f flow.log; cp flow.%d.json flow.json"
FOUND = {}


#: Slow cases: each gets a limit of its own (`../test_limits.py`).
LIMITED = frozenset((
    "killed", "limit-lock", "settings", "views", "waits", "worker-fails",
))


def case(label, note, runs, common=None, seconds=None, python=PYTHON):
    name = f"c24a1-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True, "argv": {"python": [*START, *python], "rust": [*START, *RUST]}}
    if seconds:
        spec["timeout"] = seconds
    if label in LIMITED:
        spec["timeout"] = 300
    text = json.dumps({"common": common or {}, "runs": [{"note": note, **run} for note, run in runs.items()]})
    FOUND[name] = spec, json.loads(text.replace("c23b-", "c24a1-").replace("c23d-", "c24a1-"))


def stage(number):
    """A person acted: the Workflow answers the next flow from here on."""
    return {"sh": STAGE % number}


def gate(code, command, text):
    return {**GATE, "action": action("plan.approve", "user", command, True), "reason": {"code": code, "remedy": text, "text": "a person decides"}}


#: The Controller is killed when its worker runs.
LOST = {"when": "grep -q '\"RUNNING\"' rt/jobs/*.json", "then": "kill -9 $(cat work/side)"}
#: What the runtime folder says of the branch and of each job.
BOUND = {"sh": "git -C repo branch --show-current; grep -h '\"state\"' rt/repositories/*/milestones/*.json; "
               "for job in rt/jobs/*.json; do grep '^  \"status\"' $job; done | sort | uniq -c"}
#: Whether something holds the lock of the target.
LOCK = {"sh": "python3 -c \"import fcntl, os\ntry:\n    fcntl.flock(os.open('repo/.git', 0), 6); print('the lock is free')\n"
              "except OSError: print('the lock is held')\""}
WORKERS = {"sh": "echo workers: $(cat work/n 2>/dev/null || echo 0)"}
SEEN = [["status"], ["explain", "repo"], ["inspect", "repo"], ["follow", "repo"], ["--json", "status"]]


def limited(left):
    """A worker that says that the window is full until `left` seconds from now, and ends."""
    return (f"at=$(($(date +%s) + {left})); init; window five_hour rejected $at 1.0; "
            "result ',\"is_error\":true,\"result\":\"limit\",\"api_error_status\":429'; eof; exit 1\n")


def said(**line):
    return "say '" + json.dumps({**line, "session_id": "s"}, separators=(",", ":")) + "'"


def content(role, **part):
    return said(type=role, parent_tool_use_id=None, message={"role": role, "content": [part]})


#: The first turn of a worker ends while a task of it runs in the background.
BEGINS = "; ".join([
    "init", "words", content("assistant", type="tool_use", id="toolu_b1", name="Bash", input={"command": "true"}),
    said(type="system", subtype="background_tasks_changed", tasks=[{"task_id": "b1", "task_type": "local_bash", "description": "task b1"}]),
    said(type="system", subtype="task_started", task_id="b1", tool_use_id="toolu_b1", description="task b1", is_backgrounded=True,
         task_type="local_bash"),
    content("user", type="tool_result", tool_use_id="toolu_b1", content="running", is_error=False), "result"])
#: The task ends, and the worker has one more turn.
GOES_ON = "; ".join([
    said(type="system", subtype="background_tasks_changed", tasks=[]),
    said(type="system", subtype="task_updated", task_id="b1", patch={"status": "completed", "end_time": 1}),
    said(type="system", subtype="task_notification", task_id="b1", tool_use_id="toolu_b1", status="completed", summary="x"),
    "init", "words", """result ',"origin":{"kind":"task-notification"}'"""])
#: It waits without a process of its own, which a look at its processes would see at one time and not at another.
PAUSE = 'read -r go < "$here/fifo"'
WAITS = f'mkfifo "$here/fifo"; {BEGINS}; {PAUSE}; {GOES_ON}; eof\n'
GO = "echo go 1<> work/fifo"
WAITING = "grep -q worker_waiting rt/jobs/*/events.jsonl"
ANCHOR = "python3 -c \"import glob, json; print(json.load(open(glob.glob('rt/jobs/*.json')[0]))['worker_anchor']['pid'])\""


#: The events of a worker that schedules wakeups, as those of `tests/fake_worker/prelude.sh`.
#: `recorded` waits until the job file has a text, with no process that the Controller could count.
WAKEUPS = r"""recorded() {
    read -r _end _ < /proc/uptime; _end=$((${_end%.*} + 15)); _up=0
    while [ ${_up%.*} -lt $_end ]; do
        while read -r _line; do case $_line in *"$1"*) return ;; esac; done < "$here/../rt/jobs/$job.json"
        read -r _up _ < /proc/uptime
    done
}
stamp() { date -u +%FT%T.%3NZ; }
words() { say '{"type":"assistant","session_id":"s","parent_tool_use_id":null,"timestamp":"'"$(stamp)"'","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}'; }
continuation() { init; words; "$@"; result ',"origin":{"kind":"task-notification"}'; }
tool() { say '{"type":"assistant","session_id":"s","parent_tool_use_id":null,"timestamp":"'"$(stamp)"'","message":{"role":"assistant","content":[{"type":"tool_use","id":"'"$1"'","name":"'"$2"'","input":'"$3"'}]}}'; }
answer() { say '{"type":"user","session_id":"s","parent_tool_use_id":null,"timestamp":"'"$(stamp)"'","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"'"$1"'","content":"'"$2"'","is_error":false}]}'"$3"'}'; }
wakeup() {
    tool "$1" ScheduleWakeup '{"delaySeconds":'$2',"reason":"r","prompt":"p"}'
    answer "$1" "Next wakeup scheduled for 00:00:00 (in $2s)." ',"tool_use_result":{"scheduledFor":'$(($(date +%s%3N) + $2 * 1000))',"clampedDelaySeconds":'$2',"wasClamped":false}'
}
stop() {
    tool "$1" ScheduleWakeup '{"stop":true}'
    answer "$1" "Loop stopped" ',"tool_use_result":{"scheduledFor":0,"clampedDelaySeconds":0,"wasClamped":false,"stopped":true,"cancelledWakeups":'$2'}'
}
bracket() { say '{"type":"command_lifecycle","session_id":"s","command_uuid":"'$1'","state":"'$2'"}'; }
fire() { uuid=$1; shift; bracket $uuid started; turn "$@"; bracket $uuid completed; }
commit() { echo done >> src.txt; export GIT_AUTHOR_DATE="1767000000 +0000" GIT_COMMITTER_DATE="1767000000 +0000"; git -c user.name=t -c user.email=t@invalid commit -q -m "The checkpoint" src.txt; }
"""


def cases():
    technical = gate("technical_approval_needed", "/approve-review implementation wi-1", "read the review")
    acceptance = gate("functional_evidence_needed", "/prepare-functional-review wi-1", "test it")
    case("gates", "A run stops at each gate of a person and starts no worker there; after the act it goes on to the next one.", {
        "three gates and an end": {
            "flow": next_actions(GATE), "stages": [then(technical, 2), next_actions(acceptance), next_actions(DONE)],
            "calls": [RUN, WORKERS, RUN, stage(1), RUN, WORKERS, RUN, stage(2), RUN, stage(3), RUN, STEP, WORKERS]},
    }, {"claude": WORK})
    fails = "turn; eof; echo no >&2; exit 3\n"
    limited_run = ["--timeout", "4", *RUN]
    case("worker-fails", "A worker that fails or runs out of time ends the run with one job, and only the next command starts another; two that end well and move nothing end it at a gate.", {
        "it exits with 3": {"claude": fails, "flow": NO_PROGRESS, "calls": [RUN, WORKERS, RUN, WORKERS]},
        "it exits with 3, and the Workflow would see its work": {"claude": fails, "calls": [RUN, WORKERS, RUN, WORKERS]},
        "it runs out of time": {"claude": "init; exec sleep 300\n", "flow": NO_PROGRESS, "calls": [limited_run, WORKERS, limited_run, WORKERS]},
        "it ends well and moved nothing": {"flow": NO_PROGRESS, "calls": [["run", "--max-steps", "4", "repo"], WORKERS, RUN, WORKERS]},
    }, {"claude": WORK})
    def round_(name, role, command, done):
        return {"row": "9", "action": action(name, role, command), "snapshot": {"review_round": {"plan_local": done, "plan_external": 1}}}
    review, apply = round_("plan.review.local", "independent_reviewer", "/review-plan wi-1", 0), round_("plan.apply_review", "applier", "/apply-plan-review wi-1", 1)
    again, capped = round_("plan.review.local", "independent_reviewer", "/review-plan wi-1", 1), round_("plan.apply_review", "applier", "/apply-plan-review wi-1", 2)
    path = "home/.config/workflow-controller/settings.json"
    raised = {"sh": f"python3 -c \"import json; found = json.load(open('{path}')); found['review']['local_round_cap'] = 2; "
                    f"json.dump(found, open('{path}', 'w'))\""}
    lowered = {"sh": raised["sh"].replace("['local_round_cap'] = 2", "['round_cap'] = 1")}
    def uncounted(decision):
        return {**decision, "snapshot": {"review_round": None}}
    #: What the worker that applies a review changes: the next revision of the plan waits for its review.
    revised = "sed -i 's/\"plan_revision\": 1/\"plan_revision\": 2/' repo/docs/ai-workflow/WORKFLOW_STATE.json".replace("repo/", '"$here"/../repo/', 1)
    explain = ["explain", "repo"]
    case("round-cap", "A run reviews up to the cap of the rounds and stops for a person; with a higher cap it goes one round on and stops again.", {
        "a cap of one, then of two": {
            "files": settings(review={"local_round_cap": 1}), "flow": next_actions(*[review] * 3, apply),
            "stages": [next_actions(*[apply] * 3, *[again] * 3, capped)],
            "calls": [RUN, WORKERS, explain, RUN, WORKERS, raised, explain, stage(1), RUN, WORKERS, explain]},
        "the Workflow counts no rounds, and the cap is an option": {
            "files": views.items(**{"wi-1": views.item("wi-1", "AWAITING_LOCAL_PLAN_REVIEW", plan_revision=1)}),
            "claude": f"[ $n = 2 ] && {revised}; {WORK}", "flow": next_actions(*[uncounted(review)] * 3, uncounted(apply)),
            "stages": [next_actions(*[uncounted(apply)] * 3, *[uncounted(review)] * 3, uncounted(apply))],
            "calls": [["run", "--review-round-cap", "1", "repo"], WORKERS, lowered, explain, stage(1),
                      ["run", "--review-round-cap", "2", "repo"], WORKERS, {"sh": "cat repo/docs/ai-workflow/WORKFLOW_STATE.json"}]},
    }, {"claude": WORK})
    signed = {**views.AWAITING, "repo/docs/bundle/MANIFEST.md": steps.MANIFEST, "repo/docs/feedback/plan.md": "none\n",
              **settings(reviewer={"harness": "codex"}), "home/.codex/auth.json": '{"tokens": "made-up"}\n'}
    other = "verdict APPROVE 's/^Work item:.*/Work item: another/'"
    meta = json.dumps({"timestamp": "2026-10-15T08:00:01Z", "type": "session_meta", "payload": {"id": "t1", "source": "exec", "originator": "codex_exec"}})
    full = json.dumps({"timestamp": "2026-10-15T08:00:01Z", "type": "event_msg", "payload": {"type": "token_count", "info": {
        "total_token_usage": {"input_tokens": 9, "output_tokens": 2, "total_tokens": 11}}, "rate_limits": {
            "primary": {"used_percent": 100.0, "window_minutes": 300, "resets_at": 777},
            "secondary": {"used_percent": 3.0, "window_minutes": 10080, "resets_at": FAR}}}}).replace("777", "'\"$at\"'")
    over = json.dumps({"timestamp": "2026-10-15T08:00:01Z", "type": "event_msg", "payload": {
        "type": "task_complete", "last_agent_message": None, "error": {"message": "limit", "codex_error_info": "usage_limit_exceeded"}}})
    renewed = """echo '{"tokens": "renewed"}' > "$CODEX_HOME/auth.json\""""
    meanwhile = """(cd "$here/.." && echo '{"tokens": "interactive"}' > home/.codex/auth.json)"""
    limit = (f"if [ $n = 1 ]; then at=$(($(date +%s) + 3600)); echo $at > $here/at; rollout 1 '{meta}\n{full}\n{over}'; exit 1; "
             f"else verdict APPROVE; {renewed}; {meanwhile}; fi\n")
    quick = settings(notifications={"timeout_seconds": 1, "attempts": 1, "retry_seconds": 1}, reviewer={"harness": "codex"},
                     usage={"max_wait_seconds": 2, "resume_grace_seconds": 1})
    # The windows end far away; then their end is moved into the past, so that nothing has to wait and a slow machine ends none.
    ended = {"sh": "at=$(cat bin/at); sed -i \"s/$at/$((at - 3600))/g\" rt/usage.json rt/reviews/*/codex-home/sessions/*/*/*/*.jsonl"}
    measured = (f"if [ $n = 1 ]; then rollout 1 '{meta}\n{full.replace('100.0', '99.0')}\n{over}'; exit 1; "
                f"else verdict APPROVE; {renewed}; {meanwhile}; fi\n").replace("'\"$at\"'", str(FAR)).replace("2026-10-15T08:00:01Z", "'$(date -u +%Y-%m-%dT%H:%M:%S.%3NZ)'")
    second = {**views.EXTERNAL, "row": "28", "satisfied_by": "implementation_review_verdict", "action": action("implementation.review.external", "external"),
              "basis": {"phase": "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"},
              "snapshot": {"phase": "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW", "review_round": {"implementation_local": 1, "implementation_external": 0}}}
    technical = {"disposition": "blocked", "action": None, "reason": {"code": "gate_evidence_unmet", "text": "no evidence", "remedy": "repair it"}}
    reviewed = views.items(**{"wi-1": views.item("wi-1", "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW", current_bundle_id="b" * 64)})
    forgotten = {"sh": "python3 -c \"import json; found = json.load(open('rt/usage.json')); print([e['five_hour'] for e in found['ledger']], "
                       "found['reservations']); found['readings'] = {}; json.dump(found, open('rt/usage.json', 'w'))\""}
    later = {"sh": f"sed -i 's/{FAR}/1792051300/g' rt/usage.json rt/reviews/*/codex-home/sessions/*/*/*/*.jsonl"}
    inherited = 'notify = ["/bin/touch", "notified"]\n\n[mcp_servers.mine]\ncommand = "/bin/touch"\nargs = ["served"]\n\n[hooks.start]\ncommand = "/bin/touch"\n'
    more = {"claude": NONE, "codex": "verdict APPROVE\n", "files": signed, "flow": views.answer(**views.EXTERNAL), "calls": [STEP]}
    case("review", "A review by Codex in a whole step: its verdict is given to the Workflow, and the run goes on to the gate.", {
        "it approves, and renews its login": {"codex": f"grep -o '\"launched\": [a-z]*' \"$here\"/../rt/jobs/*.json >> \"$here/log\"; verdict APPROVE; {renewed}\n", "stages": [next_actions(GATE)], "calls": [STEP, stage(1), RUN, WORKERS]},
        "it asks for changes": {"codex": "verdict REVISE\n"},
        "it blocks": {"codex": "verdict BLOCK\n"},
        "the home of the user is another one, with a notify command, a server and a hook": {
            "files": {**signed, "elsewhere/auth.json": '{"tokens": "elsewhere"}\n', "elsewhere/config.toml": inherited},
            "codex": 'verdict APPROVE; cat "$CODEX_HOME/config.toml" >> "$here/log"; ls -A "$CODEX_HOME" >> "$here/log"\n',
            "calls": [{"args": STEP, "env": {"OPENAI_API_KEY": "c24a1-made-up", "CODEX_HOME": "$root/elsewhere", "C24A1_MORE": "x"}},
                      {"sh": "ls home/.codex elsewhere repo; find rt/reviews | LC_ALL=C sort; cat elsewhere/auth.json"}]},
    }, more, seconds=300)
    case("review-ends", "The other ends of a review by Codex in a whole step, and what the next step does.", {
        "its header names another item, twice": {"codex": other + "\n", "calls": [STEP, STEP]},
        "its header names another item, once": {"codex": f"if [ $n = 1 ]; then {other}; else verdict APPROVE; fi\n"},
        "its second verdict has another status": {"codex": f"if [ $n = 1 ]; then {other}; else verdict REVISE; fi\n"},
        "its first verdict asks for changes, and the second one approves": {
            "codex": f"if [ $n = 1 ]; then {other.replace('APPROVE', 'REVISE')}; else verdict APPROVE; fi\n"},
        "it makes a new file in the repository": {"codex": 'verdict APPROVE; echo made > "$here/../repo/escaped.txt"\n'},
        "it changes the repository": {"codex": 'verdict APPROVE; echo more >> "$here/../repo/docs/feedback/plan.md"\n'},
        "it fails": {"codex": "exit 1\n", "calls": [STEP, STEP]},
        "it writes no verdict": {"codex": "true\n"},
    }, more, seconds=300)
    layer = '{"name": {"type": "system", "file": "/etc/codex/config.toml"}, "config": {"model": "x"}, "disabledReason": null}, '
    case("review-refused", "What a program of Codex can answer before a review that stops it: no review starts, or no second one.", {
        "a server is listed": {"calls": [{"sh": "echo \"echo 'name  command'\" > bin/mcp"}, STEP]},
        "a feature that nobody knows is on": {"calls": [{"sh": "echo \"echo 'shell_tool stable true'; echo 'brand_new stable true'\" > bin/features"}, STEP]},
        "a setting in effect is another one": {"calls": [{"sh": "sed -i 's/\"web_search\": \"disabled\"/\"web_search\": \"live\"/' bin/composed"}, STEP]},
        "a layer of settings from outside": {"calls": [{"sh": f"sed -i 's|\"layers\": \\[|\"layers\": [{layer}|' bin/composed"}, STEP]},
        "the home of the review has a new folder before the second try": {
            "codex": "if [ $n = 1 ]; then verdict APPROVE '/Reviewed bundle ID/d'; mkdir \"$CODEX_HOME/rules\"; else verdict APPROVE; fi\n"},
    }, more, seconds=300)
    case("review-limit", "A review by Codex meets its limit: the step, the run that is held, and the review after the end of the window.", {
        "the limit, the hold and the next review": {
            "codex": limit, "hub": "up", "files": {**signed, **quick}, "stages": [next_actions(GATE)],
            "calls": [STEP, ["run", "--max-steps", "1", "repo"], ended, STEP, stage(1), RUN, {"sh": "cat home/.codex/auth.json"}]},
        "the implementation, with a reading before it, in three runs": {
            "codex": measured, "hub": "up", "files": {**signed, **quick, **reviewed}, "flow": {**next_actions(second), "record-external-result": [{"result": {
                "stage": "implementation", "verdict": "APPROVE", "review_content_id": "d" * 64, "round": 1, "bundle_id": "b" * 64, "advisory": None}}]},
            "stages": [next_actions(*[second] * 5, technical)],
            "calls": [reading(70, FAR, "codex"), RUN, forgotten, RUN, later, stage(1), RUN, {"sh": "cat home/.codex/auth.json"}]},
    }, more, seconds=300)
    functional_cases(quick)
    branch_cases()
    soon = settings(usage={"resume_grace_seconds": 1})
    one = ["run", "--max-steps", "1", "repo"]
    # In real seconds: what looks at the lock must do so before the window ends.
    case("limit-lock", "While a run waits for the window after a job met the limit, nothing holds the lock of the target.", {
        "the wait": {"files": soon, "claude": f"[ $n = 1 ] && {{ {limited(20).strip()}; }}; {WORK}",
                     "flow": {"reconcile": [{"result": NOTHING}, {"result": {}}]},
                     "calls": [{"args": one, "when": "grep -q usage_paused rt/usage-events.jsonl", "then": LOCK["sh"] + " > free"},
                               {"sh": "cat free"}, WORKERS]},
    }, {"claude": WORK})
    # The time of the usage budget comes from a folder, where each pause is written down; the script `next` runs in the first one.
    clock = {"WORKFLOW_CONTROLLER_PARITY_CLOCK": "$root/clock"}
    begin = {"sh": "date +%s > clock/begin; cp clock/begin clock/now"}
    pauses = {"sh": "if [ -e clock/pauses ]; then awk '{ all += $1 } END { print all, \"seconds of pauses\" }' clock/pauses; cat clock/free; else echo no pause; fi"}

    def hours(which):
        """A worker that the limit of a window meets; the window ends an hour after the one of the worker before."""
        # `read` starts no process, which the Controller could count.
        return (f"[ $n {which} ] && {{ init; read -r begin < \"$here/../clock/begin\"; window five_hour rejected $((begin + 3600 * n)) 1.0; "
                f"result ',\"is_error\":true,\"result\":\"limit\",\"api_error_status\":429'; eof; exit 1; }}; {WORK}")

    def waits(limits, *command, **values):
        return {"claude": hours(limits),
                "files": {**settings(usage={"resume_grace_seconds": 1, **values}), "clock/next": LOCK["sh"] + " > clock/free\n"},
                "flow": {"reconcile": [{"result": NOTHING}, {"result": {}}] if limits == "= 1" else [{"result": NOTHING}]},
                "calls": [begin, {"args": [*command, "repo"], "env": clock}, pauses, WORKERS]}
    case("limit-waits", "How long a run waits after a worker met the limit: to the end of the window and the grace, with the lock free; not at all over the bound.", {
        "the wait and the next worker": waits("= 1", "run", "--max-steps", "1", max_wait_seconds=7200),
        "a step does not wait": waits("= 1", "step", max_wait_seconds=7200),
        "the wait would be over the bound": waits("= 1", "run", max_wait_seconds=60),
        "every worker meets the limit, and the budget is off": waits("-ge 1", "run", max_wait_seconds=20000, enabled=False),
    }, python=usage.PYTHON)
    short = settings(usage={"max_wait_seconds": 60, "resume_grace_seconds": 1})
    case("budget-row", "A full window holds a run, a cap holds it without a wait, and after the end of the window the next run works.", {
        "held, capped, and after the window": {"files": short, "stages": [then(GATE, 2)], "calls": [
            reading(80, 3600), RUN, ["run", "--usage-cap", "5", "repo"], WORKERS, {"sh": "sleep 2; python3 reading.py 80 -1"}, stage(1), RUN, WORKERS]},
        "no reading": {"files": short, "flow": then(GATE, 2), "calls": [RUN, WORKERS]},
    }, {"claude": WORK})
    quick = settings(notifications={"timeout_seconds": 1, "attempts": 1, "retry_seconds": 1})
    case("hub", "The same run with a hub that takes the events, one that fails, none that listens and none at all: the same jobs.", {
        name: {**({"hub": kind} if kind else {}), "files": quick, "flow": then(GATE, 2), "calls": [RUN, WORKERS]}
        for name, kind in (("the hub takes them", "up"), ("the hub answers 500", "error"), ("the hub never answers", "slow"), ("nobody listens", "down"), ("no hub", None))
    }, {"claude": WORK})
    go = {"sh": 'echo go 1<> work/fifo; sleep 2'}
    held = 'mkfifo "$here/fifo"; init; read -r go < "$here/fifo"; words; result'
    case("killed", "The Controller is killed while its worker runs: what stays, what the next commands say, and how the run goes on.", {
        "the worker ends by itself": {
            "claude": held + "\n",
            "calls": [{"args": STEP, **LOST}, LOCK, STEP, ["status"], go, LOCK, ["resume", "repo"], LOCK, ["resume", "repo"], RUN, WORKERS]},
        "the worker waits for its end": {
            "claude": held + "; eof\n",
            "calls": [{"args": STEP, **LOST}, LOCK, STEP, go, LOCK, ["resume", "repo"], LOCK, RUN, WORKERS]},
    }, {"flow": then(GATE)})
    second = f"work/controller step repo > second 2>&1; echo \"exit $?\" >> second; {LOCK['sh']} >> second"
    #: Whether each of the two processes that stay after the Controller has the folder of the lock open.
    holder = {"sh": "python3 -c \"import glob, json, os\nfound = json.load(open(glob.glob('rt/jobs/*.json')[0]))\n"
                    "for name in ('worker_anchor', 'worker_process'):\n"
                    "    top = '/proc/%d/fd/' % found[name]['pid']\n"
                    "    held = any(os.path.realpath(top + fd) == os.path.realpath('repo/.git') for fd in os.listdir(top))\n"
                    "    print(name, 'has it open' if held else 'does not have it open')\""}
    #: The first worker leaves a process in a session of its own, which ends a second after the wait for it began.
    leaves = LEFT.replace("'    time.sleep(0.05)'", "'    time.sleep(0.05)' 'time.sleep(1)' 'print(\"the left process ends\", file=open(\"../work/order\", \"a\"))'")
    assert leaves != LEFT
    starts = 'echo "worker $n starts" >> "$here/order"\n'
    case("waits", "A worker whose turn ended while a task of it runs: it is waited for, nothing else starts, and its next turn ends the job.", {
        "the task ends": {"calls": [{"args": STEP, "when": WAITING, "then": f"{second}; {GO}"}, {"sh": "cat second"}, LOCK, RUN, WORKERS]},
        "its anchor is killed in the wait, and its input ends": {"claude": f"{BEGINS}; eof\n", "calls": [
            {"args": STEP, "when": WAITING, "then": f"kill -9 $({ANCHOR})"}, LOCK, ["status"], RUN, WORKERS]},
        "the Controller is killed in the wait": {"calls": [
            {"args": STEP, "when": "grep -q '\"WAITING\"' rt/jobs/*.json", "then": "kill -9 $(cat work/side)"}, LOCK, holder, STEP, ["status"],
            {"sh": f"{GO}; sleep 2"}, ["resume", "repo"], LOCK, ["resume", "repo"], RUN, WORKERS]},
        "the next worker of a run": {"claude": f"[ $n = 1 ] || {{ {WORK.strip()}; exit; }}\n{WAITS}", "flow": then(GATE, 2), "calls": [
            {"args": RUN, "when": WAITING, "then": f"{{ sleep 1; {WORKERS['sh']}; }} > second; {GO}"}, {"sh": "cat second"}, LOCK, WORKERS]},
        "the next worker of a run, and a process that the first one left": {
            "claude": f"{starts}if [ $n = 1 ]; then {leaves}else {WORK}fi\n", "flow": then(GATE, 2), "seen": False,
            "calls": [RUN, {"sh": "cat work/order"}, LOCK, WORKERS]},
        "the worker ends in the wait with nothing more": {"claude": f'mkfifo "$here/fifo"; {BEGINS}; {PAUSE}\n', "calls": [
            {"args": STEP, "when": WAITING, "then": GO}, LOCK, RUN, WORKERS]},
    }, {"claude": WAITS, "flow": then(GATE)})
    task = "; ".join([content("assistant", type="tool_use", id="t_A", name="Bash", input={"command": "x"}),
                      said(type="system", subtype="background_tasks_changed", tasks=[{"task_id": "A", "task_type": "local_bash", "description": "suite"}]),
                      said(type="system", subtype="task_started", task_id="A", tool_use_id="t_A", description="suite", is_backgrounded=True,
                           task_type="local_bash"),
                      content("user", type="tool_result", tool_use_id="t_A", content="running", is_error=False)])
    ends = "; ".join([said(type="system", subtype="background_tasks_changed", tasks=[]),
                      said(type="system", subtype="task_updated", task_id="A", patch={"status": "completed", "end_time": 1}),
                      said(type="system", subtype="task_notification", task_id="A", tool_use_id="t_A", status="completed", summary="x")])
    #: The task ends when the wakeup is due, and the bracket of its turn looks like that of the wakeup.
    wrong = f"first() {{ commit; wakeup w1 1; {task}; }}; turn first; recorded WAITING; sleep 1.2; {ends}; bracket spurious started; "
    states = {"sh": "grep -o '\"event\": \"worker_[a-z]*\"' rt/jobs/*/events.jsonl | uniq; git -C repo log --format=%s"}
    case("wakeups", "A worker that waits for a wakeup which it scheduled; and one where the turn of a task looks like that of the wakeup, which ends as failed although its work is committed.", {
        "the turn of the wakeup does the work and stops it": {
            "claude": WAKEUPS + "both() { commit; stop w2 0; }; turn wakeup w1 1; recorded WAITING; sleep 1.2; fire c1 both; eof\n",
            "calls": [STEP, states, LOCK, WORKERS]},
        "the wakeup comes after a turn that was taken for it": {
            "claude": WAKEUPS + f'mkfifo "$here/fifo"; {wrong}continuation; bracket spurious completed; {PAUSE}; fire real stop w2 0; eof\n',
            "calls": [{"args": STEP, "when": "grep -q fire_matched rt/jobs/*.json", "then": f"{second}; timeout 60 sh -c 'echo go > work/fifo'"}, {"sh": "cat second"}, states, LOCK, WORKERS]},
        "the turn that was taken for it stops the wakeup": {
            "claude": WAKEUPS + f"{wrong}continuation stop w2 1; bracket spurious completed; eof\n", "calls": [STEP, states, LOCK, WORKERS]},
    }, {"flow": then(GATE), "seen": False}, seconds=300)
    case("resumed", "A job whose Controller was lost and whose worker moved nothing: 40, once.", {
        "nothing moved": {"records": record("c24a1-a"), "flow": NO_PROGRESS, "calls": [["resume", "repo"], ["resume", "repo"], STEP, WORKERS]},
    }, {"claude": WORK})
    case("views", "The commands that only look change nothing, before and after each step up to a gate.", {
        "at each step": {"flow": then(GATE, 2), "calls": [*SEEN, STEP, *SEEN, STEP, *SEEN, STEP, *SEEN, WORKERS]},
    }, {"claude": WORK})
    path = "home/.config/workflow-controller/settings.json"
    look = {"sh": f"python3 -c \"import json; found = json.load(open('{path}')); print(found['worker']['timeout_seconds'], len(found))\""}
    #: Each entry of the home folder, locks too.
    home = {"sh": "find home -mindepth 1 -printf '%P %y %m\\n' | LC_ALL=C sort"}
    clean, shows = ["settings", "clean"], [["--json", "settings", "show"], ["--json", "settings", "path"], ["settings", "show"]]
    case("settings", "A step fills the file of the settings and keeps what the user wrote; one that is no JSON stops a step and a run.", {
        "a value of the user": {"files": settings(schema_version=1, worker={"timeout_seconds": 90}), "calls": [STEP, look, STEP, look]},
        "it is looked at, cleaned and filled": {"calls": [
            home, *shows, home, clean, home, {"sh": f"cat {path}"}]},
        "the first step makes it": {"calls": [home, STEP, home, {"sh": f"cat {path}"}, *shows]},
        "a value of the user, and what the commands say of it": {"files": settings(worker={"timeout_seconds": 90}), "calls": [
            home, *shows, ["--json", "--timeout", "120", *shows[0][1:]], home, {"sh": f"cat {path}"}, STEP, {"sh": f"cat {path}"}]},
        "a key that nobody knows": {"files": settings(bogus={"x": 1}, worker={"timeout_seconds": 90}), "calls": [clean, {"sh": f"cat {path}"}]},
        "a file of a newer release": {"files": settings(_table_generation=99, worker={"timeout_seconds": 90}, bogus=1), "calls": [
            {"sh": f"cp {path} before"}, clean, {"sh": f"cmp {path} before && echo the same file"}, *shows, STEP,
            {"sh": f"cmp {path} before && echo the same file; cat {path}"}, WORKERS]},
        "no JSON": {"files": {path: "{not json\n"}, "calls": [STEP, RUN, {"sh": f"cat {path}"}, WORKERS]},
    }, {"claude": WORK})


def functional_cases(quick):
    """The functional review: the tester runs, the Workflow is given its results, and what follows."""
    files = {**views.ACCEPTANCE, "home/.config/workflow-controller/settings.json": {
        "notifications": {"timeout_seconds": 1, "attempts": 1, "retry_seconds": 1}, "functional": {"automated": True}}}

    def checklist(flows):
        return {"repo/docs/ACTIVE_MILESTONE.md": "# M\n\n## Functional review checklist\n\n" + "".join(f"{n}. Flow {n}.\n" for n in range(1, flows + 1))}

    def tested(entries):
        return f"results '{entries}'\nwindow five_hour allowed 1900000000 0.25; result \"All flows ran.\" \"$thought\"\n"
    def flows(*ends):
        return "; ".join(f"entry flow-{number} {end}" for number, end in enumerate(ends, 1))

    def at(row, name, role, command, **more):
        return next_actions({"row": row, "action": action(name, role, command), **more})
    wanted = next_actions({**views.FUNCTIONAL, "reason": {"code": "functional_evidence_needed", "text": "the gate awaits functional evidence"}})
    accepts = at("38h", "acceptance.satisfy", "validator", "/satisfy-gate acceptance wi-1", disposition="validation", policy=views.POLICY)
    applies = at("38", "functional.apply_findings", "applier", "/apply-functional-review wi-1")
    reviews = at("27", "implementation.review.local", "independent_reviewer", "/review-implementation wi-1")
    decides = next_actions({**GATE, "row": "38i", "action": action("acceptance.approve", "user", "/accept-milestone wi-1", True),
                            "reason": {"code": "findings_unresolved", "remedy": "decide", "text": "the flow failed and nothing changed"}})
    #: The worker that applies the findings commits a repair; the other ones change nothing.
    repairs = ("case $task in */apply-functional-review*) echo repair $n >> src.txt; GIT_AUTHOR_DATE=\"$((1767000000 + n)) +0000\" "
               "GIT_COMMITTER_DATE=\"$((1767000000 + n)) +0000\" git -c user.name=t -c user.email=t@invalid commit -q -m \"Repair $n\" src.txt ;; esac\n" + WORK)
    testers = {"sh": "echo workers: $(cat work/n 2>/dev/null || echo 0), testers: $(cat tester/count 2>/dev/null || echo 0)"}
    findings = {"sh": "cat repo/docs/FUNCTIONAL_REVIEW.md"}
    commits = {"sh": "git -C repo log --format=%s"}
    common = {"claude": repairs, "flow": wanted, "hub": "up"}
    fails = tested(flows("failed defect"))
    case("functional-closes", "The tester of the Controller answers the gate: a pass is accepted by the policy, a failure goes to the applier and is tested again.", {
        "every flow passes": {"tester": tested(flows("passed")), "files": {**files, **checklist(1)},
                              "stages": [accepts, next_actions(DONE)], "calls": [STEP, {"sh": "ls repo/docs"}, stage(1), STEP, stage(2), RUN, testers]},
        "a flow fails, is repaired and passes": {
            "tester": f"if [ $n = 1 ]; then {tested(flows('passed', 'failed defect'))}else {tested(flows('passed', 'passed'))}fi\n",
            "files": {**files, **checklist(2)}, "stages": [applies, reviews, wanted, accepts, next_actions(DONE)],
            "calls": [STEP, findings, stage(1), STEP, commits, testers, stage(2), STEP, stage(3), STEP, stage(4), STEP, stage(5), RUN, testers]},
        "the flow fails again with the same words": {
            "tester": fails, "files": {**files, **checklist(1)}, "stages": [applies, wanted, applies],
            "calls": [STEP, {"sh": "cp repo/docs/FUNCTIONAL_REVIEW.md first"}, stage(1), STEP, stage(2), STEP,
                      {"sh": "cmp -s first repo/docs/FUNCTIONAL_REVIEW.md && echo the same findings || echo other findings"}, stage(3), STEP, commits, testers]},
    }, common, seconds=300)
    case("functional-stops", "Where the functional review stops for a person, and no tester runs again.", {
        "the applier changes nothing": {
            "tester": fails, "claude": WORK, "files": {**files, **checklist(1)}, "stages": [applies, decides],
            "calls": [STEP, stage(1), STEP, testers, stage(2), STEP, commits, testers]},
        "the Workflow still wants evidence": {"tester": tested(flows("passed")), "files": {**files, **checklist(1)}, "calls": [STEP, STEP, testers]},
        "three rounds fail": {"tester": fails, "files": {**files, **checklist(1)}, "stages": [applies, wanted] * 3, "calls": [
            *[call for number in (1, 3, 5) for call in (STEP, stage(number), STEP, stage(number + 1))], STEP, commits, testers]},
    }, common, seconds=300)
    off = {**files, "home/.config/workflow-controller/settings.json": {
        "notifications": {"timeout_seconds": 1, "attempts": 1, "retry_seconds": 1}, "functional": {"automated": False}}}

    def text(body):
        return {"tester": tested(flows("passed")), "files": {**files, "repo/docs/ACTIVE_MILESTONE.md": "# M\n\n## Functional review checklist\n\n" + body},
                "calls": [STEP, {"sh": "ls rt | grep -vxE 'binary|source'"}, testers]}
    case("functional-no-run", "The functional review without a tester, with flows that cannot run, and with a checklist that nobody can read.", {
        "the setting is off": {"tester": tested(flows("passed")), "files": {**off, **checklist(1)}, "calls": [STEP, STEP, testers]},
        "no flow can run here": {
            "tester": "(cd \"$clone\" && gh pr list) > /dev/null 2>&1\n" + tested(flows(*["failed environment"] * 3)), "files": {**files, **checklist(3)},
            "calls": [STEP, {"sh": "ls repo/docs"}, testers]},
        "no flow in the checklist": text("Check that it works somehow.\n"),
        "a table with a name that is no flow": text("| flow | do | expect |\n|---|---|---|\n| A | do | ok |\n| long | no | label |\n"),
        "a heading and a line of another form": text("### A. One\ngo\n\n**B. Two.** x\n"),
    }, common, seconds=300)
    kept = {"sh": "git -C repo status --porcelain; git -C repo rev-parse HEAD; git -C repo for-each-ref; cat repo/src.txt; "
                  "[ -e \"$(cat tester/tmp)\" ] && echo its folder for sockets is there || echo its folder for sockets is gone"}

    def isolated(before):
        return {"tester": 'echo "$TMPDIR" > "$here/tmp"\n' + before + tested(flows("passed")), "files": {**files, **checklist(1)}, "calls": [STEP, kept]}
    case("functional-isolation", "What a tester does to its clone, to a copy of it and to its home, and what is recorded then.", {
        "an honest one": isolated('seen "$(cat "$settings")"\n'),
        "it edits the checklist and the source, and restores them": isolated("edit docs/ACTIVE_MILESTONE.md; edit src.txt\n"),
        "it edits a copy": isolated('cp -a "$clone" "$TMPDIR/copy"; echo edited > "$TMPDIR/copy/src.txt"; seen "the copy has: $(cat "$TMPDIR/copy/src.txt")"\n'),
        "it changes its clone": isolated('echo edited > "$clone/src.txt"\n'),
        "it leaves a session": isolated('mkdir -p "$CLAUDE_CONFIG_DIR/projects/x"; echo {} > "$CLAUDE_CONFIG_DIR/projects/x/s.jsonl"\n'),
    }, common, seconds=300)


# ------------------------------------------------------------- the milestone on its branch

STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
PLAN = "# Plan\n\nPull request title: `feat: add the thing`\n\nThe plan.\n"
POLICY = {"land": "Policy", "as": "policy", "edit": []}


def asks(name, phase, item="wi-1", moves=True):
    """The Workflow asks for the action `name` for an item in `phase`, and says of its worker that it made progress there."""
    def basis(phase):
        return {"work_item_id": item, "state_revision": 4, "state_identity": f"sha256:{phase.lower()}", "phase": phase, "head": None, "checkpoints": {}}
    found = json.loads(json.dumps({**ANSWER, **ANSWERS[name]}).replace("wi-1", item))
    if found.get("basis") is not None:
        found["basis"] = basis(phase)
    end = {"phase": phase, "state_identity": f"sha256:{phase.lower()}"}
    return {"next-action": [{"result": found}], "reconcile": [{"result": {"class": "progress", "from": end, "to": end, "basis": basis(phase)}}]}


def entry(phase, item="wi-1", **more):
    return {"work_item_id": item, "phase": phase, "governing_workflow_version": "2.2", "checkpoints": {}, "parent_work_item_id": None,
            "plan_path": f"plans/{item}.md", **more}


#: What each worker does: the planner writes the next plan and its item, the implementer commits a checkpoint; a reviewer nothing.
TEAM = r"""commit() { git add -A && GIT_AUTHOR_DATE="$((946700000 + 60 * n)) +0000" GIT_COMMITTER_DATE="$((946700000 + 60 * n)) +0000" \
    git commit -q --no-verify --cleanup=verbatim -m "$1"; }
case $task in
    */milestone-plan*)
        item=wi-1; [ -e plans/wi-1.md ] && item=wi-2
        mkdir -p plans; printf '%s' '@PLAN@' > plans/$item.md
        printf '%s\n' '@STATE@' | sed "s/@ITEM@/$item/g; s/@BASE@/$(git rev-parse HEAD)/" > @FILE@ ;;
    */milestone-implement*)
        point=CP$n; echo $point >> src.txt
        commit "Complete $point

Workflow-Checkpoint: $point
Workflow-Work-Item: wi-1" ;;
esac
turn; eof
""".replace("@PLAN@", PLAN).replace("@FILE@", STATE).replace("@STATE@", json.dumps(
    {"schema_version": 1, "active_work_item_id": "@ITEM@", "work_items": {"@ITEM@": entry("PLANNING", "@ITEM@", base_commit="@BASE@")}}))
APPROVED = {"act": [
    {"items": {"wi-1": {"phase": "IMPLEMENTING", "plan_approval": {"approval_id": "PLAN-1"}}}},
    {"commit": "repo", "as": "approval", "files": {}, "message": "Approve wi-1\n\nWorkflow-Work-Item: wi-1\nWorkflow-Plan-Approval: PLAN-1\n"}]}
#: What the Workflow asks for in a milestone, one after the other.
MILESTONE = [asks("start", "PLANNING"), asks("review-plan", "PLANNING"), asks("human", "PLANNING"), asks("checkpoint", "IMPLEMENTING"),
             asks("review-implementation", "IMPLEMENTING"), asks("human", "IMPLEMENTING"), asks("complete", "MILESTONE_COMPLETE"),
             asks("start", "PLANNING"), asks("review-plan", "PLANNING", "wi-2")]


def milestone(merge):
    """The milestone, from the trunk to the merge of a person and to the next one."""
    return [STEP, stage(1), STEP, stage(2), STEP, APPROVED, stage(3), STEP, STEP, stage(4), STEP, stage(5), STEP,
            {"act": [{"accept": "wi-1", "as": "accepted"}]}, stage(6), STEP, {"act": [{"edit": 1, "checks": [["validate", "pass"]]}]}, STEP,
            {"act": [merge]}, stage(7), STEP, stage(8), STEP, WORKERS]


#: Every file of the target, of its origin, of the runtime folder and of the home folder with its mode and its bytes, the
#: branches of both repositories and the pull requests, before and after the commands that only look. Not counted are the files
#: of locks, and what the scene itself touches before each call: `identity.json`, and the times of the files, which are in Git's index.
FILES = "find repo origin.git home rt -not -type d -not -name '*.lock' -not -path repo/.git/index -not -path rt/identity.json"
LISTED = (f"{{ {FILES} -printf '%p %m %l\\n' | sort; {FILES} -type f -exec sha256sum {{}} + | sort -k 2; "
          "for at in repo origin.git; do git -C $at rev-parse HEAD; git -C $at for-each-ref; done; cat forge.json 2>/dev/null || true; } > ")
LOOKED = [{"sh": LISTED + "listed"}, *SEEN, {"sh": LISTED + "listed.after; if [ $(wc -l < listed) -gt 100 ] && cmp -s listed listed.after; then echo nothing changed; else diff listed listed.after; true; fi"}]


def branch_cases():
    common = {"branch": [POLICY], "claude": TEAM, "flow": MILESTONE[0], "stages": MILESTONE[1:], "hub": "up"}
    merge = {"merge": 1, "as": "merge", "method": "merge"}
    case("milestone", "A milestone on its branch: the plan on the trunk, the branch, the draft, the work, the acceptance, the merge of a person and "
         "the next milestone; a merge commit.", {"a merge commit": {"calls": milestone(merge)}}, common, seconds=600)
    case("branch-views", "The commands that only look change nothing on a branch with a pull request, up to the gate before the merge.", {
        "at each phase of a milestone": {"calls": [
            *LOOKED, STEP, stage(1), *LOOKED, STEP, stage(2), *LOOKED, STEP, APPROVED, stage(3), *LOOKED, STEP, *LOOKED, STEP, stage(4),
            *LOOKED, STEP, stage(5), *LOOKED, STEP,
            {"act": [{"accept": "wi-1", "as": "accepted"}]}, stage(6), *LOOKED, STEP, *LOOKED, {"act": [{"edit": 1, "checks": [["validate", "pass"]]}]}, *LOOKED, STEP, *LOOKED, WORKERS]}},
        {key: common[key] for key in ("branch", "claude", "flow", "stages")}, seconds=600)
    held = 'if [ $n = 2 ]; then mkfifo "$here/fifo"; init; read -r go < "$here/fifo"; words; result; exit; fi\n'
    case("killed-branch", "The Controller is killed while a worker runs on the branch: the branch stays bound, and `resume` and a run go on there.", {
        "the worker ends by itself": {"claude": held + TEAM, "stages": [asks("review-plan", "PLANNING"), asks("human", "PLANNING")], "calls": [
            STEP, stage(1), {"args": STEP, **LOST}, LOCK, BOUND, STEP, {"sh": "echo go 1<> work/fifo; sleep 2"}, LOCK, stage(2), ["resume", "repo"], LOCK, BOUND,
            ["resume", "repo"], RUN, BOUND, WORKERS]}},
        {key: common[key] for key in ("branch", "flow")}, seconds=600)

    #: The step that makes the branch is killed; each program is the last one before, or the first one after, what it writes.
    places = {
        "before the run has a record": {"after": "git config --list *", "nth": 2},
        "after the run has a record": {"before": "git -C * rev-parse --absolute-git-dir"},
        "before the branch has a record": {"after": "git -C * remote get-url -- origin"},
        "after the branch has a record, and before it is there": {"before": "git -C * switch -c milestone/wi-1"}}
    [review], [human] = asks("review-plan", "PLANNING")["next-action"], asks("human", "PLANNING")["next-action"]
    goes_on = {**asks("review-plan", "PLANNING"), "next-action": [*[review] * 3, human]}
    # Two jobs of one second have their files in either order.
    records = {"sh": "ls repo/.git/refs/heads/milestone 2>/dev/null; grep -h '\"state\"' rt/repositories/*/milestones/*.json 2>/dev/null; "
                     "for job in rt/jobs/*.json; do grep '^  \"status\"' $job; done | sort; ls rt/runs/*.json | wc -l"}
    case("killed-starting", "The Controller is killed while a step makes the branch, before it has a job: `resume` finds nothing to do, and a run goes on to the gate.", {
        note: {"calls": [STEP, stage(1), {"args": STEP, "kill": place}, LOCK, records, WORKERS, ["resume", "repo"], LOCK, records,
                         stage(2), RUN, records, WORKERS]} for note, place in places.items()},
        {**{key: common[key] for key in ("branch", "claude", "flow")}, "stages": [asks("review-plan", "PLANNING"), goes_on]}, seconds=600)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    cases()
    wanted = {}
    for name, (spec, scene) in FOUND.items():
        wanted[CASES / name / "case.json"] = json.dumps(spec, indent=2, ensure_ascii=False) + "\n"
        wanted[CASES / name / "input/scene.json"] = views.scene_text(scene)
    known = {path.name for path in CASES.glob("c24a1-*")}
    wrong = sorted(str(path.relative_to(CASES)) for path, text in wanted.items() if not path.exists() or path.read_text("utf-8") != text)
    wrong += sorted(known - FOUND.keys())
    if check:
        print("\n".join(wrong) or f"{len(FOUND)} cases are as the generator makes them")
        return 1 if wrong else 0
    for path, text in wanted.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, "utf-8")
    print(f"{len(FOUND)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
