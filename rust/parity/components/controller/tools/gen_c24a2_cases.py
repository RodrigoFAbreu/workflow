#!/usr/bin/env python3
"""Write the c24a2-* cases: whole lifecycles, command after command in one target.

    gen_c24a2_cases.py           write every case.json and input/scene.json
    gen_c24a2_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. `adapters/lifecycle_wrappers.py` makes the scenes and
says what a run holds; the answers of the Workflow are those of `adapters/job_plan_wrappers.py`.
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "adapters"))
import gen_c23b_cases as views
from gen_c23b_cases import CASES, PYTHON, RUST
from job_plan_wrappers import ANSWER, ANSWERS

START = ["{PYTHON}", "{COMPONENT}/adapters/lifecycle_wrappers.py", "scene.json"]
FOUND = {}
STEP, RUN = ["step", "repo"], ["run", "repo"]


def case(label, note, runs, common=None, defect=None, timeout=None):
    name = f"c24a2-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True,
            "argv": {"python": [*START, *PYTHON], "rust": [*START, *RUST]}}
    if defect:
        spec["defect"] = defect
    if timeout:
        spec["timeout"] = timeout
    FOUND[name] = spec, {"common": common or {}, "runs": [{"note": note, **run} for note, run in runs.items()]}


# ---------------------------------------------------------- what the Workflow says

def basis(phase, item="wi-1", **more):
    return {"work_item_id": item, "state_revision": 4, "state_identity": f"sha256:{phase.lower()}", "phase": phase, "head": None,
            "checkpoints": {}, **more}


def asks(name, phase, item="wi-1", **more):
    """The answer `name` of the Workflow for an item in `phase`."""
    found = json.loads(json.dumps({**ANSWER, **ANSWERS[name]}).replace("wi-1", item))
    if found.get("basis") is not None:
        found["basis"] = basis(phase, item)
    return {"next-action": [{"result": {**found, **more}}]}


def went(before, after, item="wi-1", kind="progress"):
    """What `reconcile` says of a job that took the item from one phase to another."""
    return {"reconcile": [{"result": {
        "class": kind, "from": {"phase": before, "state_identity": f"sha256:{before.lower()}"},
        "to": {"phase": after, "state_identity": f"sha256:{after.lower()}"}, "basis": basis(after, item)}}]}


def entry(phase, item="wi-1", **more):
    return {"work_item_id": item, "phase": phase, "governing_workflow_version": "2.2", "checkpoints": {}, "parent_work_item_id": None,
            "plan_path": f"plans/{item}.md", **more}


def state(active, **found):
    return json.dumps({"schema_version": 1, "active_work_item_id": active, "work_items": found})


def writes(active, **found):
    """A worker's line that writes the state of the Workflow."""
    return f"state '{state(active, **found)}'\n"


PLAN = "# Plan\n\nPull request title: `feat: add the thing`\n\nThe plan.\n"
WORK = "turn; eof\n"
#: A worker that must not start.
NONE = "echo started >> $root/work/unwanted; exit 0\n"
POLICY = {"land": "Policy", "as": "policy", "edit": []}


def planned(item="wi-1", base="$(git rev-parse HEAD)"):
    """The planning worker: the plan and the item, not committed."""
    return (f"mkdir -p plans; printf '%s' '{PLAN}' > plans/{item}.md\n"
            + f'state "$(printf \'%s\' \'{state(item, **{item: entry("PLANNING", item, base_commit="@BASE@")})}\' | sed "s/@BASE@/{base}/")"\n' + WORK)


def approved(item="wi-1"):
    """A person approves the plan: the commit of the approval, on the branch."""
    return [{"items": {item: {"phase": "IMPLEMENTING", "plan_approval": {"approval_id": "PLAN-1"}}}},
            {"commit": "repo", "as": "approval", "files": {},
             "message": f"Approve {item}\n\nWorkflow-Work-Item: {item}\nWorkflow-Plan-Approval: PLAN-1\n"}]


def checkpoint(name, phase="IMPLEMENTING"):
    """A worker that commits a checkpoint."""
    return (f"echo {name} >> src.txt\n" + f'commit "Complete {name}\n\nWorkflow-Checkpoint: {name}\nWorkflow-Work-Item: wi-1"\n' + WORK)


# ------------------------------------------------------------- milestone branches

