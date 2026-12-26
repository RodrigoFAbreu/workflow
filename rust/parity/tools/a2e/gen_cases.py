#!/usr/bin/env python3
"""Build A2e CLI fixtures from frozen-function and lifecycle case repositories."""

import copy
import hashlib
import importlib.util
import json
import shlex
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
PARITY = HERE.parent.parent
sys.path.insert(0, str(PARITY))
import parity

spec = importlib.util.spec_from_file_location("a2a_cases", HERE.parent / "a2a" / "gen_cases.py")
a2a = importlib.util.module_from_spec(spec)
spec.loader.exec_module(a2a)

WSJ = a2a.WSJ
CONFIG = "docs/ai-workflow/WORKFLOW_CONFIG.json"
POLICY = "docs/ai-workflow/GATE_POLICY.json"
MILESTONE = "docs/ACTIVE_MILESTONE.md"
FEEDBACK = ".ai-review/wi/feedback/FUNCTIONAL_REVIEW.md"
MARKER = FEEDBACK.replace(".md", ".consumed")
DISPOSITIONS = "docs/ai-workflow/registry/wi-dispositions.json"
PHASE = "AWAITING_FUNCTIONAL_REVIEW"
DONE = "MILESTONE_COMPLETE"
CHECKLIST = "# Functional review checklist\n\n1. Run the tests.\n"
FINDINGS = "# Functional review\n\nOne finding.\n"
CONFIRMED = ["--work-item", "wi", "--confirmation", "approve wi acceptance"]
COMPLETE = ["accept", "complete", *CONFIRMED]
PREFLIGHT = ["accept", "preflight", *CONFIRMED]
FINISH = ["accept", "finish", "--work-item", "wi"]
SATISFY = ["gate", "satisfy", "--stage", "acceptance", "--work-item", "wi"]
ADOPT = ["legacy", "adopt", "--work-item", "wi",
         "--required-active-milestone-substring", "legacy-1"]
CREATE = ["remediation", "create-child", "--parent", "wi", "--plan-path", "docs/new-plan.md"]
EVIDENCE = (
    '"$@" > .git/a2e-out 2> .git/a2e-err; s=$?; '
    'sed "s#$PWD#<CWD>#g" .git/a2e-out; sed "s#$PWD#<CWD>#g" .git/a2e-err >&2; '
    '{ git rev-parse HEAD; git log -1 --format="%T%n%B"; '
    'git status --porcelain=v1 --untracked-files=no; '
    'git ls-files --stage; } > .a2a-git; exit $s'
)
NO_FORGE = (
    'mkdir -p .git/a2e-bin && ln -s "$(command -v git)" .git/a2e-bin/git && '
    'git remote add origin https://github.com/o/n.git && PATH="$PWD/.git/a2e-bin" '
)

#: The step alone gets a limit of 1024 bytes on the size of a file it writes.
SIZE_LIMIT = """sh -c 'ulimit -f 2; exec "$@"' sh "$@" """
#: A hook that writes down what a file size limit does to a program Git starts.
SIZE_HOOK = (
    "mkdir -p .git/hooks && printf '%s\\n' '#!/bin/sh' "
    "'ignored=$(sed -n \"s/^SigIgn:[[:space:]]*//p\" /proc/self/status)' "
    "'[ $((0x$ignored & 0x1000000)) -eq 0 ] && echo default > size-signal || echo ignored > size-signal' "
    "> .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit && "
)


def j(obj):
    return json.dumps(obj, indent=2, ensure_ascii=False) + "\n"


def item(repo, **fields):
    out = copy.deepcopy(repo)
    a2a.edit_state(out, lambda value: value["work_items"]["wi"].update(fields))
    return out


def put(repo, path, text, where="unstaged"):
    out = copy.deepcopy(repo)
    a2a.put(out, path, text, where)
    return out


def extra_item(repo, name, **fields):
    out = copy.deepcopy(repo)
    a2a.edit_state(out, lambda value: value["work_items"].update({name: fields}))
    return out


def blob(text):
    raw = text.encode("utf-8")
    return hashlib.sha1(f"blob {len(raw)}\0".encode() + raw).hexdigest()


def read_case(cases, name):
    return json.loads((cases / name / "case.json").read_text())


def config(version="2.2", **extra):
    return j({"schema_version": 1, "default_workflow_version": version,
              "supported_versions": ["1", "2.1", "2.2"], **extra})


