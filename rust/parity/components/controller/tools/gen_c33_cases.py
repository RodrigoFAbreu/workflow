#!/usr/bin/env python3
"""Write the c33-* cases: scenes that the Controller's Python tests have and no older case had.

    gen_c33_cases.py           write every case.json and its input
    gen_c33_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`.
"""
import argparse
import json
import sys
from pathlib import Path

CASES = Path(__file__).resolve().parent.parent / "cases"
FOUND = {}
URL = "https://github.com/owner/name/pull/1"
#: What reads of a merged pull request show while they lag behind the merge.
LAGS = {"state": "OPEN", "mergeCommit": None, "mergedAt": None, "mergeStateStatus": "CLEAN"}
#: `git merge-tree --write-tree` needs Git 2.38. These answers in its place, `$joined` being the tree of
#: the squash, make a case the same with every Git.
NEW_GIT = [{"at": ["git", "version"], "out": "git version 2.45.1\n"},
           {"at": ["git", "merge-tree"], "out": "$joined\n"}]


def text_of(value):
    return json.dumps(value, indent=1, ensure_ascii=False) + "\n"


def case(label, note, adapter, scene, *, file="scene.json", function="call", timeout=300):
    name = f"c33-{label}"
    start = ["{PYTHON}", f"{{COMPONENT}}/adapters/{adapter}.py", file, "--"]
    python = ["{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path", "{COMPONENT}/adapters",
              function]
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True, "timeout": timeout,
            "argv": {"python": [*start, *python], "rust": [*start, "{RUST_TARGET}/workflow-controller-parity-shim"]}}
    FOUND[name] = {"case.json": text_of(spec), f"input/{file}": text_of(scene)}


# ------------------------------------------------------ the merge by the Controller

def accepted(state="READY"):
    """A bound branch with its acceptance commit, pushed, and a pull request with green checks."""
    ready = state == "READY"
    pr = {"number": 1, "url": URL, "is_draft": not ready, "head_oid": "$accepted"}
    seen = {"tip": "$accepted", "remote_branch": "$accepted", "remote_trunk": "$policy", "fresh": True, "behind": 0,
            "observed_at": "SCENE"}
    squash = [[["milestone_branches", "pull_request", "merge_method"], "squash"],
              [["milestone_branches", "pull_request", "auto_merge"], True]]
    return [
        {"land": "Policy", "as": "policy", "edit": squash},
        {"bind": "m1"},
        {"items": {"m1": {"phase": "IMPLEMENTING", "plan_path": "plans/m1.md"}}, "active": "m1"},
        {"commit": "repo", "as": "work", "message": "Plan m1\n",
         "files": {"plans/m1.md": "# Plan\n\nPull request title: `feat: add the thing`\n\nThe plan.\n"}},
        {"accept": "m1", "as": "accepted"},
        ["git", "repo", "push", "-q", "origin", "milestone/m1"],
        {"pr": {"title": "feat: add the thing", "checks": [["ci", "pass"]], "isDraft": not ready, "body": "The body.\n"}},
        {"change": "m1", "more": {"state": state, "pr": pr, "last_observation": seen,
                                  **({"accepted_head": "$accepted"} if ready else {})}}]


def preflight(*before, on=(), auto=True, call="preflight"):
    spec = {"call": call, "args": ["$root/repo", "$root/runtime", None]}
    if before:
        spec["before"] = list(before)
    if on:
        spec["on"] = list(on)
    if not auto:
        spec["options"] = {"auto_merge": False}
    return spec


def edit(**fields):
    return {"edit": 1, **fields}


def checks(result):
    return edit(checks=[["ci", result]])


def refused(text):
    """GitHub refuses the merge."""
    return {"at": ["gh", "merge"], "exit": 1, "err": text}


def lost(text, *lags):
    """GitHub merges, but the answer is an error, and `lags` is done just before."""
    return {**refused(text), "late": True, "do": list(lags)}