def lifecycle(merge, drift=(), before_ready=(), late=()):
    """From the trunk to the merge of a person and to the next start on the trunk."""
    return [
        # The first step plans on the trunk; nothing is bound.
        {"flow": {**asks("start", "PLANNING"), **went("PLANNING", "PLANNING")}, "claude": planned(), "args": STEP},
        # The second one makes the branch, and the reviewer works there.
        {"flow": {**asks("review-plan", "PLANNING"), **went("PLANNING", "PLANNING")}, "claude": WORK, "args": STEP},
        # A person must approve: nothing is pushed, and there is no pull request.
        {"flow": asks("human", "PLANNING"), "claude": NONE, "args": STEP},
        # After the approval the branch is pushed, the draft is made, and the first checkpoint is done.
        {"act": approved(), "flow": {**asks("checkpoint", "IMPLEMENTING"), **went("IMPLEMENTING", "IMPLEMENTING")},
         "claude": checkpoint("CP1"), "args": STEP},
        # Each later step pushes what the one before it left.
        {"act": list(drift), "claude": checkpoint("CP2"), "args": STEP},
        {"flow": asks("review-implementation", "IMPLEMENTING"), "claude": WORK, "args": STEP},
        {"flow": asks("human", "IMPLEMENTING"), "claude": NONE, "args": STEP},
        # Accepted: the checks are not there yet, then they pass, and the pull request is ready for the person.
        {"act": [{"accept": "wi-1", "as": "accepted"}], "flow": asks("complete", "MILESTONE_COMPLETE"), "args": STEP},
        *before_ready,
        {"act": [{"edit": 1, "checks": [["validate", "pass"]]}], "args": STEP},
        STEP,
        # The person merges; the step closes the milestone, goes back to the trunk and starts the next one.
        {"act": [*late, merge], "flow": {**asks("start", "PLANNING"), **went("PLANNING", "PLANNING", "wi-2")},
         "claude": planned("wi-2"), "args": STEP},
        {"flow": asks("review-plan", "PLANNING", "wi-2"), "claude": WORK, "args": STEP},
    ]


SQUASH = [["milestone_branches", "pull_request", "merge_method"], "squash"]
#: The plan and its item on the trunk, not committed, as the planning worker leaves them.
PLANNED = [POLICY, {"items": {"wi-1": entry("PLANNING", base_commit="$policy")}, "active": "wi-1"}, {"write": "repo/plans/wi-1.md", "text": PLAN}]
PLANS = {**asks("plan", "PLANNING"), **went("PLANNING", "PLANNING")}
WORKS = {**asks("checkpoint", "IMPLEMENTING"), **went("IMPLEMENTING", "IMPLEMENTING")}
STARTS = {**asks("start", "PLANNING"), **went("PLANNING", "PLANNING")}


def bound():
    """The step that makes the branch, with the planner on it."""
    return [{"flow": PLANS, "claude": WORK, "args": STEP}]


def opened(worker=WORK):
    """Then the approval, and the step that pushes the branch and makes the draft."""
    return [*bound(), {"act": approved(), "flow": WORKS, "claude": worker, "args": STEP}]


def of(item, *words):
    return ["--work-item", item, *words]


TRUNK = [["git", "repo", "switch", "-q", "main"]]
REWRITE = """python3 -c 'import glob, json, os
path = max(glob.glob("rt/jobs/*.json"), key=os.path.getmtime)
record = json.load(open(path))
for key in ("observed_phase_after", "transition_verified", "reconciliation_evidence", "reconciled_at"): record.pop(key, None)
record["status"] = "COMPLETED"
open(path, "w").write(json.dumps(record, indent=2, sort_keys=True) + "\\n")'"""


