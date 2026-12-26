#!/usr/bin/env python3
"""Generate the cases for behaviour of the Python test classes that no slice's cases showed.

Every case takes the repository fixture of a committed case of its family and edits it, so this
generator reads those cases and writes only the ids it names (none of the cases it reads).

Usage: gen_cases.py CASES_DIR        (writes CASES_DIR/<id>/case.json and, for rt3, input/)
"""
import copy
import json
import shutil
import sys
from pathlib import Path

PARITY = Path(__file__).resolve().parents[2]
SOURCES = PARITY / "cases"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
POLICY = "docs/ai-workflow/GATE_POLICY.json"
FLOOR = "gate_policy_floor"
TRAILER = "Workflow-Gate-Policy-Floor"
#: The stamp of the recorded floor commits this generator's floor fixtures come from.
NOW = "2026-02-02T00:00:00Z"


def source(name):
    return json.loads((SOURCES / name / "case.json").read_text())


def dump(state):
    """The state file's serialisation."""
    return json.dumps(state, indent=2) + "\n"


def derive(base, case_id, description):
    case = copy.deepcopy(source(base))
    case["id"] = case_id
    case["description"] = description
    return case


# -- the gate-policy floor command ------------------------------------------------------------


def floor_cases():
    records = source("git5f-floor-cli-records-with-now")["repo"]
    pending = source("git5f-floor-cli-recovers-pending")["repo"]
    policy = records["untracked"][POLICY]
    completed = records["commits"][-1]["files"][STATE]
    waiting = pending["unstaged"][STATE]
    digest = json.loads(waiting)[FLOOR]["digest"]

    def with_other(text):
        state = json.loads(text)
        state["work_items"]["other"] = {"work_item_id": "other", "phase": "IMPLEMENTING"}
        return dump(state)

    def with_floor(text, **fields):
        state = json.loads(text)
        state[FLOOR].update(fields)
        return dump(state)

    def committed_floor():
        """The repository after a successful run: the waiting floor committed."""
        repo = copy.deepcopy(pending)
        del repo["unstaged"]
        repo["commits"].append({
            "id": "fc", "files": {STATE: waiting},
            "message": f"chore: record gate policy floor {digest[:12]}\n\n{TRAILER}: {digest}\n"})
        return repo

    def case(name, description, repo, args=("wi",), setup=None):
        built = derive("git5f-floor-cli-records-with-now", f"git5f-floor-cli-{name}", description)
        built["args"] = list(args)
        built["kwargs"] = {"setup": setup} if setup else {}
        built["repo"] = repo
        return built

    repo = copy.deepcopy(records)
    repo["unstaged"] = {STATE: with_other(completed)}
    yield case("foreign-item-not-committed",
               "another item's uncommitted edit stays out of the floor commit", repo, ("wi", NOW))

    repo = copy.deepcopy(pending)
    repo["unstaged"] = {STATE: with_other(waiting)}
    yield case("recovers-foreign-item",
               "a waiting floor is committed without another item's uncommitted edit", repo)

    repo = copy.deepcopy(pending)
    repo["staged"] = {STATE: waiting}
    del repo["unstaged"]
    yield case("recovers-staged", "a run stopped after staging is completed by the next one", repo)

    repo = copy.deepcopy(pending)
    repo["staged"] = {STATE: waiting}
    repo["unstaged"] = {STATE: with_other(waiting)}
    yield case("staged-foreign-edit-refused",
               "a staged floor with another item's edit in the file is refused", repo)

    repo = copy.deepcopy(pending)
    repo["staged"] = {"x.txt": "x"}
    yield case("recovery-dirty-index",
               "a waiting floor with a foreign staged path is refused, state_changed false", repo)

    yield case("error-after-state-write",
               "staging fails after the state write: state_changed true, no commit",
               copy.deepcopy(records), setup=[{"write": ".git/index.lock", "text": ""}])

    hook = ".git/hooks/commit-msg"
    yield case("recovery-commit-invalid",
               "the validator refuses a recovery commit: the commit is named, state_changed false",
               copy.deepcopy(pending), setup=[
                   {"write": hook, "text": "#!/bin/sh\nsed -i 's/^" + TRAILER + ":.*/" + TRAILER
                    + ": 0000/' \"$1\"\n"},
                   {"chmod": hook, "mode": "755"}])

    repo = committed_floor()
    repo["unstaged"] = {STATE: with_floor(waiting, recorded_at="2031-01-01T00:00:00Z")}
    repo["staged"] = {"x.txt": "x"}
    repo["untracked"] = {POLICY: policy}
    yield case("nothing-waiting-dirty-index",
               "a recorded floor with only recorded_at edited answers null, a foreign path staged",
               repo)

    repo = copy.deepcopy(records)
    del repo["untracked"]
    repo["commits"] = [{"id": "c0", "message": "complete\n", "files": {STATE: dump(
        {"schema_version": 1, "work_items": json.loads(completed)["work_items"]})}}]
    repo["staged"] = {"x.txt": "x"}
    yield case("no-floor-dirty-index",
               "no floor recorded and none due answers null, a foreign path staged", repo)

    looser = json.loads(waiting)
    looser[FLOOR] = json.loads(completed)[FLOOR]
    repo = committed_floor()
    repo["unstaged"] = {STATE: dump(looser)}
    yield case("looser-edit-nothing-pending",
               "a looser edit of the recorded floor commits nothing and the committed floor returns",
               repo)

    repo = committed_floor()
    repo["unstaged"] = {STATE: with_floor(waiting, digest="0" * 64)}
    repo["staged"] = {"x.txt": "x"}
    yield case("record-invalid-dirty-index",
               "a damaged recorded floor is refused with its code before the index check", repo)

    broken = json.loads(completed)
    broken[FLOOR] = {"policy": {}, "digest": "x", "recorded_at": "t", "observed": []}
    repo = copy.deepcopy(records)
    del repo["untracked"]
    repo["commits"].append({"id": "bad", "files": {STATE: dump(broken)}, "message": "malformed floor\n"})
    yield case("provenance-failed-nothing-waiting",
               "a failed provenance is refused although no floor waits", repo)

    observed = committed_floor()
    observed["unstaged"] = {STATE: with_floor(waiting, observed=["0" * 64])}
    observed["untracked"] = {POLICY: policy}
    yield case("observed-edit-nothing-pending",
               "a recorded floor with only observed edited commits nothing", observed)

    undigested = json.loads(waiting)
    del undigested[FLOOR]["digest"]
    repo = committed_floor()
    repo["unstaged"] = {STATE: dump(undigested)}
    yield case("record-without-digest", "a recorded floor without its digest is refused with its code", repo)

    plain = {"schema_version": 1, "work_items": json.loads(completed)["work_items"]}
    no_floor = copy.deepcopy(records)
    del no_floor["untracked"]
    no_floor["commits"] = [{"id": "c0", "message": "complete\n", "files": {STATE: dump(plain)}}]
    repo = copy.deepcopy(no_floor)
    repo["unstaged"] = {STATE: dump(plain | {FLOOR: {
        "policy": {"x": 1}, "digest": "0" * 64, "recorded_at": "t", "observed": []}})}
    yield case("record-malformed-policy", "a waiting floor whose policy is malformed is refused with its code", repo)

    looser_than_broken = copy.deepcopy(broken)
    looser_than_broken[FLOOR] = json.loads(completed)[FLOOR]
    repo = copy.deepcopy(records)
    del repo["untracked"]
    repo["commits"].append({"id": "bad", "files": {STATE: dump(broken)}, "message": "malformed floor\n"})
    repo["unstaged"] = {STATE: dump(looser_than_broken)}
    yield case("provenance-failed", "a failed provenance is refused although a valid floor waits", repo)
    repo = copy.deepcopy(repo)
    repo["staged"] = {"x.txt": "x"}
    yield case("provenance-failed-dirty-index",
               "a failed provenance is refused with its code before the index check", repo)

    built = derive("git5f-floor-pending-floor-not-virtual-observed-stricter",
                   "git5f-floor-pending-floor-not-virtual-dirty-index",
                   "a floor that is not the computed one is refused before the index check")
    built["repo"]["staged"] = {"x.txt": "x"}
    yield built

    for name, description, step in (
            ("state-missing", "no state file", {"remove": STATE}),
            ("state-not-json", "a state file that is not JSON", {"write": STATE, "text": "{nope"}),
            ("state-list", "a state file holding a list", {"write": STATE, "text": "[]"})):
        built = case(name, description, copy.deepcopy(records), setup=[step])
        if name == "state-not-json":
            # The refusal names the state file by its absolute path (as git5g3-agc-state-corrupt).
            built["normalize"] = [{"name": "tmp-paths", "where": "stdout:re:.*"}]
        yield built

    two = derive("git5g3-cli-two-of-the-group", "git5g3-cli-floor-with-another-of-the-group",
                 "--commit-gate-policy-floor is exclusive with the other options of the group")
    for side in ("python", "rust"):
        two["argv"][side][-4:] = ["--commit-gate-policy-floor", "a", "--acceptance-gate", "b"]
    yield two
    for flag in ("--plan-review-publication-status", "--finding-dispositions", "--satisfy-acceptance",
                 "--write-findings-record"):
        other = derive("git5g3-cli-two-of-the-group", f"git5g3-cli-floor-with-{flag[2:]}",
                       f"--commit-gate-policy-floor is exclusive with {flag}")
        for side in ("python", "rust"):
            other["argv"][side][-4:] = ["--commit-gate-policy-floor", "a", flag, "b"]
        yield other