def merging():
    predict = preflight(call="predict")
    extra = {"commit": "repo", "as": "more", "files": {"more.txt": "more\n"}, "message": "Change more\n"}
    push = ["git", "repo", "push", "-q", "origin", "milestone/m1"]
    case("merge-held", "Ready pull requests with a commit after the acceptance: with a failing check, and pushed. "
         "The Controller sends no merge.", "trunk_wrappers",
         {"setup": accepted(), "variants": {
             "a failing check": [preflight(extra, checks("fail"), edit(mergeStateStatus="CLEAN"))],
             "also pushed": [preflight(extra, push, edit(mergeStateStatus="CLEAN"))]}},
         function="branch_wrappers.call")

    no, broke = "Squash merges are not allowed on this repository.\n", "GraphQL: Something went wrong.\n"
    foreign = "Resource not accessible by integration.\n"
    taken = {"at": ["gh", "merge"], "do": [edit(shown=LAGS)]}
    odd = {"origin": "main", "as": "odd", "message": "fix unrelated issue (#1)\n", "files": {"odd.txt": "odd\n"}}
    case("merge-again", "When the Controller sends a merge again, and when it does not: refused merges, a lost answer to "
         "the last one, and an accepted merge that GitHub does not show yet.", "trunk_wrappers",
         {"setup": accepted(), "variants": {
             "accepted, then red checks, then behind": [
                 preflight(on=[taken]), preflight(checks("fail")),
                 preflight(edit(shown={**LAGS, "mergeStateStatus": "BEHIND"})), preflight(edit(shown={}))],
             "the third merged, its answer lost": [
                 preflight(on=[refused(no)]), preflight(on=[refused(no)]),
                 preflight(on=[lost(broke, edit(shown=LAGS))]), predict, preflight(), preflight(edit(shown={}))],
             "only at CLEAN, three times": [
                 preflight(on=[refused(no)]), preflight(edit(mergeStateStatus="BLOCKED")),
                 preflight(edit(mergeStateStatus="CLEAN"), on=[refused(no)]), preflight(on=[refused(no)]), preflight(),
                 preflight({"merge": 1, "as": "squash", "method": "squash"})],
             "another commit with the suffix": [
                 preflight(odd, on=[refused(foreign)]), preflight(on=[refused(foreign)]),
                 preflight(on=[refused(foreign)])]}},
         function="branch_wrappers.call")

    two = {"merge": {"state": "sending", "head": "$accepted", "attempts": 2, "last_attempt_at": "SCENE", "refusals": 2,
                     "refusal": "no"}}
    case("stop-merge-last", "The last merge, taken while the reads of GitHub lag, stopped around every change.",
         "trunk_wrappers",
         {"setup": [*accepted(), {"change": "m1", "more": two}],
          "stops": {"call": preflight(on=[taken]),
                    "then": [predict, preflight(), preflight(edit(shown={}))]}},
         function="branch_wrappers.call", timeout=600)

    stored = {"change": "m1", "more": {"merge": {"state": "accepted", "head": "$accepted", "attempts": 1}}}
    case("merge-switch", "The setting that switches the Controller's merge off: the gate for a person, also with a merge "
         "in the record, and no change of the pull request when it is on again.", "trunk_wrappers",
         {"setup": accepted("PR_OPEN"), "variants": {
             "off, then on": [preflight(checks("pending"), auto=False), preflight(auto=False),
                              preflight(checks("pass"), auto=False), preflight()],
             "off with a merge in the record": [
                 preflight(auto=False), preflight(auto=False), {**preflight(auto=False), "call": "predict"},
                 preflight(stored, auto=False)]}},
         function="branch_wrappers.call")

    moved = [{"origin": "preview", "from": "$accepted", "as": "preview", "files": {"moved.txt": "moved\n"}},
             {"name": "joined", "of": ["origin.git", "preview^{tree}"]},
             ["git", "origin.git", "update-ref", "-d", "refs/heads/preview"],
             {"origin": "main", "as": "moved", "files": {"moved.txt": "moved\n"}}]
    case("merge-moved", "The trunk moved before the Controller's merge: the merge is sent once and verified against the "
         "tree of both, also when its answer is lost and the reads of GitHub lag.", "trunk_wrappers",
         {"setup": [*accepted(), *moved], "variants": {
             "merged": [preflight(edit(mergeStateStatus="CLEAN"), on=NEW_GIT)],
             "the answer lost, the reads lag": [
                 preflight(on=[lost(broke, edit(shown=LAGS)), *NEW_GIT]), preflight(on=NEW_GIT),
                 preflight(edit(shown={}), on=NEW_GIT)]}},
         function="branch_wrappers.call")