def basic(scratch):
    repo = {"commits": [{"id": "base", "message": "base\n",
                        "files": {"README.md": "Base\n", MILESTONE: CHECKLIST}}]}
    with tempfile.TemporaryDirectory(dir=scratch) as name:
        work = Path(name)
        (work / "home").mkdir()
        (work / "cwd").mkdir()
        env = parity.hermetic_env(SimpleNamespace(env={}), work / "home")
        shas = parity.build_repo("a2e-base", parity.parse_repo("a2e-base", repo), work / "cwd", env)
    state = {"schema_version": 1, "active_work_item_id": "wi", "work_items": {"wi": {
        "work_item_id": "wi", "work_item_type": "process", "work_item_kind": "process",
        "phase": PHASE, "governing_workflow_version": "2.2", "feedback_layout": "scoped",
        "base_commit": shas["head"], "implementation_revision": 1, "state_revision": 3,
        "technical_approval": {"status": "CURRENT"},
    }}}
    repo["commits"].append({"id": "state", "message": "record item\n", "files": {
        WSJ: j(state), CONFIG: config(),
    }})
    return repo


def provenance(repo, values, *, branch=None):
    out = copy.deepcopy(repo)
    trailer = "".join(f"Workflow-Functional-Checklist: {value}\n" for value in values)
    commit = {"id": f"evidence-{len(out['commits'])}", "message": f"checklist\n\n{trailer}Workflow-Work-Item: wi\n", "files": {}}
    if branch:
        commit["branch"] = branch
    out["commits"].append(commit)
    return out


def backlog_repo(cases, repo, status="in-progress"):
    path = cases / "bk2-cli-accept-in-progress" / "input/docs/backlog.yaml"
    data = path.read_text().replace("alpha", "wi").replace("in-progress", status)
    return put(put(repo, CONFIG, config(backlog={"file": "docs/backlog.yaml"})),
               "docs/backlog.yaml", data)


def sized_backlog(cases, repo, size):
    """`backlog_repo` whose backlog file has `size` bytes; its page is longer than the file."""
    out = backlog_repo(cases, repo)
    path = "docs/backlog.yaml"
    text = a2a.working(out, path)
    for number in range(2, 7):
        text += f"  - id: item-{number}\n    title: {'b' * 100}\n    order: {number}\n    status: next\n"
    return put(out, path, text.replace("Alpha", "Alpha" + "a" * (size - len(text))))


def forge_repo(cases, name, *, human=None):
    fixture = read_case(cases, "git5g3-sag-" + name)
    repo = fixture["repo"]
    for entry in fixture["kwargs"]["setup"]:
        if "write" in entry:
            a2a.put(repo, entry["write"], entry["text"])
    if human is not None:
        policy = json.loads(a2a.working(repo, POLICY))
        policy["gates"]["acceptance"]["human"] = human
        policy["gates"]["acceptance"]["requires_pr_approved"] = True
        a2a.put(repo, POLICY, j(policy))
    canned = {name: fixture["kwargs"][name] for name in ("run", "resolve")}
    return repo, canned



class Generator:
    def __init__(self, cases):
        self.cases = cases
        self.ids = []

    def case(self, suffix, description, argv, repo, *, hook=False, pre="", forge=None, defect=None):
        cid = "a2e-" + suffix
        command = ["--now", a2a.NOW, *argv]
        prefix = 'export TMPDIR="${PWD%/*}"; ' + (a2a.HOOK if hook else "") + pre
        rust = a2a.RS
        if forge:
            repo, canned = forge
            prefix += ('git remote add origin https://github.com/o/n.git && '
                       f'export PARITY_A2E_FORGE={shlex.quote(j(canned))} && ')
            rust = ["{RUST_TARGET}/workflow-core-a2e-forge"]
        wrap = ["sh", "-c", prefix + EVIDENCE, "sh"]
        out = {
            "id": cid, "kind": "cli", "description": description, "cwd_tree": False,
            "argv": {"python": wrap + a2a.PY + command, "rust": wrap + rust + command},
            "env": {}, "normalize": [], "repo": repo,
        }
        if defect:
            out["defect"] = defect
        path = self.cases / cid
        path.mkdir(exist_ok=True)
        (path / "case.json").write_text(j(out))
        self.ids.append(cid)