def branch_cases():
    drift = [{"origin": "main", "as": "landed", "files": {"drift.txt": "landed elsewhere\n"}}]
    case("branch-lifecycle", "A milestone on its branch, from the trunk to the merge of a person and the next start on the trunk.", {
        "a merge commit": {"calls": lifecycle({"merge": 1, "as": "merge"})},
        "a squash": {"branch": [{**POLICY, "edit": [SQUASH]}], "calls": lifecycle({"merge": 1, "as": "squash", "method": "squash"})},
        "the trunk moves meanwhile": {"calls": lifecycle({"merge": 1, "as": "merge"}, drift=drift, late=[{"edit": 1, "isDraft": False}])[:-1]},
    }, {"branch": [POLICY], "claude": WORK}, timeout=900)
    plain = lifecycle({"commit": "repo", "as": "nothing", "files": {}, "message": "Nothing\n"})
    del plain[8:10]
    case("branch-none", "The same steps in a repository without a policy: no branch, no remote and no GitHub.", {
        "every process": {"calls": [*plain[:-1], {"flow": asks("review-plan", "PLANNING", "wi-2"), "args": ["inspect", "repo"]},
                                    *views.both("inspect", "repo")[1:], *views.both("explain", "repo")]},
        "before the first commit": {"flow": STARTS, "calls": [
            {"sh": "cd repo && git update-ref -d HEAD && git rm -rq --cached .", "args": ["--json", "inspect", "repo"]},
            ["--json", "explain", "repo"], STEP, *views.both("inspect", "repo"), *views.both("explain", "repo")]},
    }, {"branch": [], "claude": WORK, "seen": "all"}, timeout=600)
    case("branch-steps", "What a step checks of the branch, before the worker and after it.", {
        "on another branch": {"branch": [POLICY, ["git", "repo", "switch", "-q", "-c", "feature-x"]], "calls": [STEP]},
        "another item, the item and its child": {"calls": [*bound(), {
            "act": [{"items": {"wi-2": entry("PLANNING", "wi-2"), "wi-1-fix": {**entry("PLANNING", "wi-1-fix"), "parent_work_item_id": "wi-1"}}}],
            "args": of("wi-2", *STEP)}, of("wi-1", *STEP), {"flow": {**asks("plan", "PLANNING", "wi-1-fix"), **went(
                "PLANNING", "PLANNING", "wi-1-fix")}, "args": of("wi-1-fix", *STEP)}]},
        "a worker that leaves the branch": {"calls": opened(checkpoint("CP1").replace(WORK, "git switch -q -c x\n" + WORK))},
        "a worker that rewrites the branch": {"calls": opened(checkpoint("CP1").replace(
            WORK, "git reset -q --soft HEAD~2\ncommit 'Squash the approval and CP1'\n" + WORK))},
        "resume checks the branch too": {"calls": [*opened(checkpoint("CP1")), {
            "sh": REWRITE, "act": [["git", "repo", "switch", "-q", "-c", "elsewhere"]], "args": ["resume", "repo"]}]},
        # The policy is the committed one: without its file the start on the trunk is still that of a policy.
        "the file of the policy is gone": {"branch": [POLICY], "flow": STARTS, "claude": NONE, "calls": [
            {"sh": "rm repo/.workflow-controller/policy.json", "args": STEP}]},
        "a policy that cannot be used": {"branch": [{**POLICY, "edit": [[["schema_version"], 99]]}], "flow": STARTS, "claude": NONE,
                                         "calls": [STEP, ["explain", "repo"]]},
        "Git cannot say whether there is a policy": {"branch": [], "flow": STARTS, "claude": NONE, "calls": [
            {"on": [{"at": ["git", "ls-tree"], "exit": 128, "err": "fatal: bad tree object\n"}], "args": STEP}]},
    }, {"branch": PLANNED, "claude": WORK}, timeout=600)
    later = [{"origin": "main", "as": "later", "files": {"later": "x\n"}}, ["git", "repo", "fetch", "-q", "origin"]]
    more = [{"commit": "repo", "as": "more", "files": {}, "message": "more\n"}]
    case("branch-views", "What the commands that only look say of a policy and of a branch.", {
        "on the trunk, with a plan": {"calls": [*views.both("inspect", "repo"), *views.both("explain", "repo")]},
        "the next base": {"branch": [POLICY], "flow": STARTS, "calls": [
            ["--json", "explain", "repo"], {"act": later, "args": ["--json", "explain", "repo"]}, ["explain", "repo"]]},
        "on the branch": {"calls": [*bound(), ["status"], ["--json", "status"]]},
        "with a pull request": {"calls": [*opened(), *views.both("inspect", "repo"), {"act": more, "args": ["--json", "explain", "repo"]},
                                          ["explain", "repo"]]},
        "the display of the step that makes the pull request": {"clock": True, "calls": [
            *opened(), ["follow", "--run", "$run", "--from-start", "repo"]]},
        "the display of such a step without a policy": {"clock": True, "branch": [
            {"items": {"wi-1": entry("IMPLEMENTING")}, "active": "wi-1"}, {"write": "repo/plans/wi-1.md", "text": PLAN},
            {"commit": "repo", "as": "approval", "files": {}, "message": "Approve wi-1\n"}], "calls": [
                {"flow": WORKS, "args": STEP}, ["follow", "--run", "$run", "--from-start", "repo"]]},
    }, {"branch": PLANNED, "claude": WORK}, timeout=600)
    binding = ["milestone-binding"]
    closed = {"act": [{"edit": 1, "state": "CLOSED"}], "claude": NONE, "args": STEP}
    accepted = [*opened(), {"act": [{"accept": "wi-1", "as": "accepted"}, {"edit": 1, "state": "CLOSED"}],
                            "flow": asks("complete", "MILESTONE_COMPLETE"), "claude": NONE, "args": STEP},
                of("wi-1", *binding, "--new-pr", "repo")]
    pushed = ["git", "repo", "push", "-q", "origin", "$accepted:refs/heads/main"]
    again = {"flow": STARTS, "claude": WORK, "args": STEP}
    case("branch-decisions", "What a person decides with `milestone-binding`, and the steps before and after it.", {
        "the command line": {"branch": [POLICY], "calls": [
            [*binding, "--new-pr", "repo"], of("wi-1", *binding, "repo"), of("wi-1", *binding, "--new-pr", "--abandon", "repo")]},
        "given up after the pull request was closed": {"calls": [
            *opened(), closed, of("wi-1", *binding, "--abandon", "repo"), {"act": TRUNK, **again}]},
        "merged before the acceptance": {"calls": [
            *opened(), {"act": [{"merge": 1, "as": "early"}], "claude": NONE, "args": STEP}, of("wi-1", *binding, "--new-pr", "repo"),
            {"claude": WORK, "args": STEP}, {"act": [{"commit": "repo", "as": "next", "files": {}, "message": "next\n"}], "args": STEP}]},
        "closed after the acceptance, and merged by hand; from the branch": {"calls": [*accepted, {"act": [pushed], **again}]},
        "the same from the trunk": {"calls": [*accepted, {"act": [pushed, *TRUNK, ["git", "repo", "fetch", "-q", "origin"], [
            "git", "repo", "merge", "-q", "--ff-only", "origin/main"]], **again}]},
        "the plan is thrown away after the bind": {"calls": [
            *bound(), {"act": [{"discard": True}], "claude": NONE, "args": STEP}, of("wi-1", *binding, "--abandon", "repo"),
            {"act": TRUNK, **again}]},
        "a decision that does not apply": {"calls": [*bound(), of("wi-1", *binding, "--new-pr", "repo"), of("wi-1", "--json", *binding, "--new-pr", "repo")]},
        "no binding": {"branch": [POLICY], "calls": [
            of("wi-1", *binding, "--abandon", "repo"),
            {"args": ["--runtime-dir", "$root/rt2", "--routing-config", "$root/missing.json", *STEP], "runtime_dir": False},
            {"sh": "for top in rt rt2; do (cd $top && find . -mindepth 1 | grep -v '^./source\\|^./binary' | sed 's/[0-9]\\{8\\}T[0-9]\\{6\\}Z-[0-9a-f]\\{8\\}/ID/' | sort); done"}]},
    }, {"branch": PLANNED, "claude": WORK}, timeout=900)
    # A person merged; the step sees it, and a Ctrl-C comes while it goes back to the trunk. The merge is still told.
    stopped = {"at": ["git", "switch", "--no-guess", "main"], "signal": "INT", "hang": 3}
    case("branch-merge-notice", "A Ctrl-C after the step saw the merge: the notice of the merge is sent all the same.", {
        "while the step goes back to the trunk": {"calls": [*lifecycle({"merge": 1, "as": "merge"})[:-2], {
            "act": [{"merge": 1, "as": "merge"}], "claude": NONE, "on": [stopped], "args": STEP}, {
            "flow": {**asks("start", "PLANNING"), **went("PLANNING", "PLANNING", "wi-2")}, "claude": planned("wi-2"), "args": STEP}]},
        "in a run": {"calls": [*lifecycle({"merge": 1, "as": "merge"})[:-2], {
            "act": [{"merge": 1, "as": "merge"}], "claude": NONE, "on": [stopped], "args": RUN}]},
    }, {"branch": [POLICY], "claude": WORK, "hub": True}, timeout=600)
    # A kill between the switch to the trunk and its fast-forward leaves the trunk behind: the step says so, a person
    # fast-forwards it, and the next milestone starts.
    whole = [*lifecycle({"merge": 1, "as": "merge"})[:-1], {
        "act": [["git", "repo", "merge", "-q", "--ff-only", "origin/main"]], "claude": planned("wi-2"), "args": STEP}]
    # Each part kills its own steps, all others of the milestone run once.
    for part, (first, last), what in (
            ("plan", (0, 4), "from the trunk to the draft pull request"), ("work", (4, 5), "of the work on the branch"),
            ("review", (5, 7), "of the review of that work"),
            ("ready", (7, 9), "from the acceptance to the ready pull request"), ("merged", (9, 12), "from there to the next milestone")):
        # Without a kill at the merge, the step before the last has started the next milestone.
        calls = whole if last == len(whole) else whole[:-1]
        steps = [{**(call if isinstance(call, dict) else {"args": call}), "stops": first <= n < last} for n, call in enumerate(calls)]
        case(f"branch-killed-{part}", f"The Controller is killed at every program of the steps {what}, and each step is run again until it ends.", {
            "before each program": {"stops": "before", "calls": steps},
            "after each program": {"stops": "after", "calls": steps},
        }, {"branch": [POLICY], "claude": WORK}, timeout=900)
    assert len(whole) == 12, len(whole)
    merges = {**POLICY, "version": "1.0.0", "edit": [SQUASH, [["milestone_branches", "pull_request", "auto_merge"], True], [["release", "enabled"], True]]}
    accepted = [*opened(), {"act": [{"accept": "wi-1", "as": "accepted"}], "flow": asks("complete", "MILESTONE_COMPLETE"), "claude": NONE}]
    passed = {"edit": 1, "checks": [["ci", "pass"]]}
    waiting = "grep -q '\"waiting\"' rt/runs/*/events.jsonl"
    case("branch-waits", "A run waits at the pull request until GitHub has merged and released it.", {
        "from open checks to the release": {"files": views.settings(merge={"poll_seconds": 10}), "calls": [*accepted, {"args": RUN, "on": [
            {"at": ["gh", "pr", "checks"], "nth": 2, "do": [passed, {"edit": 1, "shown": {"mergeStateStatus": "UNKNOWN"}}]},
            {"at": ["gh", "pr", "checks"], "nth": 3, "do": [{"edit": 1, "shown": {}}]},
            {"at": ["gh", "release", "view"], "nth": 2, "do": [{"tag": "v1.0.0", "at": "origin/main"}, {"release": "v1.0.0", "at": "origin/main"}]}]},
            ["status"], ["--json", "status"], again]},
        "after the merge": {"calls": [*accepted, STEP, {"act": [passed], "args": STEP}, {
            "act": [["git", "repo", "switch", "-q", "milestone/wi-1"]], "args": ["--json", "inspect", "repo"]}, ["inspect", "repo"],
            {"act": [{"tag": "v1.0.0", "at": "origin/main"}, {"release": "v1.0.0", "at": "origin/main"}], "claude": NONE, "args": STEP}, again]},
        # The second pause is cut to what is left of the time; the programs of two rounds may take up to nine seconds.
        "the time runs out": {"files": views.settings(merge={"poll_seconds": 10, "wait_seconds": 19}), "calls": [*accepted, RUN]},
        "no time to wait": {"files": views.settings(merge={"wait_seconds": 0}), "calls": [*accepted, RUN]},
        "a Ctrl-C, and the next step merges": {"calls": [*accepted, {"args": RUN, "when": waiting + " && sleep 1", "then": "INT"},
                                                        {"act": [passed], "args": STEP}]},
    }, {"branch": [merges, *PLANNED[1:]], "claude": WORK}, timeout=900)