# ------------------------------------------------------ the binding and its pull request

PLAN = "# Plan\n\nPull request title: `feat: add the thing`\n\nThe plan.\n"
PLANNING = [{"items": {"m1": {"phase": "PLANNING", "plan_path": "plans/m1.md", "base_commit": "$policy"}},
             "active": "m1"},
            {"write": "repo/plans/m1.md", "text": PLAN}]
PUSH = ["git", "repo", "push", "-q", "origin", "milestone/m1"]
TO_TRUNK, TO_BRANCH = ["git", "repo", "switch", "-q", "main"], ["git", "repo", "switch", "-q", "milestone/m1"]
PULL = ["git", "repo", "pull", "-q", "--ff-only", "origin", "main"]
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
SQUASH = [["milestone_branches", "pull_request", "merge_method"], "squash"]
AUTO = [["milestone_branches", "pull_request", "auto_merge"], True]


def plan(title):
    return PLAN.replace("feat: add the thing", title)


def acknowledge(disposition, *before):
    spec = {"call": "acknowledge", "args": ["$root/repo", "$root/runtime", "m1", disposition]}
    return {**spec, "before": list(before)} if before else spec


def commit(name, files=None, message=None):
    files = {f"{name}.txt": f"{name}\n"} if files is None else files
    return {"commit": "repo", "as": name, "files": files, "message": message or f"Change {name}\n"}


def opened(*policy, text=PLAN):
    """A bound branch with one commit, pushed, and its draft pull request."""
    pr = {"number": 1, "url": URL, "is_draft": True, "head_oid": "$work"}
    seen = {"tip": "$work", "remote_branch": "$work", "remote_trunk": "$policy", "fresh": True, "behind": 0,
            "observed_at": "SCENE"}
    return [
        {"land": "Policy", "as": "policy", "edit": list(policy)},
        {"bind": "m1"},
        {"items": {"m1": {"phase": "IMPLEMENTING", "plan_path": "plans/m1.md"}}, "active": "m1"},
        commit("work", {"plans/m1.md": text}, "Plan m1\n"),
        PUSH,
        {"pr": {"title": "feat: add the thing", "checks": [["ci", "pass"]], "body": "The body.\n"}},
        {"change": "m1", "more": {"state": "PR_OPEN", "pr": pr, "last_observation": seen}}]


ACCEPT = {"accept": "m1", "as": "accepted"}