def functional(g, repo):
    c = g.case
    evidence = ["functional", "evidence"]
    checklist = ["functional", "checklist-commit"]
    begin = ["functional", "begin-apply"]
    consume = ["functional", "consume"]
    observed = provenance(repo, ["wi/1/" + blob(CHECKLIST)])
    c("evidence-current", "The live checklist equals the first-parent evidence blob", evidence, observed)
    c("evidence-malformed-approval", "A truthy non-object approval fails after evidence matches",
      evidence, item(observed, technical_approval="CURRENT"))
    c("evidence-falsy-approval", "A falsy non-object approval reports a null status",
      evidence, item(observed, technical_approval=""))
    c("evidence-stale-approval", "A STALE technical approval is reported", evidence,
      provenance(item(repo, technical_approval={"status": "STALE"}), ["wi/1/" + blob(CHECKLIST)]))
    c("evidence-missing", "The current round has no checklist evidence", evidence, repo)
    c("evidence-wrong-phase", "Functional review is gated by phase", evidence, item(repo, phase="IMPLEMENTING"))
    c("evidence-mismatch", "The live and recorded blobs differ", evidence, put(observed, MILESTONE, "edited\n"))
    c("evidence-ambiguous", "One trailer is duplicated across different commits", evidence,
      provenance(observed, ["wi/1/" + blob(CHECKLIST)]))
    side = provenance(repo, ["wi/1/" + blob(CHECKLIST)], branch="side")
    side["commits"].append({"id": "merged", "branch": "main", "parents": ["evidence-2"],
                            "message": "merge side\n", "files": {}})
    side["default_branch"] = "main"
    c("evidence-side", "Evidence reachable only through a merge is refused", evidence, side)
    c("checklist-reused", "The current round already has an equal checklist commit", checklist, observed)
    c("checklist-empty", "An unchanged checklist in a new round gets an empty commit", checklist, repo)
    foreign = put(put(repo, MILESTONE, "updated\n"), "README.md", "staged change\n", "staged")
    c("checklist-scoped", "The checklist commit leaves an unrelated index entry staged",
      checklist + ["--attribution", "Co-Authored-By: Reviewer <r@example.invalid>",
                   "--attribution", "Claude-Session: abc"], foreign)
    c("checklist-missing-revision", "The checklist trailer spells a missing revision None",
      checklist, item(repo, implementation_revision=None))
    untracked = copy.deepcopy(repo)
    a2a.add_commit(untracked, MILESTONE, None, "Remove old milestone\n")
    c("checklist-new-file", "A newly written checklist enters the path-limited commit", checklist,
      put(untracked, MILESTONE, CHECKLIST))
    c("checklist-failed-commit", "The hook refuses the path-limited commit", checklist,
      put(repo, MILESTONE, "new\n"), hook=True)
    ready = put(repo, FEEDBACK, FINDINGS)
    c("begin-ready", "The scoped findings can be applied", begin, ready)
    c("begin-missing", "A missing findings file stops before any write", begin, repo)
    c("begin-corrupt-config", "A corrupt configuration refuses before findings", begin,
      put(ready, CONFIG, "{\"schema_version\": 99}\n"))
    c("begin-terminal", "A completed item cannot apply findings", begin, item(ready, phase=DONE))
    c("begin-consumed", "The marker records the exact findings blob", begin,
      put(ready, MARKER, blob(FINDINGS) + "\n"))
    c("begin-different-marker", "A different blob does not consume new findings", begin,
      put(ready, MARKER, "older\n"))
    c("consume-new", "Writes the scoped marker with one trailing newline", consume, ready)
    c("consume-again", "Consuming the same file again leaves the same bytes", consume,
      put(ready, MARKER, blob(FINDINGS) + "\n"))
    flat = put(repo, ".ai-review/feedback/FUNCTIONAL_REVIEW.md", FINDINGS)
    a2a.edit_state(flat, lambda state: state["work_items"]["wi"].pop("feedback_layout"))
    c("consume-flat", "The legacy-flat marker stays in the flat directory", consume, flat)
    c("consume-missing", "A missing findings file is a named refusal", consume, repo)


