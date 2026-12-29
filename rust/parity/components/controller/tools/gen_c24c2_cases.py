#!/usr/bin/env python3
"""Write the c24c2-* cases: lifecycles over several whole commands.

    gen_c24c2_cases.py           write every case.json and input/scene.json
    gen_c24c2_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. `adapters/cli_lifecycle_wrappers.py` makes the scenes
and says what a run holds; the answers of the Workflow and the records are those of `gen_c23b_cases.py` and `gen_c23d_cases.py`.
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "adapters"))
import gen_c23b_cases as views
from gen_c23b_cases import (
    CASES, DEAD, ENDED, FIRST, LIFECYCLE, NOTHING, PYTHON, RUST, SLOW, WORKER, items, record, settings, state)

START = ["{PYTHON}", "{COMPONENT}/adapters/cli_lifecycle_wrappers.py", "scene.json"]
FOUND = {}


#: What a case needs of its machine.
LOCKS = " It needs the first PID namespace: in another one `/proc/locks` does not say who has a lock, and the program says so."


#: Slow cases: each gets a limit of its own (`../test_limits.py`).
LIMITED = frozenset((
    "give-up", "give-up-files", "give-up-refused", "lost-bracket", "lost-detached", "lost-step", "lost-waiting",
    "notices-branch", "other-boots",
))


def case(label, note, runs, common=None, defect=None):
    name = f"c24c2-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True,
            "argv": {"python": [*START, *PYTHON], "rust": [*START, *RUST]}}
    if defect:
        spec["defect"] = defect
    if label in LIMITED:
        spec["timeout"] = 300
    text = json.dumps({"common": common or {}, "runs": [{"note": note, **run} for note, run in runs.items()]})
    FOUND[name] = spec, json.loads(text.replace("c23b-", "c24c2-"))


WORK = "turn; eof\n"
STEP, RUN, RESUME = ["step", "repo"], ["run", "repo"], ["resume", "repo"]
NO_PROGRESS = {"reconcile": [{"result": NOTHING}]}
LOG, RELEASE = {"sh": "python3 lost.py log"}, {"sh": "python3 lost.py release"}


# ------------------------------------------------------- a Controller that is lost

#: The first worker waits; the Controller is killed once the record and the log have its worker.
WAITS = "[ $n = 1 ] && held; turn; eof\n"
SPAWNED = "[ -e work/ready ] && grep -q worker_spawned rt/jobs/*/events.jsonl && grep -q '\"worker_process\"' rt/jobs/*.json"
#: The same for the second job of a scene, whose first one has both already.
SECOND = ("[ -e work/ready ] && [ $(grep -l worker_spawned rt/jobs/*/events.jsonl | wc -l) = 2 ] && "
          "[ $(grep -l '\"worker_process\"' rt/jobs/*.json | wc -l) = 2 ]")
LOSE = {"args": STEP, "when": SPAWNED, "then": "kill -KILL $(cat work/side)"}


def lost_cases():
    case("lost-step", "The Controller of a step is killed while its worker runs: the worker holds the target until it ends, then "
         "`resume` ends the job, and the next step starts one worker.", {
             "nothing was done": {"flow": NO_PROGRESS, "calls": [LOSE, STEP, RUN, LOG, RELEASE, RESUME, LOG, RESUME, STEP]},
             "the work was done": {"calls": [LOSE, RELEASE, RESUME, STEP]},
             "the first milestone": {"files": items(), "flow": FIRST, "calls": [LOSE, STEP, RELEASE, RESUME, STEP]},
         }, {"claude": WAITS})
    case("lost-step-given-up", "The same, and a person gives the job up instead: the numbers of its events go on from the record, "
         "also for a second job of the same target.", {
             "given up": {"flow": NO_PROGRESS, "calls": [LOSE, RELEASE, ["resume", "--abandon", "$id2", "repo"], LOG, STEP]},
             "a second one, given up": {"claude": "[ $n = 3 ] || held; turn; eof\n", "calls": [
                 LOSE, RELEASE, RESUME, {"sh": "rm work/ready"}, {**LOSE, "when": SECOND}, RELEASE,
                 ["resume", "--abandon", "$id4", "repo"], LOG]},
         }, {"claude": WAITS})


def see(*words):
    return {"sh": "; ".join(f"python3 lost.py {word}" for word in words)}


GO = "python3 lost.py go"
WAITING = "[ -e work/ready ] && grep -q '\"state\": \"WAITING\"' rt/jobs/*.json"
ATTACHED = "python3 lost.py attached"


def lose(when=WAITING):
    return {"args": STEP, "when": when, "then": "kill -KILL $(cat work/side)"}


#: The commands that the record of the lost Controller names, and the first event after its last one.
FIRST_SEEN = """import glob, json
kept = json.load(open("kept"))
[log] = glob.glob("rt/jobs/*/events.jsonl")
print("lost with", [one.get("command_uuid") for one in kept["worker_state"]["waiting_on"]["command_lifecycles"]])
event = next(event for event in map(json.loads, open(log)) if event["seq"] > kept["event_seq"])
print("then", event["event"], "names", event.get("command_lifecycles"))
[record] = glob.glob("rt/jobs/*.json")
print("at the end", [[one["command_uuid"], one["state"]] for one in
                     json.load(open(record))["worker"]["stream_diagnosis"]["command_lifecycles"]])