def binding():
    planned = {"bind": "m1", "switch": False, "more": {"state": "BRANCH_PLANNED"}}
    case("planned", "A planned branch that was never made: the exits that its refusals name, and which of them are "
         "taken while the plan is still somewhere; and a detached HEAD with no record at all.", "trunk_wrappers",
         {"setup": [{"land": "Policy", "as": "policy", "edit": []}],
          "variants": {
              "the trunk moved back, then the exit": [
                  preflight(planned, ["git", "repo", "reset", "-q", "--hard", "HEAD~"], *PLANNING),
                  preflight(["git", "repo", "switch", "-q", "-c", "milestone/m1", "$policy"]), preflight()],
              "given up with the plan in the working tree": [acknowledge("abandon", planned, *PLANNING), preflight()],
              "given up with the plan committed alone": [
                  acknowledge("abandon", planned, *PLANNING, commit("approved", {}, "Approve m1\n"),
                              {"items": {"m1": None}, "active": None})],
              "on its branch, without a plan": [
                  preflight(planned, ["git", "repo", "switch", "-q", "-c", "milestone/m1"]), acknowledge("abandon")],
              "a detached head without a record": [
                  preflight(["git", "repo", "switch", "-q", "--detach"]),
                  preflight(*PLANNING)]}},
         function="branch_wrappers.call")

    approve = {"items": {"m1": {"phase": "IMPLEMENTING", "plan_approval": {"approval_id": "PLAN-1"}}}}
    approved = commit("approval", {}, "Approve m1\n\nWorkflow-Work-Item: m1\nWorkflow-Plan-Approval: PLAN-1\n")
    case("again", "An abandoned work item whose next bind stops around every change: afterwards it is bound once, and "
         "its first pull request is one new one.", "trunk_wrappers",
         {"setup": [*opened(), edit(state="CLOSED"), TO_TRUNK, ["git", "repo", "branch", "-q", "-D", "milestone/m1"],
                    ["git", "repo", "push", "-q", "origin", "--delete", "milestone/m1"],
                    {"change": "m1", "more": {"state": "ABANDONED"}}, *PLANNING],
          "stops": {"call": preflight(), "then": [preflight(), preflight(approve, approved), preflight()]}},
         function="branch_wrappers.call", timeout=600)

    case("reopened", "A replaced pull request that is open again: refused from the branch and from the trunk until it is "
         "closed.", "trunk_wrappers",
         {"setup": opened(), "variants": {"both sides": [
             preflight(edit(state="CLOSED")), acknowledge("new-pr"), preflight(edit(state="OPEN")),
             preflight(TO_TRUNK), preflight(TO_BRANCH, edit(state="CLOSED"))]}},
         function="branch_wrappers.call")

    by_hand = {"origin": "milestone/m1", "as": "hand", "message": "Set it complete by hand\n", "files": {
        STATE: json.dumps({"work_items": {"m1": {"phase": "MILESTONE_COMPLETE", "plan_path": "plans/m1.md"}},
                           "active_work_item_id": None}) + "\n"}}
    left = [["git", "origin.git", "update-ref", "refs/pull/1/head", "$hand"],
            ["git", "origin.git", "update-ref", "-d", "refs/heads/milestone/m1"]]
    prless = [edit(state="CLOSED"), {"change": "m1", "more": {"state": "BRANCH_BOUND", "pr": None,
                                                              "superseded_prs": [1]}},
              {"accept": "m1", "as": "plain", "trailer": False}, PUSH,
              ["git", "repo", "push", "-q", "origin", "milestone/m1:main"]]
    case("early", "Work that reached the trunk before its acceptance: completed by hand on the server, with later "
         "commits, and without a pull request.", "trunk_wrappers",
         {"setup": opened(), "variants": {
             "completed on the server, from the branch": [
                 preflight(by_hand, {"merge": 1, "as": "merge"}, *left), preflight()],
             "completed on the server, from the trunk": [
                 preflight(by_hand, {"merge": 1, "as": "merge"}, *left, TO_TRUNK), preflight()],
             "a commit after the gate": [
                 preflight({"merge": 1, "as": "merge"}), preflight(), preflight(commit("more")), preflight()],
             "no pull request, from the branch": [
                 preflight(*prless), acknowledge("abandon"), preflight(TO_TRUNK, PULL)]}},
         function="branch_wrappers.call")

    child = [{"items": {"c1": {"phase": "MILESTONE_COMPLETE", "parent_work_item_id": "m1"}}},
             commit("child", {}, "Accept c1\n\nWorkflow-Work-Item: c1\n")]
    case("ready", "Readiness: a pull request that a person marked ready, the acceptance of a child before that of its "
         "parent, and a commit on a ready one, which is never pushed.", "trunk_wrappers",
         {"setup": opened(), "variants": {
             "marked by a person": [preflight(edit(isDraft=False)), preflight(ACCEPT), preflight()],
             "a child first": [preflight(*child), preflight(ACCEPT), preflight()],
             "a commit on a ready one": [preflight(ACCEPT), preflight(commit("more")), preflight()]}},
         function="branch_wrappers.call")

    dirty, clean = {"write": "repo/.gitignore", "text": "x\n"}, ["git", "repo", "checkout", "-q", "--", "."]
    case("left-commit", "A merged milestone that is not closed out while a file is changed or a commit is not merged, and "
         "that is once the commit is moved away.", "trunk_wrappers",
         {"setup": [*opened(), ACCEPT], "variants": {"from the branch": [
             preflight(), preflight({"merge": 1, "as": "merge"}, dirty), preflight(clean, commit("more")),
             preflight(["git", "repo", "branch", "keep", "milestone/m1"],
                       ["git", "repo", "reset", "-q", "--keep", "$accepted"])]}},
         function="branch_wrappers.call")