def remediation(g, repo):
    c = g.case
    stale = ["gate", "mark-stale"]
    c("remediation-preflight", "The configured default admits a new work item", ["remediation", "preflight"], repo)
    retired = put(repo, CONFIG, config("2.1"))
    c("remediation-retired", "A retired default refuses preparation", ["remediation", "preflight"], retired)
    c("child-create", "The child is PLANNING and its parent remains active", CREATE, repo)
    c("child-next", "An existing child advances numbering", CREATE,
      extra_item(repo, "wi-remediation-1", parent_work_item_id="wi", phase=DONE))
    c("child-collision", "An entry with the next id and an unrelated parent refuses", CREATE,
      extra_item(repo, "wi-remediation-1", parent_work_item_id="other"))
    c("child-invalid-kind", "The parent must supply a recognized work item kind", CREATE,
      item(repo, work_item_kind="invalid"))
    c("child-retired", "A retired default refuses publication", CREATE, retired)
    c("child-applied-key", "The child and the parent's applied key publish together",
      CREATE + ["--applied-pr-key", "7:review"], repo)
    c("child-applied-key-atomic", "A malformed applied list leaves no child residue",
      CREATE + ["--applied-pr-key", "7:review"], item(repo, gate_evidence={"pr_keys": {"applied": 3}}))
    c("stale-current", "Commits only the state change, without a trailer", stale, repo)
    c("stale-repeat", "A repeated STALE transition still bumps the revision", stale,
      item(repo, technical_approval={"status": "STALE"}))
    c("stale-no-record", "Missing technical approval refuses", stale, item(repo, technical_approval=None))
    c("stale-scoped", "An unrelated uncommitted item is left in the worktree", stale,
      extra_item(repo, "other", phase="PLANNING"))
    c("stale-dirty-index", "Mark-stale with another path staged", stale,
      put(repo, "README.md", "preserve\n", "staged"))
    c("stale-restore", "Rust restores state and index when the commit fails", stale, repo, hook=True,
      defect="DIV-OQ2-RESTORE-ON-FAILED-COMMIT")