# -- the pending APPLYING_REVIEW_FEEDBACK commit ----------------------------------------------


def pending_entry_cases():
    base = "git5c-commit-pending-review-entry-local-to-applying-commits"
    fixture = source(base)["repo"]
    head = json.loads(fixture["commits"][0]["files"][STATE])
    working = json.loads(fixture["unstaged"][STATE])

    def states(version, head_phase):
        h, w = copy.deepcopy(head), copy.deepcopy(working)
        for state in (h, w):
            state["work_items"]["w1"]["governing_workflow_version"] = version
        h["work_items"]["w1"]["phase"] = head_phase
        return h, w

    def case(name, description, h, w, staged=None):
        built = derive(base, f"git5c-commit-pending-review-entry-{name}", description)
        built["repo"]["commits"][0]["files"][STATE] = dump(h)
        built["repo"]["unstaged"] = {STATE: dump(w)}
        if staged is not None:
            built["repo"]["staged"] = {STATE: dump(staged)}
        return built

    local = "AWAITING_LOCAL_IMPLEMENTATION_REVIEW"
    terminal = "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"
    yield case("version-2-1-local-head-refused", "a 2.1 item refuses a HEAD phase outside its set",
               *states("2.1", local))
    yield case("version-2-1-terminal-head-commits", "a 2.1 item commits from the terminal phase",
               *states("2.1", terminal))
    yield case("version-2-2-terminal-head-commits",
               "a 2.2 item commits from a recovered terminal HEAD", *states("2.2", terminal))

    ledger = {"F-0123456789ab": {"digest": "0123456789ab" + "0" * 52, "text": "O1: x", "raised": [{
        "stage": "implementation", "role": "LOCAL_MODEL_IMPLEMENTATION_REVIEW", "round": 1,
        "review_content_id": "c-1", "verdict": "REVISE", "at": "t"}]}}
    other = {"phase": "IMPLEMENTING", "state_revision": 1}
    h, w = states("2.2", local)
    h["work_items"]["w2"] = dict(other)
    w["work_items"]["w2"] = dict(other, optional_findings=ledger)
    w["work_items"]["w1"]["optional_findings"] = ledger
    w["work_items"]["w1"]["implementation_review_stages"] = {"local": {"verdict": "APPROVE"}}
    yield case("own-ledgers-ride-in",
               "the item's optional findings and review stages are committed, another item's "
               "findings are not", h, w)

    h, w = states("2.2", local)
    h["work_items"]["w2"] = dict(other)
    w["work_items"]["w2"] = dict(other, phase="SELF_REVIEWING_IMPLEMENTATION")
    scoped = copy.deepcopy(h)
    scoped["work_items"]["w1"] = copy.deepcopy(w["work_items"]["w1"])
    yield case("staged-scoped-state-resumes",
               "an interrupted scoped staging resumes while another item's change stays unstaged",
               h, w, staged=scoped)