# ------------------------------------------------------ titles and notes

def squashed():
    odd = plan("feat: ab@cd").encode("utf-8").replace(b"@", b"\xff")
    case("titles", "The title that the committed plan declares: what is only in the working tree changes nothing, one "
         "that is not UTF-8 is none, an amended one goes to the pull request, and a ready one is left alone.",
         "trunk_wrappers",
         {"setup": opened(SQUASH), "variants": {
             "only in the working tree": [
                 preflight({"write": "repo/plans/m1.md", "text": plan("fix: another")}),
                 preflight({"items": {"m1": {"plan_path": "elsewhere.md"}}})],
             "not UTF-8, then amended": [
                 preflight({"write": "repo/plans/m1.md", "hex": odd.hex()}, commit("odd", {})),
                 preflight({"write": "repo/plans/m1.md", "text": plan("fix: amended")}, commit("amended", {}))],
             "ready, then edited by a person": [
                 preflight(ACCEPT), preflight(), preflight(edit(title="fix: set by a person", body="changed\n")),
                 preflight()],
             "invalid at readiness": [
                 preflight(ACCEPT, edit(title="Not one", checks=[["PR title", "fail"], ["ci", "pass"]])),
                 preflight(edit(checks=[["PR title", "pass"], ["ci", "pass"]])), preflight()],
             "a person's at readiness": [preflight(ACCEPT, edit(title="fix: set by a person")), preflight()]}},
         function="branch_wrappers.call")

    # Without a title in the plan, the one that a person sets is kept.
    case("title-none", "No title in the plan: an invalid one waits for a person, whose title is kept.", "trunk_wrappers",
         {"setup": opened(SQUASH, text="# Plan\n\nThe plan.\n"), "variants": {"a person sets it": [
             preflight(ACCEPT, edit(title="m1", checks=[["PR title", "fail"]])),
             preflight(edit(title="fix: set by a person")), preflight(edit(checks=[["PR title", "pass"]]))]}},
         function="branch_wrappers.call")

    where = [["milestone_branches", "pull_request", "release_notes"],
             {"path": "notes/{work_item_id}.md", "heading": "Release notes"}]

    def notes(text, *more):
        body = f"# m1\n\n## Release notes\n\n{text}\n\n## Afterwards\n\nMore.\n"
        if text == "CRLF":
            body = body.replace("CRLF", "one\ntwo").replace("\n", "\r\n")
        return preflight({"write": "repo/notes/m1.md", "hex": body.encode("utf-8").hex()}, ACCEPT, *more)

    refused_notes = {
        "a paragraph of trailers": "Intro.\n\nFixes: the thing\nBreaking-Change: none\n\nOutro.",
        "a paragraph of one line": "Intro.\n\nNote: this release changes the default.\n\nOutro.",
        "73 bytes": "ok\n" + "x" * 73, "72 characters, 73 bytes": "\u00e9" + "x" * 71,
        "a space at an end": "a line \nnext", "a tab": "a\tb", "carriage returns": "CRLF",
        "a marker": "see <!-- workflow-controller: x -->"}
    taken = ("A colon: inside prose.\n\n- a list\nFixes: the thing\n\nUpgrade note: read the guide.\n\n"
             "**Breaking:** none\n\n| a | b |\n|---|---|\n| 1 | 2 |")
    case("notes", "Release notes at readiness: those that a squash commit cannot carry are a gate, and the pull request "
         "is neither edited nor marked ready; the others are taken as they were committed.", "trunk_wrappers",
         {"setup": opened(SQUASH, where), "variants": {
             **{name: [notes(text)] for name, text in refused_notes.items()},
             "ordinary shapes": [notes(taken), preflight()], "72 bytes": [notes("x" * 72)]}},
         function="branch_wrappers.call")
    case("notes-long", "Release notes that are longer than a pull request takes: a gate, and no edit.", "trunk_wrappers",
         {"setup": opened(SQUASH, where), "variants": {"too long": [notes("\n".join(["x" * 70] * 1000))]}},
         function="branch_wrappers.call")

    first = [preflight({"merge": 1, "as": "first", "method": "squash"}), acknowledge("new-pr"), preflight()]
    second = [{"edit": 2, "checks": [["ci", "pass"]]}]
    merge = {"merge": 2, "as": "second", "method": "squash"}
    joined = {"name": "joined", "of": ["origin.git", "main^{tree}"]}
    resolve = [["git", "repo", "switch", "-q", "-c", "resolve"], ["git", "repo", "fetch", "-q", "origin"],
               ["git", "repo", "merge", "-q", "-X", "ours", "--no-edit", "origin/main"],
               {"name": "resolved", "of": ["repo", "HEAD"]},
               ["git", "repo", "push", "-q", "origin", "resolve:milestone/m1"],
               ["git", "origin.git", "update-ref", "refs/pull/2/head", "$resolved"], TO_BRANCH]
    # The trunk takes the state of the milestone, so that nothing conflicts.
    settle = [["git", "repo", "fetch", "-q", "origin"], ["git", "repo", "switch", "-q", "-c", "settle", "origin/main"],
              ["git", "repo", "checkout", "-q", "milestone/m1", "--", STATE], commit("settled", {}),
              ["git", "repo", "push", "-q", "origin", "settle:main"], TO_BRANCH]
    case("squash-again", "Squashed before its acceptance, then a second pull request: its squash is verified, with the "
         "trunk merged into the branch on the server, and against the tree of both.", "trunk_wrappers",
         {"setup": opened(SQUASH), "variants": {
             "the conflict resolved on the server": [
                 *first, preflight(*second, ACCEPT), preflight(*resolve, merge),
                 preflight(["git", "repo", "merge", "-q", "--ff-only", "$resolved"])],
             "no conflict": [
                 *first, preflight(*second, commit("next"), ACCEPT),
                 preflight(*settle, merge, joined, on=NEW_GIT)]}},
         function="branch_wrappers.call")