def acceptance(g, cases, repo):
    c = g.case
    terminal = item(repo, phase=DONE)
    child = item(repo, parent_work_item_id="parent")
    planning = item(repo, phase="PLANNING")
    registry = item(repo, registry_path="docs/missing-registry.json")
    c("preflight-ready", "Human acceptance without PR approval policy", PREFLIGHT, repo)
    c("preflight-child", "A remediation child skips backlog preflight", PREFLIGHT,
      backlog_repo(cases, child, "idea"))
    c("preflight-terminal", "Already complete is refused before preflight", PREFLIGHT, terminal)
    c("preflight-wrong-phase", "Preflight reports an unreachable phase", PREFLIGHT, planning)
    c("preflight-registry", "Preflight propagates the registry failure", PREFLIGHT, registry)
    c("preflight-no-confirmation", "Missing confirmation is rejected by the parser", PREFLIGHT[:-2], repo)
    c("preflight-bad-confirmation", "A user literal must name the acceptance stage", PREFLIGHT[:-1] + ["wi"], repo)
    c("preflight-backlog", "The ready envelope includes the declared backlog preflight", PREFLIGHT,
      backlog_repo(cases, repo))
    c("preflight-backlog-refuses", "A backlog item in idea status stops acceptance", PREFLIGHT,
      backlog_repo(cases, repo, "idea"))
    c("complete-ready", "Completion publishes state and clears the active item", COMPLETE, repo)
    c("complete-child", "An explicit remediation child can be completed", COMPLETE, child)
    c("complete-terminal", "Completion refuses a terminal item", COMPLETE, terminal)
    c("complete-wrong-phase", "Completion reruns the phase check under the lock", COMPLETE, planning)
    c("complete-incomplete-child", "An incomplete child blocks parent completion", COMPLETE,
      extra_item(repo, "child", parent_work_item_id="wi", phase="IMPLEMENTING"))
    c("complete-registry", "A broken registry blocks completion", COMPLETE, registry)
    c("complete-bad-confirmation", "Completion independently validates the user literal", COMPLETE[:-1] + ["acceptance"], repo)
    c("complete-substring-confirmation", "The frozen guard accepts substrings", COMPLETE[:-1] + ["wi2 acceptance"], repo)

    for suffix in ("pass", "fail-obligation", "unresolvable", "not-terminal", "other-active"):
        fixture = read_case(cases, "git5g-complete-" + suffix)
        populated = put(fixture["repo"], WSJ, j(fixture["args"][0]))
        c("complete-engine-" + suffix, fixture["description"], COMPLETE, populated)
        if suffix == "not-terminal":
            c("preflight-not-terminal", "Preflight reports the outstanding own checkpoint", PREFLIGHT, populated)

    findings = read_case(cases, "git5g3-agr-dispositions-all-recorded")
    optional = findings["args"][1]["work_items"]["wi"]["optional_findings"]
    finding_repo = item(repo, optional_findings=optional)
    c("preflight-undispositioned", "The preflight requires dispositions before the backlog", PREFLIGHT, finding_repo)
    c("complete-undispositioned", "The completion transaction requires dispositions", COMPLETE, finding_repo)
    c("complete-invalid-dispositions", "An invalid dispositions file refuses completion", COMPLETE,
      put(finding_repo, DISPOSITIONS, '{"schema_version": 0}\n'))

    c("satisfy-implementation", "The override delegates technical approval to A2a",
      ["gate", "satisfy", "--stage", "implementation"],
      read_case(cases, "a2a-gs-satisfied")["repo"])
    c("satisfy-backlog-refuses", "Policy acceptance runs backlog preflight first", SATISFY,
      backlog_repo(cases, repo, "idea"))
    c("satisfy-wrong-phase", "The automatic acceptance transaction checks reachability", SATISFY, planning)
    c("satisfy-terminal", "The automatic acceptance transaction refuses terminal state", SATISFY, terminal)
    c("satisfy-unresolvable", "The automatic acceptance transaction maps a registry failure", SATISFY, registry)
    c("satisfy-no-anchor", "The forge is not queried without an anchor", SATISFY, repo)
    good, good_response = forge_repo(cases, "eg-acc-required-met")
    c("satisfy-automatic", "Automatic acceptance stores the fact and completes the item", SATISFY, good,
      forge=(good, good_response))
    c("satisfy-forge-unavailable", "No forge executable is available", SATISFY, good,
      pre=NO_FORGE + " ")
    red, red_response = forge_repo(cases, "checks-failed-reopens")
    c("satisfy-reopens", "A red check reopens the item within the refusal's transaction", SATISFY, red,
      forge=(red, red_response))
    human, approved = forge_repo(cases, "eg-acc-required-met", human=True)
    c("preflight-pr-approved", "A fresh approved PR fact allows human completion", PREFLIGHT, human,
      forge=(human, approved))
    unapproved = copy.deepcopy(approved)
    unapproved["run"]["stdout"] = approved["run"]["stdout"].replace("APPROVED", "REVIEW_REQUIRED")
    c("preflight-pr-unapproved", "An unapproved PR leaves the newly stored fact", PREFLIGHT, human,
      forge=(human, unapproved))
    c("satisfy-human", "An automatic call under a human gate only stores the fact", SATISFY, human,
      forge=(human, approved))

    c("finish-pending", "Finish commits a previously published completion", FINISH, terminal)
    c("finish-no-pending", "Finish requires an uncommitted completion", FINISH, repo)
    already = copy.deepcopy(repo)
    a2a.add_commit(already, WSJ, a2a.working(terminal, WSJ), "completed\n")
    c("finish-already-committed", "A durable completion cannot be committed twice", FINISH, already)
    cleared = copy.deepcopy(terminal)
    a2a.edit_state(cleared, lambda state: state.update(active_work_item_id=None))
    c("finish-cleared-active", "Commits the pointer cleared by the completion transition", FINISH, cleared)
    c("finish-cleared-active-scoped", "Commits the cleared pointer while excluding another item's state",
      FINISH, extra_item(cleared, "other", phase="PLANNING"))
    conflicting = extra_item(repo, "other", phase="PLANNING")
    conflict = copy.deepcopy(cleared)
    conflict["staged"] = {WSJ: a2a.working(conflicting, WSJ)}
    c("finish-cleared-active-dirty-index", "A conflicting staged state survives the refusal",
      FINISH, conflict)
    c("finish-no-policy-record", "Missing policy satisfaction cannot supply a policy trailer",
      FINISH + ["--policy", "true"], terminal)
    c("finish-backlog-refuses", "A backlog refusal leaves completion available to finish",
      FINISH, backlog_repo(cases, terminal, "idea"))
    detailed = item(finding_repo, phase=DONE)
    detailed = put(detailed, DISPOSITIONS, findings["kwargs"]["setup"][0]["text"])
    detailed = put(put(detailed, MILESTONE, "Accepted.\n"), "docs/copied-plan.md", "Archive copy.\n")
    detailed = extra_item(detailed, "other", phase="PLANNING")
    for suffix, committed in (("nonobject", []), ("null-items", {"work_items": None})):
        malformed = backlog_repo(cases, detailed)
        a2a.add_commit(malformed, WSJ, j(committed), "malformed committed state\n")
        c("finish-head-" + suffix, "Malformed committed state fails before backlog and findings writes",
          FINISH + ["--stage-path", MILESTONE], malformed)
    c("finish-scoped", "Stages findings and named documents with only the target item's state",
      FINISH + ["--stage-path", MILESTONE, "--stage-path", "docs/copied-plan.md",
                "--attribution", "Co-Authored-By: Reviewer <r@example.invalid>"], detailed)
    foreign = copy.deepcopy(detailed)
    a2a.edit_state(foreign, lambda state: state.update(active_work_item_id=None))
    foreign["staged"] = {"README.md": "Unrelated staged edit.\n",
                         "foreign.txt": "Unrelated new file.\n"}
    foreign["unstaged"]["README.md"] = "Unrelated unstaged edit.\n"
    c("finish-foreign-index", "Accept finish with other paths staged",
      FINISH + ["--stage-path", MILESTONE, "--stage-path", "docs/copied-plan.md"], foreign)
    c("finish-backlog", "Declared backlog paths are committed along with completion",
      FINISH + ["--release", "v2.3"], backlog_repo(cases, terminal))
    c("finish-child", "Child completion skips backlog writes", FINISH,
      backlog_repo(cases, item(child, phase=DONE), "idea"))
    c("finish-policy", "Policy completion uses the policy digest trailer", FINISH + ["--policy", "true"],
      item(terminal, acceptance_satisfaction={"policy_digest": "aabbccddeeff1234"}))
    c("finish-hook-failure", "A failed finish commit leaves completion available to finish",
      FINISH, detailed, hook=True)
    failed = ('"$@" >/dev/null 2>&1; [ "$?" = 1 ] && rm .git/hooks/pre-commit && ')
    c("finish-reentry", "Reentry commits the same scoped completion after hook failure",
      FINISH, detailed, hook=True, pre=failed)
    limited = "set -- " + SIZE_LIMIT + "; "
    c("finish-page-over-size-limit", "The page exceeds the file size limit: the backlog file is restored",
      FINISH, sized_backlog(cases, terminal, 1000), pre=limited)
    c("finish-backlog-over-size-limit", "Both the page and the old backlog file exceed the file size limit",
      FINISH, sized_backlog(cases, terminal, 1027), pre=limited)
    c("finish-after-size-limit", "Finish completes without the limit; its hook has the default signal action",
      FINISH, sized_backlog(cases, terminal, 1000),
      pre=SIZE_HOOK + SIZE_LIMIT + '> /dev/null 2>&1; echo "$?" > limited-status; ')
    c("finish-answer-not-written", "The commit stands when the answer cannot be written: exit 120",
      FINISH, terminal, pre="set -- sh -c 'exec \"$@\" > /dev/full 2> /dev/null' sh \"$@\"; ")


