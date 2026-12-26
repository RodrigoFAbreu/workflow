#!/usr/bin/env python3
"""Write the c24g-* cases.

    gen_c24g_cases.py            write every case.json and input/scene.json
    gen_c24g_cases.py --check    exit 1 when the committed ones differ

It never touches expected/. The scenes are those of `adapters/pr_loop_wrappers.py`: the pull request of a milestone at the
gate of its acceptance, in a target with the scripts of a real Workflow. They follow the nine tests of the classes
PrDefectLoopLifecycle* in tests/test_protocol_lifecycle.py of v1.35.1.

c24g-release-history: the histories of ReleaseHistoryTest in tests/test_trunk_orchestration_e2e.py, a run of the release
path of its CI for each commit of the trunk: classify, and for a due or an interrupted release build, verify and publish. The
functions are called that tools/release.py calls; the scene is that of `adapters/release_wrappers.py`.
"""
import argparse
import json
import sys
from pathlib import Path

CASES = Path(__file__).resolve().parent.parent / "cases"
#: A worker does what its command says, and then it says so. One that cannot ends the scene.
WORKER = '"$here/../effect" task "$task" > "$here/did" 2>&1 || { cat "$here/did" > "$here/gave-up"; exit 9; }\nturn; eof\n'
#: Nothing failed on the way.
LOOK = "[ ! -e work/gave-up ] || { cat work/gave-up >&2; exit 1; }\ncd repo; git log --format=%s; git status --short"
STEP, PHASE = ["step"], ["sh", "$root/effect phase"]
EXPLAIN = [["sh", "$root/explain"], ["sh", "$root/explain --json"]]


def world(**changes):
    return ["sh", f"$root/effect world '{json.dumps(changes)}'"]


#: `/satisfy-gate acceptance` is refused, and the Workflow then knows what it asked of the pull request.
REFUSED = [PHASE, STEP, PHASE]
#: The worker applies the report, the acceptance is satisfied, and the milestone is complete.
COMPLETES = [STEP, PHASE, STEP, PHASE]
#: After a fix: the reviews of the new bundle, the approval by policy, the checklist and the evidence of a person.
BACK = [PHASE, STEP, ["sh", "$root/effect external_review"], STEP, PHASE, STEP, ["sh", "$root/effect evidence"], PHASE]
#: The pull request is not approved: one report, one refused launch, and then a stop until a person approves it.
APPROVAL = [*REFUSED, *EXPLAIN, STEP, PHASE, STEP, PHASE, STEP, PHASE, *EXPLAIN,
            world(decision="APPROVED"), STEP, PHASE, *COMPLETES]
APPROVED = {"requires_pr_approved": True}

RUNS = {
    "reports": ("What a step reports of the pull request at the gate of the acceptance, and what the Workflow then decides.", {
        "the checks turn green while the step waits for them": {
            "world": {"checks": "pending"},
            "calls": [*REFUSED, *EXPLAIN, world(later={"at": 3, "checks": "green"}), STEP, PHASE, *EXPLAIN, *COMPLETES]},
        "no checks are asked for, and there are none: only an approval is missing": {
            "world": {"checks": "empty"}, "acceptance": {"require_ci": False, **APPROVED}, "calls": APPROVAL},
        "a person accepts the milestone: nothing is reported": {
            "world": {"checks": "green"}, "acceptance": APPROVED,
            "calls": [*REFUSED, ["sh", f"$root/effect policy '{json.dumps({**APPROVED, 'human': True})}' no"], PHASE, *EXPLAIN,
                      STEP, PHASE]},
    }),
    "reopens": ("A reviewer asks for a change: the milestone is opened again and comes back to its acceptance.", {
        "the change is made, and the milestone is accepted": {
            "world": {"checks": "pending"},
            "calls": [*REFUSED, world(checks="green", decision="CHANGES_REQUESTED"), STEP, PHASE, STEP, *BACK,
                      STEP, PHASE, *COMPLETES]},
        "what changes nothing is not reported again": {
            "world": {"checks": "pending"}, "acceptance": APPROVED,
            "calls": [*REFUSED, world(checks="green"), STEP, PHASE, STEP, PHASE, STEP, STEP, PHASE, *EXPLAIN]},
    }),
    "stops": ("Where the loop of the pull request waits for a person, and where it is not begun.", {
        "an objection does not wait for the checks": {
            "world": {"checks": "pending"},
            "calls": [*REFUSED, world(decision="CHANGES_REQUESTED"), STEP, PHASE, STEP, PHASE]},
        "the checks are green, and the approval is missing": {
            "world": {"checks": "green"}, "acceptance": APPROVED, "calls": APPROVAL},
        "the Controller knows of no pull request": {
            "world": {"checks": "pending"}, "bound": False,
            "calls": [*REFUSED, *EXPLAIN, world(checks="green"), STEP, PHASE]},
    }),
}