# ------------------------------------------------------ the wait for the release

def released():
    version = {"pyproject.toml": "[project]\nname = \"pkg\"\nversion = \"1.1.0\"\n"}
    on = [["release", "enabled"], True]
    ready = accepted()
    ready[0] = {**ready[0], "edit": [SQUASH, AUTO, on], "version": "1.0.0"}
    ready[3] = {**ready[3], "files": {**ready[3]["files"], **version}}
    done = [*ready, {"merge": 1, "as": "squash", "method": "squash"},
            {"change": "m1", "more": {"state": "MERGED_SQUASHED", "merged_head": "$accepted", "merge_commit": "$squash"}},
            ["git", "repo", "fetch", "-q", "origin"]]
    tag, publish = {"tag": "v1.1.0", "at": "$squash"}, {"release": "v1.1.0", "at": "$squash"}
    side = [{"origin": "side", "from": "$policy", "as": "side", "files": {"side.txt": "side\n"}},
            ["git", "repo", "fetch", "-q", "origin"]]
    case("release", "What the wait finds about the squash commit: a higher version, a tag off the trunk, a tag that shows "
         "late or never, a trunk that went back, so that the fetch is refused, and a commit that is not on the trunk.", "trunk_wrappers",
         {"setup": done, "variants": {
             "a higher version": [preflight({"tag": "v2.0.0", "at": "$policy"}), preflight()],
             "the tag is off the trunk": [
                 preflight(*side, {"tag": "v1.1.0", "at": "$side"}, {"release": "v1.1.0", "at": "$side"})],
             "the tag shows late": [preflight(publish, on=[{"at": ["sleep"], "nth": 1, "do": [tag]}])],
             "the tag never shows": [preflight(publish)],
             "there is no tag yet, and the record stays as it is": [preflight(call="repository_preflight")],
             "the trunk went back, so that the fetch is refused": [
                 preflight(["git", "origin.git", "update-ref", "refs/heads/main", "$policy"]), preflight()],
             "the commit is not on the trunk": [
                 preflight(*side, {"change": "m1", "more": {"merge_commit": "$side"}}), preflight()]}},
         function="branch_wrappers.call")

    failed = {"run": "$squash", "conclusion": "failure"}
    fetch = ["git", "repo", "fetch", "-q", "origin"]
    later = [{"origin": "main", "as": "later", "files": {"later.txt": "later\n"}}, fetch]
    last = [{"origin": "main", "as": "last", "files": {"last.txt": "last\n"}}, fetch]
    at_later = [{"tag": "v1.1.0", "at": "$later"}, {"release": "v1.1.0", "at": "$later"}]

    def ends(name, conclusion):
        return {"run": f"${name}", "id": {"squash": 100, "later": 101, "last": 102}[name], "conclusion": conclusion}

    started = {"run": "$later", "status": "in_progress"}
    unpublished = [
        preflight(failed, *later, at_later[0], {"run": "$later", "conclusion": "failure"}),
        preflight(*last, {"run": "$last", "status": "in_progress"})]
    case("release-covered", "Later commits of the trunk with the same version: their run publishes at their own commit, or "
         "goes on with the tag of the squash commit, and a newer run after a failed one.", "trunk_wrappers",
         {"setup": done, "variants": {
             "the same version at a later commit": [
                 preflight({"run": "$squash", "status": "queued"}), preflight(*later, ends("squash", "cancelled")),
                 preflight(started), preflight(*at_later, ends("later", "success"))],
             "no run of the squash commit": [preflight(*later, {"run": "$later", "conclusion": "success"}, *at_later)],
             "its own tag, published later": [
                 preflight(tag, failed, *later, started), preflight(publish, ends("later", "success"))],
             "a failed tag, published by a newer run": [
                 *unpublished, preflight(at_later[1], ends("last", "success"))],
             "a failed tag, nothing by a newer run": [*unpublished, preflight(ends("last", "success"))]}},
         function="branch_wrappers.call")

    case("release-rewritten", "A rebase in place of the Controller's squash: no wait for a release and no read of the "
         "runs.", "trunk_wrappers",
         {"setup": ready, "variants": {
             "rebased": [preflight({"merge": 1, "as": "rebased", "method": "rebase"}), preflight()]}},
         function="branch_wrappers.call")


