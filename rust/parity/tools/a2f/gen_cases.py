#!/usr/bin/env python3
"""Generate A2f step fixtures, deriving pending writes from the frozen side."""

import copy
import importlib.util
import json
import os
from pathlib import Path
import shlex
import shutil
import sys

HERE = Path(__file__).resolve().parent
PARITY = HERE.parent.parent
spec = importlib.util.spec_from_file_location("a2e_cases", HERE.parent / "a2e/gen_cases.py")
a2e = importlib.util.module_from_spec(spec)
spec.loader.exec_module(a2e)
import parity

WSJ = a2e.WSJ
POLICY = a2e.POLICY
RESTORE = "DIV-OQ2-RESTORE-ON-FAILED-COMMIT"
PENDING_LEGACY = "DIV-OQ2-PENDING-LEGACY-RETIREMENT"
PENDING_POLICY = "DIV-OQ2-PENDING-POLICY-ADOPTION"
ATTR = ["--attribution", "Co-Authored-By: Reviewer <reviewer@example.invalid>",
        "--attribution", "Claude-Session: fixture"]
RETIRE = ["legacy", "retire", "--work-item", "wi", "--confirmation", "wi retirement"]
ORIGIN = "git remote add origin https://github.com/o/n.git && "
ARCHIVES = '$HOME/.local/share/workflow-archive/n'
EVIDENCE = a2e.EVIDENCE.replace(
    'sed "s#$PWD#<CWD>#g"',
    'sed -e "s#$PWD#<CWD>#g" -e "s#$HOME#<HOME>#g"'
).replace(' > .a2a-git; exit $s', ' > .a2f-git; '
          f'if test -d "{ARCHIVES}"; then cp -a "{ARCHIVES}" .a2f-archives; fi; exit $s')


def indexed(id, number, size):
    """The command that appends the index line that `archive` writes for `id`."""
    line = json.dumps({"archived_at": "2026-11-01T00:00:00Z", "bytes": size, "files": 1,
                       "pull_request": {"number": number, "url": f"https://github.com/o/n/pull/{number}"},
                       "work_item_id": id}, sort_keys=True)
    return f"printf '%s\\n' '{line}' >> \"{ARCHIVES}/index.jsonl\" && "


def fixture(cases, name):
    return json.loads((cases / name / "case.json").read_text())


def legacy(scratch):
    repo = a2e.basic(scratch)
    repo = a2e.item(repo, phase="LEGACY_READY", governing_workflow_version="1",
                    technical_approval={"status": "CURRENT", "basis": "LEGACY_V1"})
    state = json.loads(a2e.a2a.working(repo, WSJ))
    state["active_work_item_id"] = None
    repo["unstaged"].pop(WSJ)
    repo["commits"][-1]["files"][WSJ] = a2e.j(state)
    return repo


class Generator:
    def __init__(self, cases):
        self.cases = cases
        self.ids = []

    def case(self, suffix, argv, repo, *, forge=None, pre="", defect=None, now=a2e.a2a.NOW):
        cid = "a2f-" + suffix
        command = ["--now", now, *argv]
        prefix = 'export TMPDIR="${PWD%/*}"; ' + pre
        rust = a2e.a2a.RS
        if forge:
            prefix += ORIGIN + f'export PARITY_A2F_FORGE={shlex.quote(a2e.j(forge))} && '
            rust = ["{RUST_TARGET}/workflow-core-a2f-forge"]
        wrap = ["sh", "-c", prefix + EVIDENCE, "sh"]
        out = {"id": cid, "kind": "cli", "description": suffix.replace("-", " "),
               "cwd_tree": True, "argv": {"python": wrap + a2e.a2a.PY + command,
                                            "rust": wrap + rust + command}, "env": {},
               "normalize": [], "repo": repo}
        if defect:
            out["defect"] = defect
        path = self.cases / cid
        path.mkdir(exist_ok=True)
        (path / "case.json").write_text(a2e.j(out))
        self.ids.append(cid)
        return path

    def pending(self, path, repo):
        case = parity.Case(path)
        outcome = parity.run_side(case, "python")
        if outcome["exit_code"] != 1:
            raise RuntimeError(f"{case.id}: pending write was not derived: {outcome['stderr']}")
        return a2e.put(repo, WSJ, outcome["files"][WSJ]["data"].decode())