# ------------------------------------------------------------- a real Workflow

#: People decide at the gates.
HUMAN = {"schema_version": 1, "human_approval": True}
PHASE = """effect() { $root/effect "$@" >&2 || exit 3; }
phase() { python3 -c 'import json; print(json.load(open("docs/ai-workflow/WORKFLOW_STATE.json"))["work_items"]["wi-1"]["phase"])'; }
# pick NAME WORD...: the next word of the list NAME; the last one stays.
pick() { f=$root/work/$1.n; c=$(($(cat "$f" 2>/dev/null || echo 0) + 1)); echo $c > "$f"; shift; [ $c -gt $# ] && c=$#; eval "echo \\$$c"; }
"""
#: A validator that refuses says why, and writes nothing.
UNMET = "distinct_reviewer_models: the reviewers are both openai/gpt-6.1-sol"


def worker(plan="APPROVE", implementation="APPROVE", more="", end=WORK):
    """The workers of a lifecycle: each does what its command does, with the functions of the Workflow. A verdict is a
    list of words, one for each review of the stage."""
    return PHASE + f"""case "$task" in
{more}*'"/review-plan '*) effect review_local plan $(pick plan {plan}) NOW ;;
*'"/apply-plan-review '*) effect apply_plan_review NOW ;;
*'"/record-manual-plan-review '*) effect record_manual plan NOW ;;
*'"/satisfy-gate plan '*) effect satisfy_plan NOW ;;
*'"/milestone-implement '*) if [ "$(phase)" = IMPLEMENTING ]; then effect checkpoint NOW; else effect self_review_and_bundle NOW; fi ;;
*'"/review-implementation '*) effect review_local implementation $(pick implementation {implementation}) NOW ;;
*'"/apply-implementation-review '*) effect apply_implementation_review NOW "a fix" ;;
*'"/record-manual-implementation-review '*) effect record_manual implementation NOW ;;
*'"/satisfy-gate implementation '*) effect satisfy_implementation NOW ;;
*'"/prepare-functional-review '*) effect functional_checklist ;;
*'"/apply-functional-review '*) effect apply_functional_review NOW "a functional fix" ;;
*'"/satisfy-gate acceptance '*) effect satisfy_acceptance NOW "$(cat $root/checks 2>/dev/null || echo green)" ;;
*'"/apply-pr-review '*) effect apply_pr_review NOW green none ;;
*'"/milestone-plan'*) ;;
*) exit 4 ;;
esac
""" + end