# ------------------------------------------------------ a carry whose Controller is lost after the landing

def carried():
    look = ". ./lib.sh; look s; cat s/ops.log"
    drift = "echo '#' >> s/m/scripts/workflow_state.py"
    case("carry-landed", "The Controller is lost after the commits of the implementer were landed and before their files are "
         "carried: given up, or under an installation that has drifted since, nothing is carried and the clone is kept.",
         "job_resume_wrappers",
         {"common": {"carry": {"kind": "impl", "role": "apply-implementation-review", "worked": True}, "lost": 6,
                     "look": look},
          "runs": [
              {"note": "resumed", "given": {}},
              {"note": "given up", "given": {"calls": [["abandon", "job1"]]}},
              {"note": "drifted since", "given": {"calls": [["sh", drift], ["resume"]],
                                                  "drift": "the installation has drifted"}}]},
         file="calls.json", function="job_resume_wrappers.run", timeout=600)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    merging()
    binding()
    squashed()
    released()
    carried()
    differ = []
    for name, files in FOUND.items():
        for relative, text in files.items():
            path = CASES / name / relative
            if path.is_file() and path.read_text("utf-8") == text:
                continue
            differ.append(f"{name}/{relative}")
            if not args.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, "utf-8")
    foreign = sorted(path.name for path in CASES.glob("c33-*") if path.name not in FOUND)
    print("\n".join([*differ, *(f"{name} is not of this generator" for name in foreign)] or ["nothing differs"]))
    return 1 if foreign or (args.check and differ) else 0


if __name__ == "__main__":
    sys.exit(main())