def pr_cases(g, scratch):
    basic = a2e.basic(scratch)
    begin = ["pr", "begin-review", "--work-item", "wi"]
    g.case("pr-begin-empty", begin, basic)
    g.case("pr-begin-missing-id", begin[:2], basic)
    g.case("pr-begin-unknown", [*begin[:3], "missing"], basic)
    for name in (
        "complete-no-anchor", "complete-stored-merged", "complete-stored-same-key",
        "complete-stored-superseded", "gh-fails", "milestone-complete-changes-requested",
        "phase-illegal", "phase-list", "phase-missing", "retired-legacy-item",
        "stored-already-reopened", "stored-and-trigger-fresh-key-differs",
        "stored-and-trigger-same-key", "stored-reopened", "stored-trigger-query-approved-refreshed",
        "trigger-already-reopened",
    ):
        old = fixture(g.cases, f"git5f-pr-review-{name}")
        repo = old["repo"]
        canned = {key: old["kwargs"][key] for key in ("run", "resolve")}
        for entry in old["kwargs"].get("setup", []):
            if "write" in entry:
                a2e.a2a.put(repo, entry["write"], entry["text"])
            elif entry.get("git", [])[:3] != ["remote", "add", "origin"]:
                raise RuntimeError(entry)
        g.case(f"pr-begin-{name}", begin, repo, forge=canned)
        if name == "milestone-complete-changes-requested":
            plan = "docs/reopened-plan.md"
            open_plan = a2e.put(a2e.item(repo, plan_path=plan), plan, "# Plan\n", "untracked")
            g.case("pr-begin-complete-reopened", begin, open_plan, forge=canned)
            blocked = a2e.extra_item(open_plan, "child", parent_work_item_id="wi",
                                     phase="IMPLEMENTING")
            g.case("pr-begin-incomplete-child", begin, blocked, forge=canned)
        if name == "stored-and-trigger-same-key":
            failed = {**canned, "run": {**canned["run"], "fails": "fixture: forge unavailable"}}
            g.case("pr-begin-forge-unavailable", begin, repo, forge=failed)
            for cls, code in (("ForgeProvenanceRequiredError", "provenance-required"),
                              ("ForgeDigestMismatchError", "digest-mismatch"),
                              ("ForgeRepositoryMismatchError", "repository-mismatch"),
                              ("ForgeUnparseableError", "unparseable"),
                              ("ForgeError", "generic")):
                broken = {**canned, "run": {**canned["run"], "fails": f"fixture: {code}",
                                            "fails_class": cls}}
                g.case(f"pr-begin-forge-{code}", begin, repo, forge=broken)
    mark = ["pr", "mark-applied", "--work-item", "wi", "--key", "changes_requested:fixture"]
    g.case("pr-mark-applied", mark, basic)
    g.case("pr-mark-unknown-item", [*mark[:3], "missing", *mark[4:]], basic)
    g.case("pr-mark-missing-key", mark[:4], basic)
    already = a2e.item(basic, gate_evidence={"pr": None, "pr_keys": {
        "applied": [mark[-1]], "reopened_for": [mark[-1]],
    }})
    g.case("pr-mark-already", mark, already)
    g.case("pr-mark-malformed-evidence", mark, a2e.item(basic, gate_evidence=[]))