# -- manual ingest and Optional findings -------------------------------------------------------


def ingest_cases():
    feedback = ".ai-review/wi/feedback/REVIEW_FEEDBACK.md"
    optional = "## Optional findings\n\n- O1: add a test\n- O2: rename x\n"

    def case(base, name, description, blocking=False):
        built = derive(base, name, description)
        text = built["repo"]["untracked"][feedback]
        assert "## Optional findings\n\nNone.\n" in text
        text = text.replace("## Optional findings\n\nNone.\n", optional)
        if blocking:
            assert "## Blocking findings\n\nNone.\n" in text
            text = text.replace("## Blocking findings\n\nNone.\n",
                                "## Blocking findings\n\n- a blocking finding\n")
        built["repo"]["untracked"][feedback] = text
        return built

    yield case("a2bii-ing-revise", "a2bii-ing-revise-optional",
               "a manual plan REVISE records its Optional findings")
    yield case("a2d-ing-approve", "a2d-ing-approve-optional",
               "a manual implementation APPROVE records its Optional findings")
    yield case("a2d-ing-revise", "a2d-ing-revise-optional",
               "a manual implementation REVISE records its Optional findings and commits them")
    yield case("a2bii-ing-approve", "a2bii-ing-approve-blocking",
               "a plan APPROVE with a Blocking finding records nothing", blocking=True)
    yield case("a2d-ing-approve", "a2d-ing-approve-blocking",
               "an implementation APPROVE with a Blocking finding records nothing", blocking=True)