def person(*words):
    """What a person does with the Workflow, and then a step."""
    return {"sh": "./effect " + " ".join(words), "args": STEP}


def done(*effects):
    """Effects without a Controller: how the target got where the run begins."""
    return {"sh": " && ".join(f"./effect {words} > /dev/null" for words in effects)}


#: To the gate at which the plan is approved, and from its approval to the review of the implementation.
TO_PLAN_GATE = ["review_local plan APPROVE NOW", "paste_manual_verdict plan APPROVE NOW", "record_manual plan NOW"]
TO_REVIEW = [*TO_PLAN_GATE, "approve_plan NOW", "checkpoint NOW", "self_review_and_bundle NOW"]
TO_TECHNICAL_GATE = ["review_local implementation APPROVE NOW", "paste_manual_verdict implementation APPROVE NOW",
                     "record_manual implementation NOW"]


def real_cases():
    paste_plan = person("paste_manual_verdict", "plan", "APPROVE", "NOW")
    paste_implementation = person("paste_manual_verdict", "implementation", "APPROVE", "NOW")
    looks = [*views.both("inspect", "repo"), *views.both("explain", "repo")]
    straight = [
        STEP, STEP, paste_plan, STEP, person("approve_plan", "NOW"), STEP, STEP, STEP, paste_implementation, STEP,
        person("approve_implementation", "NOW"), STEP, person("accept", "NOW"), *looks]
    policy = [
        STEP, STEP, paste_plan, STEP, STEP, STEP, STEP, STEP, paste_implementation, STEP, STEP,
        person("functional_evidence", "NOW"), STEP, *looks]
    case("real-lifecycle", "A milestone with the scripts of a real Workflow, from the review of its plan to its acceptance.", {
        "people decide": {"real": {"policy": HUMAN}, "calls": straight},
        "the policy decides": {"real": {}, "hub": True, "calls": policy},
        # A display beside the runs changes nothing of what they leave.
        "two runs": {"real": {"policy": HUMAN}, "calls": [
            RUN, {"sh": "./effect paste_manual_verdict plan APPROVE NOW && ./effect record_manual plan NOW && ./effect approve_plan NOW",
                  "args": ["run", "--max-steps", "1", "repo"]}, RUN, *looks]},
        "two runs with the display": {"real": {"policy": HUMAN}, "clock": True, "calls": [
            ["run", "--follow", "repo"],
            {"sh": "./effect paste_manual_verdict plan APPROVE NOW && ./effect record_manual plan NOW && ./effect approve_plan NOW",
             "args": ["run", "--follow", "--max-steps", "1", "repo"]}]},
        "a native executable among the scripts": {"real": {"policy": HUMAN}, "calls": [
            {"sh": "./effect native", "args": STEP}, STEP, *views.both("inspect", "repo")]},
    }, {"claude": worker()}, timeout=1800)
    # A validator that refuses says so in a long report; the stop must name what is not met, however the report puts it.
    # Once a worker has said something it starts no program: the Controller could see it as a process of the worker, or not.
    refused = worker(more="*'\"/satisfy-gate plan '*) ;;\n", end='read -r report < $root/report; init; words; result ",\\"result\\":$report"; eof\n')
    long, first = "The policy was evaluated. " * 30, "Refused: plan_approval is not satisfiable by policy. "
    reports = {
        "the requirement after the word unmet": first + long + f"unmet: ['{UNMET}']. Nothing was written",
        "a preamble that says unmet already": "I checked the unmet requirements against the current review records. " + long
                                              + f"Refused; unmet: ['{UNMET}']. Nothing was written",
        "unmet at the end, with nothing after it": first + long + f"The requirement {UNMET} does not hold. unmet: see above",
        "unmet early, the requirement after a semicolon": "Refused: unmet: see the policy; the details follow. " + long
                                                          + f"The requirement {UNMET} does not hold. Nothing was written",
        "no word unmet": first + long + f"The requirement {UNMET} does not hold. Nothing was written",
    }
    explains = views.both("explain", "repo")
    to_acceptance = done(*TO_PLAN_GATE, "satisfy_plan NOW", "checkpoint NOW", "self_review_and_bundle NOW", *TO_TECHNICAL_GATE,
                         "satisfy_implementation NOW", "functional_checklist", "functional_evidence NOW")
    case("real-gates", "What a step does at an automatic gate of a real Workflow that is not passed.", {
        **{f"a validator that refuses: {note}": {"claude": refused, "files": {"report": json.dumps(text)}, "calls": [
            done(*TO_PLAN_GATE), STEP, *explains, STEP, *explains, STEP, *explains]} for note, text in reports.items()},
        "the checks of the pull request are open": {"files": {"checks": "pending\n"}, "calls": [
            to_acceptance, STEP, *explains, STEP, {"sh": "echo green > checks", "args": STEP}, *explains,
            person("satisfy_acceptance", "NOW", "green")]},
        "a person reports the pull request": {"files": {"checks": "pending\n"}, "calls": [
            to_acceptance, STEP, STEP, {"sh": "echo green > checks && ./effect report_pull_request NOW green none"}, *explains,
            STEP, STEP]},
    }, {"real": {}, "claude": worker(), "hub": True}, timeout=1800)
    rounds = ["--json", "telemetry", "--by", "stage,round"]
    capped = ["step", "--review-round-cap", "1", "--review-external-round-cap", "1", "repo"]
    case("real-loops", "The reviews of a real Workflow that ask for a change, and the count of their rounds.", {
        "the plan": {"claude": worker(plan="REVISE REVISE APPROVE"), "calls": [
            STEP, capped, STEP, STEP, capped, ["step", "--review-round-cap", "2", "--review-external-round-cap", "2", "repo"],
            STEP, STEP, rounds]},
        "the implementation": {"claude": worker(implementation="REVISE REVISE APPROVE"), "calls": [
            done(*TO_REVIEW), STEP, capped, STEP, STEP, capped, STEP, STEP, STEP, rounds]},
        "a functional review": {"calls": [
            done(*TO_REVIEW, *TO_TECHNICAL_GATE, "approve_implementation NOW", "functional_checklist"),
            person("functional_findings", "'The feature misbehaves.'"), STEP, STEP, paste_implementation, STEP,
            person("approve_implementation", "NOW"), STEP, person("accept", "NOW"), rounds]},
    }, {"real": {"policy": HUMAN}, "claude": worker()}, timeout=1500)