def spec(name, note):
    start = ["{PYTHON}", "{COMPONENT}/adapters/pr_loop_wrappers.py", "scene.json", "--explain"]
    python = ["PYTHONPATH={ORACLE}", "{PYTHON}", "-s", "-S", "-B", "-P", "-m", "controller"]
    rust = ["{RUST_TARGET}/workflow-controller-parity-cli"]
    return {"id": name, "kind": "cli", "note": note, "cwd_tree": True, "timeout": 1500, "argv": {
        "python": [*start, str(len(python)), *python, "--", "{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}",
                   "--path", "{COMPONENT}/adapters", "job_step_wrappers.run"],
        "rust": [*start, str(len(rust)), *rust, "--", "{RUST_TARGET}/workflow-controller-parity-shim"]}}


def scene(runs):
    common = {"target": "implementation", "claude": WORKER, "look": LOOK}
    out = []
    for note, stated in runs.items():
        calls = stated.pop("calls")
        given = {"any_gh": True, "notifier": True, "wait_seconds": 100, "poll_seconds": 1, "calls": calls,
                 "job_ids": [f"$job-{number:02d}" for number in range(1, 1 + calls.count(STEP))]}
        out.append({"note": note, **stated, "given": given})
    return {"common": common, "runs": out}


REPO = "$root/repo"


def runs_of_ci(steps):
    """[ACTIONS, name of the last commit, and of a release that is made: its commit, its version, whether it fails]."""
    calls = []
    for actions, tip, *release in steps:
        classify = {"call": "classify", "args": [REPO, f"${tip}", f"${tip}"]}
        calls.append({**classify, "before": actions})
        if not release:
            continue
        target, version, fails = f"${release[0]}", release[1], release[2:]
        made = [REPO, target, target, version]
        calls += [{"call": "build", "args": made, "before": [["git", "repo", "switch", "-q", "--detach", target]]},
                  {"call": "verify", "args": made},
                  {"call": "publish", "args": [REPO, f"${tip}", f"${tip}", target],
                   "before": [["git", "repo", "switch", "-q", "--detach", f"${tip}"]],
                   "on": [{"at": ["gh", "create"], "exit": 1, "err": "HTTP 500\n"}] if fails else []},
                  {**classify, "before": [["git", "repo", "switch", "-q", "main"],
                                          *({"remove": f"repo/dist/{name}"} for name in (f"pkg-{version}.txt", "SHA256SUMS"))]}]
    return [{**call, "quiet": True} for call in calls]


def land(name, message, version=None, **more):
    return {"land": message, "as": name, **({"version": version} if version else {}), **more}


HISTORY = {
    "the version is in a file": runs_of_ci([
        ([land("a", "one", "1.0.0")], "a", "a", "1.0.0"), ([land("b", "docs", "1.0.0")], "b"),
        ([land("orphan", "two", "1.1.0"), {"tag": "v1.1.0", "at": "$orphan"},
          land("c", "it is given up", "1.1.0", edit=[[["release", "abandoned_tags"], ["v1.1.0"]]])], "c"),
        ([land("d", "three", "1.1.1")], "d", "d", "1.1.1"), ([land("e", "fix", "1.1.1")], "e"),
        ([land("f", "four", "1.2.0")], "f", "f", "1.2.0", "fails"), ([land("g", "next", "1.2.0")], "g", "f", "1.2.0"),
        ([land("h", "later", "1.2.0")], "h")]),
    "the version is in the subjects from the fourth commit on": runs_of_ci([
        ([land("a", "one", "1.0.0")], "a", "a", "1.0.0"), ([land("b", "docs", "1.0.0")], "b"),
        ([land("c", "milestone", "1.0.0")], "c"),
        ([land("d", "feat: squash merges and versions of tags (#9)")], "d", "d", "1.1.0"),
        ([land("e", "docs: guide (#10)")], "e"), ([land("f", "fix: a (#11)")], "f", "f", "1.1.1", "fails"),
        ([land("g", "feat: b (#12)")], "g", "f", "1.1.1"), ([land("h", "chore: tidy (#13)")], "h", "h", "1.2.0"),
        ([land("i", "Update README.md")], "i"),
        ([land("j", "chore: settle", edit=[[["release", "bump_overrides"], {"$i": "none"}]])], "j")]),
}


def history():
    start = ["{PYTHON}", "{COMPONENT}/adapters/release_wrappers.py", "scene.json", "--"]
    return ({"id": "c24g-release-history", "kind": "cli", "cwd_tree": True, "timeout": 1500,
             "note": "The releases of a trunk, commit by commit, with one that is interrupted and one that is given up.",
             "argv": {"python": [*start, "{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path",
                                 "{COMPONENT}/adapters", "release_wrappers.call"],
                      "rust": [*start, "{RUST_TARGET}/workflow-controller-parity-shim"]}},
            {"variants": HISTORY})


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    check, stale = parser.parse_args().check, []
    found = [(spec(f"c24g-pr-{label}", note), scene(runs)) for label, (note, runs) in RUNS.items()]
    for stated, scened in [*found, history()]:
        name = stated["id"]
        for path, value, indent in (("case.json", stated, 2), ("input/scene.json", scened, 1)):
            path, text = CASES / name / path, json.dumps(value, indent=indent, ensure_ascii=False) + "\n"
            if not check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, "utf-8")
            elif not path.is_file() or path.read_text("utf-8") != text:
                stale.append(name)
    if stale:
        print("stale:", *stale, file=sys.stderr)
    return 1 if stale else 0


if __name__ == "__main__":
    sys.exit(main())