"""


def named(program):
    """Waits until the last process in the background has become `program`. It starts no process that a scan could see."""
    return f'until read -r _name < /proc/$!/comm && [ "$_name" = {program} ]; do :; done; '


def waiting_cases():
    task = "turn begun a; held; notified a; eof\n"
    case("lost-waiting", "The Controller is killed while its worker waits for a task in the background: the next one watches the "
         "worker to its end, and a third one is refused meanwhile." + LOCKS, {
             "watched to its end": {"calls": [
                 lose(), STEP, RUN, ["status"], see("copy c24c2-other"),
                 {"args": RESUME, "when": ATTACHED, "during": [["status"], RESUME, {"sh": "grep '\"status\"' rt/jobs/c24c2-other.json"}],
                  "then": GO}, see("anchor")]},
             "the anchor is lost too": {"flow": NO_PROGRESS, "calls": [lose(), RELEASE, RESUME]},
             "the anchor is lost too, and the state is not valid": {"flow": {"reconcile": [{"result": {
                 "class": "invalid", "invalid_reasons": [{"code": "bundle_missing", "text": "there is no bundle"}]}}]},
                 "calls": [lose(), RELEASE, RESUME]},
             "a Ctrl-C": {"calls": [{"args": STEP, "when": WAITING, "then": "INT"}, ["status"], ["explain", "repo"], see("anchor")]},
         }, {"claude": task})
    case("lost-group", "The worker of a lost Controller is ended, but not what it started: the job cannot be given up until that "
         "ended too, and then the anchor is ended with it.", {
             "given up": {"claude": "sleep 300 > /dev/null 2>&1 & " + named("sleep") + task, "calls": [
                 lose(), see("worker"), ["resume", "--abandon", "$id2", "repo"], see("seen", "anchor", "group"),
                 ["resume", "--abandon", "$id2", "repo"], see("anchor")]},
         })
    # A scan that sees a program on its way to be the daemon takes that for a tool. The first scan comes with the first turn.
    # The daemon is a shell, which does not look at the name it is started with as some versions of `sleep` do. Its script,
    # the file `300`, waits for a pipe that nobody opens; the end of the scene ends it.
    daemon = "(cd $here/.. && exec setsid gpg-agent 300) > /dev/null 2>&1 & " + named("gpg-agent")
    case("lost-daemon", "A daemon that the worker left is named by its command line, and is not waited for.", {
        "of a key": {"files": {"300": "read -r _ < held\n"}, "sh": "ln -s /bin/sh bin/gpg-agent; mkfifo held", "claude": daemon + task, "calls": [
            {"args": STEP, "when": "grep -q '\"pattern\": \"gpg-agent\"' rt/jobs/*.json && " + WAITING,
             "during": [see("seen"), ["status"]], "then": GO}]},
    })
    short = ["resume", "--drain-timeout", "1", "repo"]
    tool = f"sleep 300 > /dev/null & echo ready $!; WAIT; echo '{views.SUCCESS}' >> said/stdout"
    # The two processes of the scene do not start in the same tick of the clock: a start is told apart by it.
    let_go = views.attached("sleep 0.05; echo ready")
    let_go["processes"]["t"] = {}
    let_go["files"]["said/stdout"] += views.SUCCESS + "\n"
    [name] = let_go["records"]
    let_go["records"][name]["set"].update(drain_detached_at="2026-01-02T03:00:06Z", drain_detach_seconds=1, worker_state=state(
        "DRAINING", turns=1, owned_processes_seen_count=1,
        owned_processes=[{"process": "t", "with": {"source": "adopted", "cmdline": "sleep 300"}}]))
    case("lost-detached", "A process outlives the worker for longer than the bound: `resume` leaves the job to it, a second one "
         "waits again and leaves it again, and a third ends the job once the process is gone." + LOCKS, {
             "a tool of the worker": {**views.anchored(tool), "calls": [
                 short, see("seen"), ["status"], STEP, short, see("seen", "log", "owned"), RESUME]},
             "a process that the worker let go": {
                 **let_go, "calls": [STEP, short, see("seen"), {"sh": "python3 lost.py end $pid:t"}, RESUME]},
         }, {"claude": WORK})
    first = "clock; turn wakeup w1 0; "
    opened = "[ -e work/ready ] && tail -n 1 rt/jobs/*/worker.stdout | grep -q '%s' && " + WAITING
    watch = [{"args": RESUME, "when": ATTACHED, "then": GO}, see("seen")]
    fired = [{"sh": GO + "; until [ -e work/fired ]; do sleep 0.05; done"}, RESUME, see("seen")]
    case("lost-bracket", "The Controller is killed around the fire of a wakeup: the next one goes on from the stream.", {
        "open, before its turn": {"claude": first + "bracket c1 started; held; turn stop w2 0; bracket c1 completed; eof\n",
                                  "calls": [lose(opened % "command_lifecycle"), *watch]},
        "open, after its turn": {"claude": first + "bracket c1 started; turn stop w2 0; held; bracket c1 completed; eof\n",
                                 "calls": [lose(opened % '"type":"result"'), *watch]},
        "opened and closed while nobody watched": {"claude": first + 'held; fire c1 stop w2 0; echo > "$here/fired"; eof\n',
                                                   "calls": [lose(), *fired]},
        "started twice while nobody watched": {
            "claude": first + 'held; bracket c1 started; fire c1 stop w2 0; echo > "$here/fired"; eof\n', "calls": [lose(), *fired]},
    })
    before = {"sh": "cp rt/jobs/*.json kept"}
    first_seen = {"sh": "python3 first.py"}
    case("lost-bracket-seen", "The Controller is killed while a command is open, before its turn and after it: what the next one "
         "first writes of the worker names that command.", {
             "open, before its turn": {
                 "claude": first + "bracket c1 started; held; turn stop w2 0; bracket c1 completed; eof\n",
                 "calls": [lose(opened % "command_lifecycle"), before, watch[0], first_seen]},
             "open, after its turn": {
                 "claude": first + "bracket c1 started; turn stop w2 0; held; bracket c1 completed; eof\n",
                 "calls": [lose(opened % '"type":"result"'), before, watch[0], first_seen]},
         }, {"files": {"first.py": FIRST_SEEN}})
    # The worker writes a second after its start is noted, so that the time it ran, which a later Controller takes from the
    # last write, is never before its start.
    case("lost-draining", "The Controller is killed while a tool of the worker, which has ended, still runs: the next one waits for it.", {
        "a tool that ends by itself": {
            "claude": "setsid sh -c 'read go < \"$0/go\"' \"$here\" > /dev/null 2>&1 & sleep 1.1; turn; eof\n", "calls": [
                lose("grep -q '\"state\": \"DRAINING\"' rt/jobs/*.json"), see("seen"),
                {"args": RESUME, "when": ATTACHED, "during": [see("seen")], "then": GO}]},
    })
    case("lost-settling", "The Controller is killed while a wakeup settles that was matched with the wrong command; the right one begins "
         "only under the next Controller, and the job fails.", {
             "the wrong command": {
                 "claude": "clock; both() { wakeup w1 0; begun a; }; turn both; bracket c0 started; notified a; "
                           "bracket c0 completed; held; fire c1 stop w2 0; eof\n",
                 "calls": [lose(WAITING + " && grep -q fire_matched rt/jobs/*.json"), see("seen"), *watch]},
         })
    case("lost-ending", "The Controller is killed after it ended the session, or stopped by the Workflow before the last write.", {
        "the worker had not ended yet": {"claude": 'sleep 1.1; turn; eof; echo > "$here/ready"; read go < "$here/go"\n', "calls": [
            lose("[ -e work/ready ] && grep -q '\"state\": \"ENDING\"' rt/jobs/*.json"), see("seen"),
            {"args": RESUME, "when": ATTACHED, "then": GO}]},
        "a resume while the Workflow judges the job": {
            "claude": WORK, "flow": {"reconcile": [{"sh": "touch asked; until [ -e let ]; do sleep 0.05; done", "result": {}}]},
            "calls": [{"args": STEP, "when": "[ -e asked ]", "during": [
                {"sh": "cp rt/jobs/*.json kept; python3 lost.py seen"}, RESUME, {"sh": "cmp rt/jobs/*.json kept && echo the record is as it was"}],
                "then": "touch let"}]},
    })
    case("lost-records", "Records of a lost Controller that no command can make at will.", {
        "the worker was never recorded": {
            "processes": {"t": {"tag": "$tag-s"}}, "flow": NO_PROGRESS,
            "records": record("c24c2-a", worker_state=state("STARTING"), ownership_tag="$tag-s"),
            "calls": [RESUME, {"sh": "python3 lost.py end $pid:t"}, RESUME]},
        "a tool of a job that ended": {
            "processes": {"w": {"sh": SLOW}, "t": {"tag": "$tag-t"}},
            "records": record("c24c2-a", "completed", **ENDED, ownership_tag="$tag-t", worker_state=state("ENDED")),
            "calls": [RESUME, {"sh": "python3 lost.py end $pid:t"}, RESUME, {"sh": "python3 lost.py end $pid:w"}, RESUME]},
        "wakeups settled without the end of the stream": {
            **DEAD, "records": record("c24c2-a", **ENDED, worker_state=state("WAITING"), settled_wakeups=["t1"]), "calls": [RESUME]},
    })


def turn_lines(text, *between):
    """A turn of a stream that is not written by a worker of the scene."""
    line = {"session_id": "s"}
    said = {"type": "assistant", "parent_tool_use_id": None, "timestamp": "2026-01-02T03:01:01.250Z", **line}
    return [{"type": "system", "subtype": "init", "cwd": "/r", "model": "fake", "tools": ["Bash"], **line},
            {**said, "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}},
            *({**said, **more} for more in between), json.loads(views.SUCCESS)]


def ended(lines, **facts):
    """The record and the stream of a worker whose Controller was lost after it ended the session, with what it had declared."""
    text = "".join(json.dumps(line) + "\n" for line in lines)
    streams = {"stdout_path": "$root/said/stdout", "stderr_path": "$root/said/stderr",
               "events_path": "$root/rt/jobs/c24c2-a/events.jsonl", "format": "stream-json"}
    return {"records": record("c24c2-a", **ENDED, worker_state=state("ENDING"), ending_offset=len(text), worker_streams=streams, **facts),
            "files": {"said/stdout": text, "said/stderr": ""}}


def declared_cases():
    use = {"type": "tool_use", "id": "w1", "name": "ScheduleWakeup", "input": {"delaySeconds": 60, "reason": "r", "prompt": "p"}}
    told = {"type": "tool_result", "tool_use_id": "w1", "content": "Next wakeup scheduled for 00:00:00 (in 60s).", "is_error": False}
    first = turn_lines("ok", {"message": {"role": "assistant", "content": [use]}}, {
        "type": "user", "timestamp": "2026-01-02T03:00:00.250Z", "message": {"role": "user", "content": [told]},
        "tool_use_result": {"scheduledFor": 1767322860250, "clampedDelaySeconds": 60, "wasClamped": False}})
    bracket = [{"type": "command_lifecycle", "command_uuid": "c1", "state": word, "session_id": "s"} for word in ("started", "completed")]
    fired = [*first, bracket[0], *turn_lines("woken"), bracket[1]]
    late = "2026-01-02T03:00:06Z"
    case("lost-declared", "What a lost Controller had declared of a worker is in the record of the job, and the next one judges the "
         "stream with it; without it the same stream has another end.", {
             "a wakeup that settled": ended(fired, settled_wakeups=["w1"]),
             "the same stream, and nothing declared": ended(fired),
             "a wakeup that never came": ended(first, wakeup_overdue_declared_at=late),
             "the same stream of it, and nothing declared": ended(first),
             "a command that never ended": ended(fired[:-1], command_lifecycle_overdue_declared_at=late,
                                                 command_lifecycle_overdue_command_uuid="c1"),
             "the same stream of that, and nothing declared": ended(fired[:-1]),
         }, {**DEAD, "calls": [RESUME]})


# ------------------------------------------------- jobs that only a person can end

def give(name="c24c2-a", *more, target="repo"):
    return ["resume", "--abandon", name, *more, target]


SURE = "--acknowledge-unverifiable-worker"
HELD_LOCK = {"lifecycle_lock": {"path": "$root/repo/.git"}}


def given_up_cases():
    names = ["../identity", "../handoff", "../kept", "abandoned/old", "$root/rt/jobs/c24c2-real", "/etc/passwd", ".", "..", "", "no-such-stem",
             "link", "c24c2-real.json"]
    stops = "A job that `resume` cannot end stops every step, until a person gives it up; then one worker starts."
    case("give-up", stops, {
        "a job that nobody looked at": {"records": record("c24c2-a"), "calls": [STEP, give(), RESUME, STEP]},
        "its work item is gone": {"records": record("c24c2-a", work_item_id="gone"), "calls": [STEP, RESUME, give(), RESUME, STEP]},
        "an unknown status": {"records": record("c24c2-a", status="WEIRD"), "calls": [STEP, RESUME, give(), RESUME, STEP]},
    }, {"claude": WORK})
    case("give-up-files", "The same for a file of the jobs that is no record: it is set aside, from any target.", {
        "no JSON, from another target": {
            "files": {"rt/jobs/c24c2-a.json": {"hex": b"{not json at all \xff".hex()}}, "sh": "cp -a repo other",
            "calls": [STEP, RESUME, give(target="other"), {"sh": "od -c rt/jobs/abandoned/c24c2-a.json | head -2"}, RESUME,
                      ["resume", "other"], STEP, ["step", "other"]]},
        "a file that nobody can read": {"records": record("c24c2-a"), "flow": NO_PROGRESS, "sh": "chmod 0 rt/jobs/c24c2-a.json", "calls": [
            STEP, RESUME, give(), {"sh": "ls rt/jobs; chmod 600 rt/jobs/c24c2-a.json"}, RESUME]},
        "another format": {"records": record("c24c2-a", schema_version=99), "calls": [STEP, RESUME, give(), RESUME, STEP]},
    }, {"claude": WORK})
    case("give-up-refused", "What nobody can give up: the job of a newer Controller, and a name that is no open job of the folder.", {
        "a newer Controller": {"records": record("c24c2-a", controller_generation=99), "calls": [STEP, RESUME, give(), STEP]},
        "names that are no open job": {
            "records": record("c24c2-real"), "files": {"rt/handoff.json": {"pending": True}, "rt/kept.json": {"kept": True},
                                              "rt/jobs/abandoned/old.json": "{not json"},
            "sh": "ln -s ../kept.json rt/jobs/link.json", "calls": [give(name) for name in names]},
    }, {"claude": WORK})

    case("give-up-ended", "A job that has its end is not given up.", {
        "a job that failed": {"records": record("c24c2-a", "completed", status="FAILED"), "calls": [give(), RESUME]},
    }, {"claude": WORK})

    def worker(name, process="w", **other):
        return record(name, worker_process={"process": process, "with": other} if other else {"process": process}, **HELD_LOCK)
    there = {"boot_id": "boot-there", "hostname": "host-b", "machine_id": "m-b"}
    both = {"w": WORKER["processes"]["w"], "d": DEAD["processes"]["w"]}
    # A process that carries the mark of the job holds it, whatever the boot or the machine of the record. Without the mark
    # the boot and the machine decide.
    plain = {"processes": {"w": {key: value for key, value in WORKER["processes"]["w"].items() if key != "tag"}}}
    unmarked = ", and its process has no mark"

    def twice(name, scene):
        """The scene with a process that carries the mark, and the same with one that does not."""
        bare = {**scene, "processes": {**scene["processes"], **plain["processes"]}}
        return {name: scene, name + unmarked: bare}
    case("other-boots", "The worker of a record is looked for only when the record is of this boot of this machine.", {
        **twice("another boot", {**WORKER, "records": {**worker("c24c2-a", boot_id="boot-old"), **worker("c24c2-b", boot_id="boot-old")},
                                 "calls": [give("c24c2-b"), RESUME, STEP]}),
        **twice("no boot in the record", {
            "processes": both, "records": {**worker("c24c2-a", boot_id=None), **worker("c24c2-d", "d", boot_id=None)},
            "calls": [RESUME, give(), give("c24c2-a", SURE), RESUME]}),
        **twice("another machine", {**WORKER, "records": worker("c24c2-a", **there),
                                    "calls": [STEP, RESUME, give(), give("c24c2-a", SURE), STEP]}),
    }, {"claude": WORK, "flow": NO_PROGRESS})
    case("other-machines", "A machine is its name and its id together; and a refusal names the group of a worker only when it is "
         "known to be of this boot.", {
        **twice("another machine id", {**WORKER, "records": worker("c24c2-a", boot_id="boot-old", machine_id="m-b"), "calls": [RESUME, give()]}),
        **twice("no machine id in the record", {**WORKER, "records": worker("c24c2-a", boot_id="boot-old", machine_id=None),
                                                "calls": [RESUME, give()]}),
        **twice("the lock is held, after another boot", {"processes": {**WORKER["processes"], "h": LIFECYCLE},
                                                         "records": worker("c24c2-a", boot_id="boot-old"), "calls": [STEP, RESUME, give()]}),
        "the lock is held, and the worker runs": {"processes": {**WORKER["processes"], "h": LIFECYCLE}, "records": worker("c24c2-a"),
                                                  "calls": [STEP, RESUME, give()]},
    }, {"claude": WORK, "flow": NO_PROGRESS})
    logs = {f"rt/jobs/c24c2-{name}/events.jsonl": '{"v": 1, "seq": 99}\n' for name in "ab"}
    pipes = ("mkdir -p rt/runs/r1 rt/jobs/c24c2-c; mkfifo rt/runs/r1.json rt/runs/r1/events.jsonl rt/jobs/c24c2-c/events.jsonl "
             "rt/jobs/c24c2-c/worker.stdout rt/jobs/c24c2-c/decision.json")
    case("unread-logs", "No decision about a job reads the logs of the jobs or anything of the runs: a pipe in their place holds "
         "nobody up, and the numbers of the events go on from the record." + LOCKS, {
             "a step, a job given up and a resume": {
                 "records": {**record("c24c2-a", event_seq=2), **record("c24c2-b", event_seq=2), **record("c24c2-c", "finished")},
                 "files": logs, "sh": pipes,
                 "calls": [STEP, ["explain", "repo"], give("c24c2-b"), RESUME, {"sh": "cat rt/jobs/c24c2-a/events.jsonl rt/jobs/c24c2-b/events.jsonl"},
                           {"sh": "python3 lost.py log"}]},
         }, {"claude": WORK, "flow": NO_PROGRESS})


# ------------------------------------------------------------------ what a hub is told

def quick(**more):
    return settings(notifications={"attempts": 1, "retry_seconds": 1, "timeout_seconds": 2, **more})


def notice_cases():
    gate = {"next-action": [{"result": {
        "disposition": "human_gate", "action": views.action("plan.approve", "user", "/approve-review plan wi-1", True),
        "reason": {"code": "plan_needed", "remedy": "read the plan", "text": "a person approves"}, "satisfied_by": "approval"}}]}
    kinds = {"events": {"events": {"step_done": {"enabled": False}, "milestone_planned": {"severity": "CRITICAL"}}}}
    told = {"sh": "cat rt/notifications.jsonl rt/runs/*/notifications.jsonl 2> /dev/null | grep -c '\"status\": *\"sent\"'; "
                  "cat rt/notifications.jsonl rt/runs/*/notifications.jsonl 2> /dev/null | grep -c '\"status\"'"}
    case("notices-step", "What a step tells the hub of the user: the end of its job, once.", {
        "a step that finishes": {"files": quick(), "calls": [STEP, told]},
        "one kind is off and another is louder": {"files": quick(**kinds), "calls": [STEP]},
        "a step that changes nothing": {"files": quick(), "flow": NO_PROGRESS, "calls": [STEP]},
        "a step that fails": {"files": quick(), "flow": NO_PROGRESS, "claude": "turn; eof; echo no >&2; exit 3\n", "calls": [STEP]},
        "the first milestone": {"files": {**items(), **quick()}, "flow": FIRST, "calls": [STEP]},
    }, {"claude": WORK, "hub": True})
    case("notices-gate", "A person is asked once: a second step at the same gate sends the same notice with the same identity, and "
         "the hub knows it.", {
             "the same gate twice": {"files": quick(), "flow": gate, "calls": [STEP, STEP, told]},
         }, {"claude": WORK, "hub": True})
    enabled = [[["milestone_branches", "enabled"], True], [["milestone_branches", "pull_request", "merge_method"], "squash"]]
    remote = {"sh": "git clone -q --bare repo origin.git && cd repo && git remote add origin ../origin.git && git fetch -q origin"}
    case("branch-adopted", "A step on the branch of the milestone adopts it: what it saw of the branch is kept, with the gate "
         "that it found, and the status shows the first without the second. A bind on the trunk keeps nothing.", {
             "on the branch": {"calls": [remote, {"sh": "git -C repo switch -q -c milestone/wi-1"}, STEP, ["status"], ["inspect", "repo"]]},
             "on the trunk": {"calls": [remote, STEP, ["status"], ["inspect", "repo"]]},
         }, {"claude": WORK, "policy": enabled, "files": items("wi-1", **{"wi-1": views.item("wi-1", base_commit="$head")})})
    merges = [*enabled, [["milestone_branches", "pull_request", "auto_merge"], True]]
    pull = {"number": 12, "url": "https://github.com/owner/name/pull/12", "is_draft": False, "head_oid": "$head"}
    ready = {"state": "READY", "accepted_head": "$head", "pr": pull}
    shown = json.dumps({"number": 12, "state": "OPEN", "isDraft": False, "headRefName": "milestone/wi-1", "headRefOid": "@HEAD@",
                        "baseRefName": "main", "isCrossRepository": False, "url": pull["url"], "mergedAt": None, "mergeCommit": None,
                        "title": "feat: it", "body": "", "mergeStateStatus": "@MERGE@"})
    checks = '[{"name": "ci", "state": "S", "bucket": "%s"}]'
    forge = {"sh": "git clone -q --bare repo origin.git && git -C repo remote add origin ../origin.git && printf '%s\\n' '#!/bin/sh' "
                   "'echo \"gh $1 $2\" >> $root/work/log; cd $root; case $2 in view) sed \"s/@MERGE@/$(cat merge)/\" pull ;; "
                   "checks) cat checks ;; *) exit 9 ;; esac' > bin/gh && printf '%s' '" + shown
                   + "' | sed \"s/@HEAD@/$(git -C repo rev-parse HEAD)/\" > pull && mkdir -p work && echo CLEAN > merge && echo '"
                   + checks % "pending" + "' > checks"}

    def become(bucket):
        return {"sh": f"echo '{checks % bucket}' > checks"}
    case("notices-branch", "What a step at the pull request of a milestone tells the hub: nothing while the checks run, a blocker "
         "when they fail, once for each time that they fail, at once when the branch cannot be merged, and once for a refusal." + LOCKS, {
             "the checks run": {"calls": [forge, STEP]},
             "the checks fail, twice": {"calls": [forge, STEP, become("fail"), STEP, STEP, become("pending"), STEP, become("fail"), STEP]},
             "a conflict": {"calls": [forge, become("pass"), {"sh": "echo DIRTY > merge"}, STEP]},
             "a refusal, twice": {"calls": [forge, {"sh": "git -C repo switch -q --detach"}, STEP, STEP, ["explain", "repo"]]},
         }, {"claude": "exit 0\n", "policy": merges, "binding": ready, "hub": True, "files": quick()})
    draft = {word: {"sh": f"sed -i 's/\"isDraft\": [a-z]*/\"isDraft\": {word}/' pull"} for word in ("true", "false")}
    case("notices-branch-draft", "A pull request that is a draft again, with failing checks in between, is another question to the "
         "person each time, also when nothing was pushed.", {
             "a draft, twice": {"calls": [forge, become("pass"), draft["true"], STEP, draft["false"], become("fail"), STEP, draft["true"], STEP]},
         }, {"claude": "exit 0\n", "policy": merges, "binding": ready, "hub": True, "files": quick()})
    old = {"sh": "mkdir -p rt/repositories/$key/milestones/wi-1 && echo '{\"at\": \"2020-01-01T00:00:00Z\", \"event\": \"ready\", "
                 "\"binding_generation\": 1}' > rt/repositories/$key/milestones/wi-1/events.jsonl"}
    case("notices-branch-wait", "A run that waited for the checks as long as it may tells the hub that it waits, and that something is "
         "blocked only when they have been running for very long.", {
             "the time is over": {"calls": [forge, RUN]},
             "the checks have been running for years": {"calls": [forge, old, RUN]},
         }, {"claude": "exit 0\n", "policy": merges, "binding": ready, "hub": True,
             "files": settings(merge={"wait_seconds": 3}, notifications={"attempts": 1, "retry_seconds": 1, "timeout_seconds": 2})})
    error = ["HTTP/1.1 500 Any\r\nContent-Length: 2\r\n\r\n{}"]
    case("notices-unheard", "A hub that fails, that is not there or that never answers changes nothing of a step: its job and its "
         "exit code are those of the step without a hub.", {
             "no hub": {"files": quick(), "calls": [STEP]},
             "a hub that fails": {"files": quick(attempts=2), "hub": [error] * 8, "calls": [STEP]},
             "nothing listens": {"files": quick(timeout_seconds=1), "hub": "closed", "calls": [STEP]},
             "a hub that never answers": {"files": quick(timeout_seconds=1), "hub": [[{"wait": True}]] * 8, "calls": [STEP]},
         }, {"claude": WORK})


# ------------------------------------------------------------- what a worker used

def said(index, turns, thinking=None, **more):
    """The end of a turn with every figure that is read; the ones that add up grow with `index`."""
    cost = 1.5 * (index + 1)
    usage = {"input_tokens": turns, "output_tokens": 10 * turns, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 1000}
    if thinking is not None:
        usage["output_tokens_details"] = {"thinking_tokens": thinking}
    line = {"type": "result", "subtype": "success", "is_error": False, "session_id": "s", "terminal_reason": "completed",
            "stop_reason": "end_turn", "result": "done", "num_turns": turns, "permission_denials": [], "total_cost_usd": cost,
            "duration_ms": 1000 * turns, "duration_api_ms": 500 * (index + 1), "usage": usage, "queued_turn_count": 0,
            "modelUsage": {"claude-test": {"inputTokens": 2 * turns, "outputTokens": 20 * turns, "cacheCreationInputTokens": 200,
                                           "cacheReadInputTokens": 2000, "costUSD": cost}}, **more}
    return "say '" + json.dumps(line, separators=(",", ":")) + "'; "


def usage_cases():
    later = {"origin": {"kind": "task-notification"}}
    figures = {"sh": "python3 -c 'import glob, json; r = json.load(open(sorted(glob.glob(\"rt/jobs/*.json\"))[0])); "
                     "u, t = r[\"usage_record\"], r[\"telemetry\"]; "
                     "print(u[\"reasoning\"], u[\"quality\"][\"reasoning\"], \"reasoning\" in t, "
                     "[u[k] for k in (\"input\", \"output\", \"cache_read\", \"cache_write\", \"cost\", \"turns\")] == "
                     "[t[\"tokens\"][k] for k in (\"input\", \"output\", \"cache_read\", \"cache_creation\")] + [t[\"cost_usd\"], t[\"turns\"]])'"}
    case("usage-step", "What the worker of a step used, as its results say it: the record has the figures of its telemetry, and "
         "what it thought is the sum over its results, or unknown when one of them does not say it.", {
             "two results that say it": {"claude": "init; words; begun a; " + said(0, 3, 40) + "ended a; init; words; "
                                         + said(1, 2, 5, **later) + "eof\n", "calls": [STEP, figures]},
             "the second one does not say it": {"claude": "init; words; begun a; " + said(0, 3, 40) + "ended a; init; words; "
                                                + said(1, 2, **later) + "eof\n", "calls": [STEP, figures]},
             "no result says it": {"claude": "init; words; " + said(0, 3) + "eof\n", "calls": [STEP, figures]},
             "its costs are too large for a record": {
                 "claude": "init; words; " + said(0, 3, total_cost_usd=10 ** 400) + "eof\n", "calls": [STEP]},
         })


def session(output):
    """A session file of a Codex that used `output` tokens."""
    at = "2026-10-15T08:00:01Z"
    used = {"input_tokens": 9, "cached_input_tokens": 4, "cache_write_input_tokens": 0, "output_tokens": output,
            "reasoning_output_tokens": 1, "total_tokens": 11}
    return "\n".join(json.dumps({"timestamp": at, "type": kind, "payload": payload}) for kind, payload in (
        ("session_meta", {"id": "t1", "source": "exec", "originator": "codex_exec"}),
        ("event_msg", {"type": "token_count", "info": {"total_token_usage": used}}),
        ("event_msg", {"type": "task_complete", "last_agent_message": None})))


def review_cases():
    """A review outside of the managed program is not a whole command here: a real one needs a reviewer that is signed in."""
    name = "c24c2-usage-review"
    start = ["{PYTHON}", "{COMPONENT}/adapters/job_external_wrappers.py", "scene.json", "--"]
    program = ["{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path", "{COMPONENT}/adapters",
               "job_external_wrappers.call"]
    FOUND[name] = {"id": name, "kind": "cli", "cwd_tree": True, "note": (
        "A review that ends without a verdict, once with figures and once with one that is too large for a price: the record "
        "then says why it has no figures, and is the same but for that."), "argv": {
            "python": [*start, *program], "rust": [*start, "{RUST_TARGET}/workflow-controller-parity-shim"]}}, {"common": {}, "runs": [
                {"note": note, "files": {"bin/run": f"rollout 1 '{session(output)}'\necho words\n"}}
                for note, output in (("figures", 2), ("a figure that is too large", 10 ** 400))]}


# ------------------------------------------------------------- the rest of the commands

def command_cases():
    home = {"runtime_dir": False, "env": {"WORKFLOW_CONTROLLER_HOME": "$root/rt"}}
    case("follow-last-run", "Without the option for it, `follow` finds the runtime root that a step used, tells the last run of "
         "the target, and replays it; neither writes anything.", {
             "a step that failed": {"clock": True, "flow": NO_PROGRESS, "claude": "turn; eof; echo no >&2; exit 3\n", "calls": [
                 {"args": STEP, **home}, {"args": ["follow", "repo"], **home},
                 {"args": ["follow", "--run", "$id1", "--from-start", "repo"], **home}]},
         })
    louder = settings(notifications={"events": {"events": {"pr_merged": {"severity": "high"}}}})
    case("notices-table", "The table of the notices says where each setting of a kind comes from.", {
        "one event is louder, in small letters": {"files": louder, "calls": [["notifications"], ["--json", "notifications"]]},
    })
    # The Workflow of the scene opens the folder too, so it is closed after its first answer and opened after each command.
    again = {"after": "chmod 700 repo/.git"}
    case("lock-fails", "The lock of the target cannot be taken, and nobody holds it: a step, a resume and a job that is given "
         "up each end with the error of the lock, and the job stays as it was.", {
             "the folder of Git cannot be opened": {
                 "records": record("c24c2-a"), "flow": {"describe": [{"sh": "chmod 300 repo/.git", "result": {}}]},
                 "calls": [{"args": STEP, **again}, {"args": RESUME, **again}, {"args": give(), **again},
                           {"sh": "ls rt/jobs; python3 lost.py seen"}]},
         }, {"claude": WORK})


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    for build in (lost_cases, waiting_cases, declared_cases, given_up_cases, notice_cases, usage_cases, review_cases, command_cases):
        build()
    wanted = {}
    for name, (spec, scene) in FOUND.items():
        wanted[CASES / name / "case.json"] = json.dumps(spec, indent=2, ensure_ascii=False) + "\n"
        wanted[CASES / name / "input/scene.json"] = views.scene_text(scene)
    known = {path.name for path in CASES.glob("c24c2-*")}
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