# ---------------------------------------------- rounds that the Controller counts

def seen(phase, plan=1, implementation=None, version="2.2"):
    """The item as the state has it, and as the Workflow shows it in an answer without a count of the rounds."""
    return entry(phase, plan_revision=plan, implementation_revision=implementation, governing_workflow_version=version)


def turn(name, before, after, cap, kind="progress"):
    """A step whose worker takes the item from `before` to `after`, both as `seen` gives them."""
    view = {key: before[key] for key in ("phase", "plan_revision", "implementation_revision", "governing_workflow_version")}
    return {"flow": {**asks(name, before["phase"], snapshot=view), **went(before["phase"], after["phase"], kind=kind)},
            "claude": writes("wi-1", **{"wi-1": after}) + 'commit "Work"\n' + WORK, "args": ["step", "--review-external-round-cap", str(cap), "repo"]}


def capped(name, at, cap):
    """A step that must stop at the cap: no worker."""
    return {**turn(name, at, at, cap), "claude": NONE}


def stream_cases():
    case("streams", "A worker whose output is only its result ends as one that said more.", {
        "a stream with its events": {"claude": "init; words; result; eof\n"},
        "the result alone": {"claude": "result; eof\n"},
    }, {"calls": [STEP, *views.both("inspect", "repo")]})
    # The worker's turn ends while its task goes on; the task ends once the record says that the worker waits. The worker
    # reads a pipe until then, as a process of its own could be seen by the Controller, or not.
    at = '"session_id":"s","parent_tool_use_id":null,"timestamp":"2026-01-02T03:04:06.000Z","message":{"role":'
    waits = "mkfifo $here/go\ninit\n" + "".join(f"say '{line}'\n" for line in (
        '{"type":"assistant",' + at + '"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":'
        '{"command":"make test","run_in_background":true}}]}}',
        '{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"suite"}]}',
        '{"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"t1","description":"suite","is_backgrounded":true,'
        '"task_type":"local_bash"}',
        '{"type":"user",' + at + '"user","content":[{"type":"tool_result","tool_use_id":"t1","is_error":false,"content":'
        '"Command running in background with ID: b1."}]},"tool_use_result":{"backgroundTaskId":"b1"}}')
    ) + """words; result; read -r _ < $here/go
say '{"type":"system","subtype":"background_tasks_changed","tasks":[]}'
say '{"type":"system","subtype":"task_updated","task_id":"b1","patch":{"status":"completed"}}'
say '{"type":"system","subtype":"task_notification","task_id":"b1","tool_use_id":"t1","status":"completed"}'
turn; eof
"""
    once = ["run", "--max-steps", "1", "repo"]
    ends = {"when": """grep -q '"state": "WAITING"' rt/jobs/*.json""", "then": "echo > work/go"}
    case("waiting", "A worker that waits for a task in the background; a display beside it changes nothing of what it leaves.", {
        "without a display": {"calls": [{"args": once, "during": [ends]}]},
        "with the display": {"clock": True, "calls": [{"args": ["run", "--follow", *once[1:]], "during": [ends]}]},
        "with a follower that is killed": {"calls": [{"args": once, "during": [
            {"when": "test -s rt/jobs/*/worker.stdout", "follow": "grep -q 'worker session' follower"}, ends]}]},
    }, {"claude": waits})