def policy_cases(g):
    old = fixture(g.cases, "git5g2-adopt-ok-no-state")
    repo = old["repo"]
    adopt = ["policy", "adopt", "--confirmation", old["args"][1]]
    preview = ["policy", "preview"]
    g.case("policy-preview-committed", preview, repo)
    for name in ("file-absent", "file-invalid", "file-uncommitted", "index-dirty",
                 "index-state-staged-ok", "ok-adopted", "ok-adoption-merge", "ok-no-state-key-order",
                 "confirmation-upper", "confirmation-wrong"):
        source = fixture(g.cases, f"git5g2-adopt-{name}")
        command = [*adopt[:3], source["args"][1]]
        options = {"pre": ""}
        for write in source["kwargs"].get("setup", []):
            if "write" in write:
                a2e.a2a.put(source["repo"], write["write"], write["text"])
            elif "git" in write:
                options["pre"] += shlex.join(["git", *write["git"]]) + " && "
            else:
                raise RuntimeError(write)
        g.case(f"policy-adopt-{name}", command, source["repo"], **options)
        if name.startswith("file-") or name in ("ok-adopted", "ok-adoption-merge"):
            g.case(f"policy-preview-{name}", preview, source["repo"], **options)
    malformed = copy.deepcopy(repo)
    malformed["commits"][-1]["files"][WSJ] = "{"
    malformed = a2e.put(malformed, WSJ, a2e.a2a.working(repo, WSJ))
    g.case("policy-adopt-malformed-head", adopt, malformed)
    g.case("policy-adopt-attribution", [*adopt, *ATTR], repo)
    path = g.case("policy-adopt-hook-refusal", adopt, repo, pre=a2e.a2a.HOOK, defect=RESTORE)
    pending = g.pending(path, repo)
    g.case("policy-adopt-pending", adopt, pending, defect=PENDING_POLICY)
    adoption = "gate_policy_adoption"

    def edit_adoption(repo, floor_at=None, **fields):
        state = json.loads(a2e.a2a.working(repo, WSJ))
        state[adoption].update(fields)
        if floor_at:
            state["gate_policy_floor"]["recorded_at"] = floor_at
        return a2e.put(repo, WSJ, a2e.j(state))

    # The stored clock differs from --now: recovery has to rebuild with the stored one.
    old_clock = "2026-12-11T00:00:00Z"
    g.case("policy-adopt-pending-stored-clock", adopt,
           edit_adoption(pending, floor_at=old_clock, adopted_at=old_clock), defect=PENDING_POLICY)
    # Only the adoption record carries the old clock; the floor does not match the rebuild.
    g.case("policy-adopt-pending-other-clock", adopt, edit_adoption(pending, adopted_at=old_clock))
    # Pre-filter passes (same digest and confirmation) but the rebuild differs.
    g.case("policy-adopt-pending-other-lowered", adopt,
           edit_adoption(pending, lowered=["fixture.other"]))
    g.case("policy-adopt-pending-staged", adopt,
           a2e.put(repo, WSJ, a2e.a2a.working(pending, WSJ), "staged"), defect=PENDING_POLICY)
    chained = fixture(g.cases, "git5g2-adopt-ok-adopted")["repo"]
    chain_case = g.case("policy-adopt-chain-derive", adopt, chained, pre=a2e.a2a.HOOK)
    chain_pending = g.pending(chain_case, chained)
    shutil.rmtree(chain_case)
    g.ids.remove("a2f-policy-adopt-chain-derive")
    g.case("policy-adopt-pending-chain", adopt, chain_pending, defect=PENDING_POLICY)
    scoped = a2e.put(repo, WSJ, a2e.j({"work_items": {"foreign": {"phase": "IMPLEMENTING"}}}))
    g.case("policy-adopt-post-commit-refusal", adopt, scoped)
    committed = fixture(g.cases, "git5g2-adopt-ok-adopted")["repo"]
    scoped = a2e.extra_item(committed, "foreign", phase="IMPLEMENTING")
    g.case("policy-adopt-scoped", adopt, scoped)