# -- the bundle copy's containment -------------------------------------------------------------


def copy_cases():
    case = derive("g2-copy-containment", "g2-copy-symlinked-directory",
                  "a changed tracked file below a symlinked directory that leaves the repository "
                  "is not copied")
    del case["normalize"]
    case["normalize"] = [{"name": "utc-now",
                          "where": "file:.ai-review/current/CHANGED_FILES.txt:re:^generated:"}]
    case["env"] = {"PARITY_G2_FAULT": "archive", "PARITY_G2_ASSUME_UNCHANGED": "1"}
    case["repo"] = {"commits": [
        {"id": "base", "message": "base", "files": {
            ".gitignore": "/.ai-review/\n", "kept.md": "kept\n", "glob/x.md": "glob target\n"}},
        {"id": "tip", "message": "tip", "files": {"sub/f": "tracked\n"}},
    ], "untracked": {"glob/[x].md": "untracked glob name\n"}}
    # `sub` becomes a link to a directory outside the repository (excluded, so never
    # intent-to-added); `dirlink` is a changed link to that directory, skipped silently.
    setup = ("mkdir ../outside-fixture && printf 'outside fixture data\\n' > ../outside-fixture/f && "
             "rm -r sub && ln -s ../outside-fixture sub && ln -s ../outside-fixture dirlink && "
             "echo /sub >> .git/info/exclude && "
             'exec "$@"')
    for side in ("python", "rust"):
        case["argv"][side] = ["sh", "-c", setup, "sh", *case["argv"][side]]
    yield case, {".ai-review/current/CONTEXT_FILES.txt": "kept.md\nsub/f\nglob/[x].md\n"}


# -- the order of the early plan checks --------------------------------------------------------


def early_check_cases():
    plan = "docs/ai-workflow/WORKFLOW_V2_PLAN.md"
    sweep = 'plan review: governing_workflow_version in ("1", "2.1", "2.2")'
    swept = source("g2-plan-sweep")["repo"]["unstaged"][plan]
    assert sweep in swept

    case = derive("g2-plan-sweep", "g2-plan-anchors-before-sweep",
                  "a missing anchor pair and a version list: the anchors check answers first")
    text = source("g2-plan-anchors-missing")["repo"]["unstaged"][plan]
    case["repo"]["unstaged"][plan] = text + "\n" + sweep + "\n"
    yield case

    case = derive("g2-plan-sweep", "g2-plan-sweep-before-declaration",
                  "a version list and an unclassified Files path: the sweep answers first")
    assert "CP1 -- CP1.\n" in swept
    case["repo"]["unstaged"][plan] = swept.replace(
        "CP1 -- CP1.\n", "CP1 -- CP1.\n**Files:** `newtree/module.py`\n")
    yield case