def counted_cases():
    put = lambda item: {"sh": "cd repo && printf '%s' '" + state("wi-1", **{"wi-1": item})
                              + "' > docs/ai-workflow/WORKFLOW_STATE.json && git add -A && git commit -qm State"}
    rounds = [["--json", "telemetry", "--by", "stage,round"], {"sh": "ls work/unwanted 2>&1 | sed 's/^ls: [^:]*: //'"}]
    ready, revising = lambda n: seen("AWAITING_LOCAL_PLAN_REVIEW", n), lambda n: seen("REVISING_PLAN", n)
    plan = [
        put(ready(1)),
        # The first review runs at a cap of 1; the apply after it would open the second round, and stops.
        turn("review-plan", ready(1), revising(1), 1), capped("apply-plan", revising(1), 1),
        turn("apply-plan", revising(1), ready(2), 2), turn("review-plan", ready(2), revising(2), 2),
        capped("apply-plan", revising(2), 2),
        # A plan that is published again with the same revision is no new round.
        turn("apply-plan", revising(2), ready(2), 3), turn("review-plan", ready(2), revising(2), 3),
        turn("apply-plan", revising(2), revising(2), 3, kind="no_progress"), *rounds]
    late = [
        put(seen("PLANNING", 1)),
        turn("plan", seen("PLANNING", 1), ready(2), 1), turn("review-plan", ready(2), revising(2), 1),
        capped("apply-plan", revising(2), 1), turn("apply-plan", revising(2), ready(3), 2),
        turn("review-plan", ready(3), revising(3), 2), *rounds]
    work = lambda phase, n, version="2.2": seen(phase, 1, n, version)
    local, applying = lambda n: work("AWAITING_LOCAL_IMPLEMENTATION_REVIEW", n), lambda n: work("APPLYING_REVIEW_FEEDBACK", n)
    implementation = [
        put(work("SELF_REVIEWING_IMPLEMENTATION", None)),
        turn("self-review", work("SELF_REVIEWING_IMPLEMENTATION", None), local(1), 2),
        turn("review-implementation", local(1), applying(1), 2), turn("apply-implementation", applying(1), local(2), 2),
        turn("review-implementation", local(2), applying(2), 2),
        # The same content again: the revision stays, and so does the round.
        turn("apply-implementation", applying(2), local(2), 3), turn("review-implementation", local(2), applying(2), 2),
        capped("apply-implementation", applying(2), 2), *rounds]
    outside = lambda n: work("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", n, "2.1")
    older = [
        put(work("SELF_REVIEWING_IMPLEMENTATION", None, "2.1")),
        turn("self-review", work("SELF_REVIEWING_IMPLEMENTATION", None, "2.1"), outside(1), 2, kind="gate_reached"),
        put(work("APPLYING_REVIEW_FEEDBACK", 1, "2.1")),
        turn("apply-implementation", work("APPLYING_REVIEW_FEEDBACK", 1, "2.1"), outside(2), 2, kind="gate_reached"),
        put(work("APPLYING_REVIEW_FEEDBACK", 2, "2.1")),
        capped("apply-implementation", work("APPLYING_REVIEW_FEEDBACK", 2, "2.1"), 2), *rounds]
    functional = lambda n: work("AWAITING_FUNCTIONAL_REVIEW", n)
    fix = {"action": {**ANSWERS["apply-implementation"]["action"], "id": "functional.apply_findings",
                      "invocation": "/apply-functional-review wi-1"}}
    fixes = lambda before, after, cap: (lambda call: {**call, "flow": {**call["flow"], "next-action": [{"result": {
        **call["flow"]["next-action"][0]["result"], **fix}}]}})(turn("apply-implementation", before, after, cap))
    fixed = [
        put(local(1)),
        turn("review-implementation", local(1), functional(1), 2, kind="gate_reached"),
        # A fix after the functional review is a new round of the implementation; one with the same content is not.
        fixes(functional(1), local(2), 9), turn("review-implementation", local(2), functional(2), 2, kind="gate_reached"),
        fixes(functional(2), local(2), 2), turn("review-implementation", local(2), functional(2), 2, kind="gate_reached"),
        *rounds]
    # A Workflow that gives one count for a stage, and none for the two kinds of review: its number is the round.
    said = lambda call, n: {**call, "flow": {**call["flow"], "next-action": [{"result": {
        **call["flow"]["next-action"][0]["result"], "snapshot": {**call["flow"]["next-action"][0]["result"]["snapshot"],
                                                                 "review_round": {"plan": n}}}}]}}
    given = [
        put(ready(1)), said(turn("review-plan", ready(1), revising(1), 2), 1), said(turn("apply-plan", revising(1), ready(2), 2), 1),
        said(turn("review-plan", ready(2), revising(2), 2), 2), said(capped("apply-plan", revising(2), 2), 2), *rounds]
    case("counted-rounds", "The rounds of the reviews that the Controller counts from its jobs, step after step, and the cap.", {
        "the plan": {"calls": plan},
        "a plan first published with its second revision": {"calls": late},
        "the implementation": {"calls": implementation},
        "an item of the older rules, whose apply ends at a gate": {"calls": older},
        "a fix after the functional review": {"calls": fixed},
        "the Workflow gives one count": {"calls": given},
    }, {"claude": WORK}, timeout=600)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    for build in (branch_cases, real_cases, counted_cases, stream_cases):
        build()
    wanted = {}
    for name, (spec, scene) in FOUND.items():
        wanted[CASES / name / "case.json"] = json.dumps(spec, indent=2, ensure_ascii=False) + "\n"
        wanted[CASES / name / "input/scene.json"] = views.scene_text(scene)
    known = {path.name for path in CASES.glob("c24a2-*")}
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