def legacy_cases(g, scratch):
    repo = legacy(scratch)
    malformed = copy.deepcopy(repo)
    malformed["commits"][-1]["files"][WSJ] = "{"
    malformed = a2e.put(malformed, WSJ, a2e.a2a.working(repo, WSJ))
    g.case("legacy-malformed-head", RETIRE, malformed, defect=RESTORE)
    g.case("legacy-retire", RETIRE, repo)
    g.case("legacy-attribution", [*RETIRE[:-1], "\twi\n retirement ", *ATTR], repo)
    g.case("legacy-guard", [*RETIRE[:-1], "wi-2 retirement"], repo)
    g.case("legacy-missing-id", ["legacy", "retire", "--confirmation", "wi retirement"], repo)
    g.case("legacy-wrong-phase", RETIRE, a2e.item(repo, phase="IMPLEMENTING"))
    g.case("legacy-active", RETIRE, a2e.put(repo, WSJ, a2e.j({
        **json.loads(a2e.a2a.working(repo, WSJ)), "active_work_item_id": "wi",
    })))
    child = {"parent_work_item_id": "wi", "phase": "IMPLEMENTING"}
    g.case("legacy-unfinished-child", RETIRE, a2e.extra_item(repo, "child", **child))
    g.case("legacy-scoped", RETIRE, a2e.extra_item(repo, "foreign", phase="IMPLEMENTING"))
    g.case("legacy-post-commit-refusal", RETIRE, a2e.put(repo, "extra", "staged\n", "staged"))
    path = g.case("legacy-hook-refusal", RETIRE, repo, pre=a2e.a2a.HOOK, defect=RESTORE)
    pending = g.pending(path, repo)
    g.case("legacy-pending", RETIRE, pending, defect=PENDING_LEGACY)
    g.case("legacy-pending-staged", RETIRE,
           a2e.put(repo, WSJ, a2e.a2a.working(pending, WSJ), "staged"), defect=PENDING_LEGACY)
    g.case("legacy-pending-other-change", RETIRE, a2e.item(pending, description="foreign edit"))
    # The field filter passes but the rebuild from HEAD does not reproduce the working state.
    g.case("legacy-pending-other-revision", RETIRE, a2e.item(pending, state_revision=5))
    g.case("legacy-pending-other-checkpoint", RETIRE,
           a2e.item(pending, current_checkpoint_id="cp1"))
    # The stored clock differs from --now: recovery has to rebuild with the stored one.
    g.case("legacy-pending-stored-clock", RETIRE,
           a2e.item(pending, last_transition="2026-12-11T00:00:00Z"), defect=PENDING_LEGACY)