def main():
    cases, scratch = map(Path, sys.argv[1:])
    g = Generator(cases)
    repo = basic(scratch)
    for name in ("ok", "stale-approval", "milestone-substring-absent"):
        fixture = read_case(cases, "git5f-promote-" + name)
        legacy = put(fixture["repo"], WSJ, j(fixture["args"][0]))
        # The existing function fixture uses placeholders in argv. Resolve its reviewed commit
        # while composing the state file, using the same fixture metadata as the harness.
        meta = json.loads((cases / f"git5f-promote-{name}" / "expected/meta.json").read_text())
        approval = fixture["args"][0]["work_items"]["wi"]["technical_approval"]
        label = approval["reviewed_content_commit"].removeprefix("{{sha:").removesuffix("}}")
        edit = item(legacy, technical_approval={"reviewed_content_commit": meta["commits"][label]})
        argv = ADOPT if name != "milestone-substring-absent" else ADOPT[:-1] + ["absent-substring"]
        g.case("legacy-" + name, fixture["description"], argv, edit)
    g.case("legacy-skipped", "Non-legacy phase skips promotion", ADOPT, repo)
    functional(g, repo)
    remediation(g, repo)
    acceptance(g, cases, repo)
    (scratch / "cases.txt").write_text("\n".join(sorted(g.ids)) + "\n")


if __name__ == "__main__":
    main()
