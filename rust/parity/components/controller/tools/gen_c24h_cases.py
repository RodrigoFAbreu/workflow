#!/usr/bin/env python3
"""Write the c24h-* cases: what a hub is told when a step or a run sees that a pull request was merged.

    gen_c24h_cases.py           write every case.json and input/scene.json
    gen_c24h_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. `adapters/merge_notice_wrappers.py` makes the scenes
and says what a run holds.
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "adapters"))
from gen_c23b_cases import CASES, PYTHON, RUST, item, scene_text, settings

START = ["{PYTHON}", "{COMPONENT}/adapters/merge_notice_wrappers.py", "scene.json"]
FOUND = {}
STEP, RUN = ["step", "repo"], ["run", "repo"]


def case(label, note, runs, common):
    name = f"c24h-{label}"
    assert name not in FOUND, name
    FOUND[name] = ({"id": name, "kind": "cli", "note": note, "cwd_tree": True, "timeout": 600,
                    "argv": {"python": [*START, *PYTHON], "rust": [*START, *RUST]}},
                   {"common": common, "runs": [{"note": note, **run} for note, run in runs.items()]})


# ------------------------------------------------------- a pull request that is ready

def quick(**more):
    return settings(notifications={"attempts": 1, "retry_seconds": 1, "timeout_seconds": 5}, **more)


PULL = "https://github.com/owner/name/pull/1"
SQUASH = [["milestone_branches", "pull_request", "merge_method"], "squash"]
#: The Controller merges, and then waits for the release of what it merged.
MERGES = [SQUASH, [["milestone_branches", "pull_request", "auto_merge"], True], [["release", "enabled"], True]]


def ready(bucket, edit=MERGES):
    """`wi-1` is accepted on its branch, and its pull request is ready, with checks that say `bucket`."""
    return [
        {"land": "Policy", "as": "policy", "version": "1.0.0", "edit": edit},
        {"bind": "wi-1"},
        {"items": {"wi-1": item("wi-1", "IMPLEMENTING", plan_path="plans/wi-1.md", base_commit="$policy")}, "active": "wi-1"},
        {"write": "repo/plans/wi-1.md", "text": "# Plan\n\nPull request title: `feat: add the thing`\n\nThe plan.\n"},
        {"commit": "repo", "as": "approval", "files": {},
         "message": "Approve wi-1\n\nWorkflow-Work-Item: wi-1\nWorkflow-Plan-Approval: PLAN-1\n"},
        {"accept": "wi-1", "as": "accepted"},
        ["git", "repo", "push", "-q", "origin", "milestone/wi-1"],
        {"pr": {"headRefName": "milestone/wi-1", "isDraft": False, "title": "feat: add the thing", "checks": [["ci", bucket]]}},
        {"change": "wi-1", "more": {"state": "READY", "accepted_head": "$accepted", "pr": {
            "number": 1, "url": PULL, "is_draft": False, "head_oid": "$accepted"}}}]


def seen(gate):
    """The run waits at `gate`."""
    return f"grep '\"waiting\"' rt/runs/*/events.jsonl | grep -q {gate}"


PASSED = {"edit": 1, "checks": [["ci", "pass"]]}
RELEASED = [{"tag": "v1.0.0", "at": "origin/main"}, {"release": "v1.0.0", "at": "origin/main"}]
#: How many notices were sent of each kind, over all runs.
TOLD = {"sh": "cat rt/notifications.jsonl rt/runs/*/notifications.jsonl 2> /dev/null | grep '\"attempts\"' | sed 's/.*\"event_type\": \"\\([a-z_]*\\)\".*\"status\": "
              "\"\\([a-z]*\\)\".*/\\1 \\2/' | sort | uniq -c | sed 's/^ *//'"}
MERGED = "grep -q merged_squashed rt/repositories/*/milestones/wi-1/events.jsonl"


def merge_cases():
    common = {"claude": "echo started >> $root/work/unwanted; exit 0\n", "hub": True, "files": quick(), "branch": ready("pass")}
    case("merge-released", "A run waits at the pull request until it can merge it and until its release is there: the hub is told of "
         "the merge once, of the release once, and of the end of the run.", {
             "from open checks to the release": {
                 "branch": ready("pending"), "files": quick(merge={"poll_seconds": 10}), "calls": [{"args": RUN, "on": [
                     {"at": ["gh", "pr", "checks"], "nth": 2, "do": [PASSED, {"edit": 1, "shown": {"mergeStateStatus": "UNKNOWN"}}]},
                     {"at": ["gh", "pr", "checks"], "nth": 3, "do": [{"edit": 1, "shown": {}}]},
                     {"at": ["gh", "release", "view"], "nth": 2, "do": RELEASED}]}, TOLD]},
         }, common)
    case("merge-seen", "A step merges and ends at the gate of the release: the hub is told of the merge, and the next step says the "
         "same with the same identity.", {
             "a step that merges, and the next one": {"calls": [STEP, STEP, TOLD]},
         }, common)
    case("merge-interrupted", "A Ctrl-C while a run waits for the release of what it has merged: the hub is told of the merge all "
         "the same.", {
             "in the pause of the wait": {"calls": [
                 {"args": RUN, "when": f"{seen('release_pending')} && python3 asleep.py", "then": "INT"}, TOLD]},
         }, common)
    old = {"write": "repo/.workflow-manager/installation.json", "text": json.dumps(
        {"schema_version": 1, "workflow_version": "2.13.0", "profile": "runtime", "managed": {}})}
    by_hand = [{"merge": 1, "as": "merged", "method": "squash"}]
    case("merge-refused", "A step sees the merge and is refused after it: the hub is told of the merge and of the refusal, and the "
         "refusal is the end of the step.", {
             # Somebody takes the merge out of the trunk, there and here, between the two looks of the step at the remote.
             "the merge is not on the trunk any more": {"branch": ready("pass", [SQUASH]), "calls": [{"act": by_hand, "on": [
                 {"at": ["git", "fetch"], "nth": 2, "do": [
                     ["git", "origin.git", "update-ref", "refs/heads/main", "$policy"],
                     ["git", "repo", "update-ref", "refs/remotes/origin/main", "$policy"]]}], "args": STEP}, TOLD]},
             "the trunk here has a commit of its own": {"branch": [*ready("pass", [SQUASH]), [
                 "git", "repo", "branch", "-f", "main", "$approval"]], "calls": [{"act": by_hand, "args": STEP}, TOLD]},
             "the installed Workflow is another one after the merge": {"calls": [
                 {"args": STEP, "on": [{"at": ["gh", "release", "view"], "do": [old]}]}, TOLD]},
         }, common)
    lost = {"args": STEP, "on": [{"at": ["gh", "release", "view"], "until": "never", "exit": 1}],
            "when": f"{MERGED} && ! cat rt/runs/*/notifications.jsonl | grep pr_merged", "then": "kill -KILL $(cat work/side)"}
    case("merge-recovered", "The Controller is killed after it saw the merge and before it told the hub: the next step tells it before "
         "it looks at the pull request.", {
             "the next step, held at its first look": {"calls": [
                 lost, TOLD, {"args": STEP, "on": [{"at": ["git", "fetch"], "nth": 1, "until": "go"}],
                              "when": "cat rt/runs/*/notifications.jsonl | grep pr_merged | grep -q sent", "then": "touch go"},
                 STEP, TOLD]},
         }, common)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    merge_cases()
    wrong = []
    for name, (spec, scene) in FOUND.items():
        texts = {"case.json": json.dumps(spec, indent=2, ensure_ascii=False) + "\n", "input/scene.json": scene_text(scene)}
        for path, text in texts.items():
            path = CASES / name / path
            if check and (not path.exists() or path.read_text("utf-8") != text):
                wrong.append(str(path))
            elif not check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, "utf-8")
    known = {path.name for path in CASES.glob("c24h-*")}
    wrong += sorted(known - FOUND.keys())
    print("\n".join(wrong) if wrong else f"{len(FOUND)} cases")
    return bool(wrong)


if __name__ == "__main__":
    sys.exit(main())