# -- the plan-stage identity, the review ledgers and the cross-device refusal ------------------


def identity_cases():
    base = "fg-wfwi-ambient-excluded"

    def case(name, description, filemode=None, unstaged=None):
        built = derive(base, f"fg-wfwi-{name}", description)
        del built["repo"]["untracked"]
        if unstaged:
            built["repo"]["unstaged"] = unstaged
        if filemode:
            built["kwargs"] = {"setup": [{"git": ["config", "core.fileMode", filemode]}]}
        return built

    files = source(base)["repo"]["commits"][-1]["files"]
    yield case("filemode-true", "the unchanged tree under core.fileMode true", filemode="true")
    yield case("filemode-false", "the unchanged tree under core.fileMode false", filemode="false")
    yield case("state-rewritten-unstaged", "the state file rewritten but not staged",
               unstaged={STATE: files[STATE].replace('"base_commit": "v0"', '"base_commit": "v0",\n      '
                                                     '"plan_approval": {"status": "CURRENT"}')})
    for name in ("registry", "mapping"):
        path = f"docs/{name}.json"
        yield case(f"{name}-edited", f"an edit of the {name} file changes the id",
                   unstaged={path: dump(dict(json.loads(files[path]), edited=True))})


def ledger_chain_case():
    """Local and manual implementation ledger writes through the steps, then the gate check,
    which reads the provenance interval, in one run."""
    case = derive("a2d-rec-approve", "a2d-rec-then-ing-gate-check",
                  "record-local, ingest-manual and gate check in one run: the provenance interval "
                  "is still reachable after both ledger writes")
    local = case["repo"]["untracked"][".ai-review/verdict.md"]
    case["repo"]["untracked"][".ai-review/manual.md"] = local.replace(
        "LOCAL_MODEL_IMPLEMENTATION_REVIEW", "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW").replace("Round: 1\n", "")
    script = ('now=2026-12-12T00:00:00Z; "$@" --now $now review record-local --stage implementation '
              '--verdict-file .ai-review/verdict.md && "$@" --now $now review ingest-manual --stage '
              'implementation --two-stage-only true --verdict-file .ai-review/manual.md && "$@" --now '
              '$now gate check --stage implementation; s=$?; { git rev-parse HEAD; git status '
              '--porcelain=v1 --untracked-files=no; } > .a2a-git 2>&1; exit $s')
    for side in ("python", "rust"):
        argv = case["argv"][side]
        program = argv[argv.index("sh", 3) + 1:argv.index("--now")]
        case["argv"][side] = ["sh", "-c", script, "sh", *program]
    return case


def cross_device_case():
    base = "rt3-remove-cross-device-selection"
    case = derive(base, "rt3-remove-cross-device-selection-apply",
                  "cross device selection with --apply")
    argv = case["args"][0]["argv"]
    argv.insert(argv.index("--json"), "--apply")
    return case, SOURCES / base / "input"


def write(directory, case):
    folder = directory / case["id"]
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "case.json").write_text(json.dumps(case, indent=2) + "\n")
    print(case["id"])
    return folder


def main():
    directory = Path(sys.argv[1])
    for builder in (floor_cases, pending_entry_cases, ingest_cases, early_check_cases, identity_cases):
        for case in builder():
            write(directory, case)
    write(directory, ledger_chain_case())
    for case, files in copy_cases():
        folder = write(directory, case)
        for name, text in files.items():
            target = folder / "input" / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(text)
    case, tree = cross_device_case()
    folder = write(directory, case)
    shutil.rmtree(folder / "input", ignore_errors=True)
    shutil.copytree(tree, folder / "input", symlinks=True)


if __name__ == "__main__":
    main()