def retention_cases(g, scratch):
    repo = a2e.basic(scratch)
    finished = a2e.item(repo, phase="MILESTONE_COMPLETE", reviewed_implementation_head=
                        json.loads(a2e.a2a.working(repo, WSJ))["work_items"]["wi"]["base_commit"])
    finished = a2e.put(finished, ".ai-review/wi/feedback/feedback.md", "retention fixture\n", "untracked")
    anchor = json.loads(a2e.a2a.working(finished, WSJ))["work_items"]["wi"]["reviewed_implementation_head"]
    recent = {"phase": "MILESTONE_COMPLETE", "last_transition": a2e.a2a.NOW,
              "reviewed_implementation_head": anchor}
    for id in ("newer-1", "newer-2", "newer-3"):
        finished = a2e.extra_item(finished, id, **recent)
    old = fixture(g.cases, "git5f-pr-review-complete-stored-merged")
    canned = {key: old["kwargs"][key] for key in ("run", "resolve")}
    pulls = json.loads(canned["run"]["stdout"])
    for pull in pulls:
        pull["headRefOid"] = "{{sha:base}}"
    canned["run"]["stdout"] = json.dumps(pulls)
    preview = ["archive", "preview", "--work-item", "wi"]
    apply = ["archive", "apply", "--work-item", "wi", "--mode", "archive_then_remove",
             "--confirmation", "Archive and remove the review folder of WI."]
    remove = [*apply[:5], "remove_only", *apply[6:]]
    prune = ["archive", "prune", "--work-item", "old"]
    pin_zstd = ('mkdir -p $HOME/parity-bin && '
                'ln -sf "$(command -v zstd)" $HOME/parity-bin/zstd && '
                'export PATH="$HOME/parity-bin:$PATH" && ')
    pack = (f'mkdir -p "{ARCHIVES}" && '
            'tar --format=ustar --sort=name --mtime=@0 --owner=0 --group=0 -cf .git/a2f.tar '
            '-C .ai-review wi && '
            f'zstd -q -c .git/a2f.tar > "{ARCHIVES}/wi.tar.zst" && '
            + indexed("wi", 7, 200))
    aged = (f'mkdir -p "{ARCHIVES}" && printf "archive" > "{ARCHIVES}/old.tar.zst" && '
            f'touch -t 200001010000 "{ARCHIVES}/old.tar.zst" && ' + indexed("old", 5, 7))
    g.case("archive-preview-ready", preview, finished, forge=canned, pre=pin_zstd)
    g.case("archive-preview-open", preview, repo, pre=ORIGIN)
    g.case("archive-preview-unknown", [*preview[:3], "unknown"], repo, pre=ORIGIN)
    g.case("archive-preview-origin-missing", preview, repo)
    g.case("archive-preview-invalid-id", [*preview[:3], "../wi"], repo)
    g.case("archive-preview-missing-id", preview[:2], repo)
    g.case("archive-preview-invalid-clock", preview, repo, now="yesterday")
    g.case("archive-preview-remove-only", preview, finished, forge=canned, pre=pin_zstd + pack)
    fixed_times = "find .ai-review/wi -exec touch -t 200001010000 {} + && "
    g.case("archive-apply-ready", apply, finished, forge=canned, pre=pin_zstd + fixed_times)
    g.case("archive-apply-remove-only", remove, finished, forge=canned, pre=pin_zstd + pack)
    leftover = (pack + f'mkdir "{ARCHIVES}/.removing" && '
                f'mv .ai-review/wi "{ARCHIVES}/.removing/wi" && '
                f'rm "{ARCHIVES}/.removing/wi/feedback/feedback.md" && ')
    g.case("archive-preview-leftover", preview, finished, forge=canned, pre=pin_zstd + leftover)
    g.case("archive-apply-leftover", remove, finished, forge=canned, pre=pin_zstd + leftover)
    g.case("archive-apply-missing-archive", remove, finished, forge=canned)
    g.case("archive-apply-guard", [*apply[:-1], apply[-1][:-1] + "-2."], finished, forge=canned)
    g.case("archive-apply-bad-mode", [*apply[:5], "invalid", *apply[6:]], repo)
    g.case("archive-apply-open", apply, repo, pre=ORIGIN)
    g.case("archive-apply-already-archived", apply, finished, forge=canned, pre=pack)
    g.case("archive-apply-remove-mismatch", remove, finished, forge=canned,
           pre=pack + 'printf "different" > .ai-review/wi/feedback/feedback.md && ')
    g.case("archive-prune-preview", prune, repo, pre=ORIGIN + aged)
    g.case("archive-prune-apply", [*prune, "--confirmation", "Prune the archives OLD."],
           repo, pre=ORIGIN + aged)
    g.case("archive-prune-lock-held", [*prune, "--confirmation", "Prune the archives old."],
           repo, pre=ORIGIN + aged + f'exec 9<"{ARCHIVES}" && flock -n 9 && ')
    g.case("archive-prune-absent", prune, repo, pre=ORIGIN + f'mkdir -p "{ARCHIVES}" && ')
    g.case("archive-prune-recent", prune, repo,
           pre=ORIGIN + aged + f'touch -t 202612110000 "{ARCHIVES}/old.tar.zst" && ')
    g.case("archive-prune-duplicate-then-invalid", [*prune, "--work-item", "old",
           "--work-item", "BAD"], repo)
    g.case("archive-prune-duplicate", [*prune, "--work-item", "old"], repo)
    g.case("archive-prune-missing", prune[:2], repo)
    g.case("archive-prune-prefix-refused", [*prune, "--confirmation", "Prune the archives older."], repo)
    g.case("archive-prune-period-required", [*prune, "--confirmation", "Prune the archives old"], repo)
    g.case("archive-prune-multiple-sentences", [*prune, "--confirmation",
           "Prune the archives old. Prune the archives later."], repo)
    two = aged + f'printf "archive" > "{ARCHIVES}/later.tar.zst" && touch -t 200001010000 "{ARCHIVES}/later.tar.zst" && ' + indexed("later", 6, 7)
    g.case("archive-prune-order-independent", [*prune, "--work-item", "later", "--confirmation",
           "Prune the archives later, old."], repo, pre=ORIGIN + two)


def main():
    scratch = Path(sys.argv[1]).resolve()
    os.environ["TMPDIR"] = str(scratch)
    cases = PARITY / "cases"
    g = Generator(cases)
    pr_cases(g, scratch)
    policy_cases(g)
    legacy_cases(g, scratch)
    retention_cases(g, scratch)
    (scratch / "cases.txt").write_text("\n".join(sorted(g.ids)) + "\n")


if __name__ == "__main__":
    main()
