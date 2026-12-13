#!/usr/bin/env python3
"""Generate slice A2a's step cases (`a2a-*`): command-line cases that run the Python reference
step (`tools/steps/step.py`) on the Python side and `{RUST_TARGET}/workflow` on the Rust side,
on the same repository fixture.

The fixtures are the lifecycle states slices P9c and P9d recorded (their `repo` objects, read
from the committed cases named in `BASES`), edited per case: a feedback status, a working-state
field, a removed bundle file, an extra commit. Two fixtures are the state a step itself leaves
(a technical approval or a floor published by a run whose commit a hook refused): they are
derived by running the Python reference step once with that hook, in SCRATCH, and taking the
state file and index it left (`derive`).

Every repository case runs inside `WRAP`: it optionally installs a refusing `pre-commit` hook,
runs the step, then writes the new HEAD, its message and the porcelain status of tracked paths to
`.a2a-git`, which the files snapshot compares (the commit's tree, subject and trailer paragraph,
and what a failed commit left in the index).

Usage: gen_cases.py CASES_DIR SCRATCH        (writes CASES_DIR/a2a-*/case.json)
"""
import base64
import copy
import json
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
PARITY = HERE.parent.parent
sys.path.insert(0, str(PARITY))

import parity  # noqa: E402

NOW = "2026-12-12T00:00:00Z"
WSJ = "docs/ai-workflow/WORKFLOW_STATE.json"
PY = ["{PYTHON}", "{PARITY}/tools/steps/step.py"]
RS = ["{RUST_TARGET}/workflow"]
HOOK = ('mkdir -p .git/hooks && printf \'#!/bin/sh\\necho "pre-commit: refused" >&2\\nexit 1\\n\' '
        '> .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit && ')
EVIDENCE = ('"$@"; s=$?; { git rev-parse HEAD; git log -1 --format="%T%n%B"; '
            'git status --porcelain=v1 --untracked-files=no; } > .a2a-git 2>&1; exit $s')
#: The evidence of a case that also lists the lock files the step left beside the state file.
EVIDENCE_LOCKS = EVIDENCE.replace(
    "git status --porcelain=v1 --untracked-files=no; }",
    "git status --porcelain=v1 --untracked-files=no; ls .ai-review/runtime 2>&1; }")
#: The evidence of `bundle generate`'s success: the bundle files it wrote, with their sizes.
#: A Python projection of `bundle generate`'s success envelope that drops what holds the work tree's
#: absolute path (the generator's `wrote:` line and the bundle id its manifest hashes with it).
PROJECT_BUNDLE = ('import json,sys\n'
                  'd=json.load(open(sys.argv[1]))\n'
                  'g=d["evidence"]["generator"] if "evidence" in d else d["generator"]\n'
                  'g["stdout"]="".join(l for l in g["stdout"].splitlines(True) '
                  'if "wrote:" not in l and "bundle_id" not in l)\n'
                  'print(json.dumps(d,indent=1,sort_keys=True))')
EVIDENCE_BUNDLE = ('"$@" > .git/a2a-out; s=$?; {PYTHON} -c \'' + PROJECT_BUNDLE + '\' .git/a2a-out; rm -f .git/a2a-out; '
                   '{ git rev-parse HEAD; git status --porcelain=v1 --untracked-files=no; '
                   'find .ai-review -type f | LC_ALL=C sort; '
                   'tar -tzf .ai-review/wi/review-bundle.tar.gz | LC_ALL=C sort; } > .a2a-git 2>&1; '
                   'rm -rf .ai-review; rm -f scripts; exit $s')
#: A pre-commit hook that probes the state lock (`flock -n` fails when the lock is held).
HOOK_PROBE = ('mkdir -p .git/hooks && printf \'#!/bin/sh\\nflock -n .ai-review/runtime/WORKFLOW_STATE.lock true '
              '|| { echo "pre-commit: the state lock is held" >&2; exit 1; }\\n\' > .git/hooks/pre-commit '
              '&& chmod +x .git/hooks/pre-commit && ')
#: A `git` wrapper first on the PATH: it runs the real git and then exits 128 for `commit`, so the
#: commit has landed when git reports its failure.
GIT_LANDS_THEN_FAILS = (
    'mkdir -p .git/wbin && REAL=$(command -v git) && printf \'#!/bin/sh\\n%s "$@"; s=$?; '
    '[ "$1" = commit ] && exit 128; exit $s\\n\' "$REAL" > .git/wbin/git && chmod +x .git/wbin/git '
    '&& PATH="$PWD/.git/wbin:$PATH" && ')
TMP = [{"name": "tmp-paths", "where": "stdout:re:.*"}, {"name": "tmp-paths", "where": "stderr:re:.*"}]

#: The lifecycle states the cases start from: name -> the committed case whose `repo` it is.
BASES = {
    "impl": "protocol-p9d-auto-s25-r28-next",            # 2.2, technical gate automatic, due
    "impl2": "protocol-p9d-autoreopen-s59-r28-next",     # the same after a reopen, second round
    "impl-mixtech": "protocol-p9d-mixtech-s24-r28-next",  # technical gate human by policy
    "impl-h22": "protocol-p9c-h22-s50-r28-next",          # 2.2, no gate policy: human
    "impl-v1": "protocol-p9c-v1impl-s07-r35-next",        # "1": always human
    "impl-done": "protocol-p9d-auto-s29-r28a-next",       # technical approval committed
    "plan": "protocol-p9d-auto-s07-r14-next",             # 2.2, plan gate automatic, due
    "plan-21": "protocol-p9d-routeplan-s05-r14-next",     # 2.1 at AWAITING_PLAN_APPROVAL
    "plan-v1": "protocol-p9c-v1plan-s05-r18-next",        # "1" at AWAITING_EXTERNAL_PLAN_REVIEW
    "plan-other": "protocol-p9d-autoadd-s08-r14a-next-feedback-other-bundle",
    "floor": "protocol-p9d-trfloor-s00-rnone-next",       # a stricter setting observed, no floor
    "floor-done": "protocol-p9d-trfloor-s01-r14a-next-w-commit-gate-policy-floor",
    "complete": "protocol-p9c-h22-s55-r39-next",          # MILESTONE_COMPLETE, committed
}


def frozen_gate_policy():
    sys.path.append(str(PARITY))
    from oracle import frozen_scripts  # the frozen Python, never the installed scripts/
    sys.path.insert(0, str(frozen_scripts()))
    import workflow_gate_policy
    return workflow_gate_policy


def base(name, cases):
    spec = json.loads((cases / BASES[name] / "case.json").read_text("utf-8"))
    return copy.deepcopy(spec["repo"])


def text_of(content):
    if isinstance(content, dict):
        return base64.b64decode(content["base64"]).decode("utf-8")
    return content


def working(repo, path):
    """The working-tree text of `path` the fixture builds (None when absent)."""
    if path in repo.get("deleted", []):
        return None
    for key in ("untracked", "unstaged", "staged"):
        if path in repo.get(key, {}):
            return text_of(repo[key][path])
    for commit in reversed(repo["commits"]):
        if path in commit["files"]:
            return text_of(commit["files"][path])
    return None


def put(repo, path, text, where="unstaged"):
    for key in ("untracked", "unstaged", "staged"):
        if key != where:
            repo.get(key, {}).pop(path, None)
    tracked = any(path in c["files"] for c in repo["commits"])
    if where == "unstaged" and not tracked:
        where = "untracked"
    repo.setdefault(where, {})[path] = text


def remove(repo, path):
    for key in ("untracked", "unstaged", "staged"):
        repo.get(key, {}).pop(path, None)
    if any(path in c["files"] for c in repo["commits"]):
        repo.setdefault("deleted", []).append(path)


def state(repo):
    return json.loads(working(repo, WSJ))


def put_state(repo, obj, where="unstaged"):
    put(repo, WSJ, json.dumps(obj, indent=2, ensure_ascii=False) + "\n", where)


def edit_state(repo, fn, where="unstaged"):
    s = state(repo)
    fn(s)
    put_state(repo, s, where)
    return repo


def feedback_path(repo):
    paths = [p for p in repo.get("untracked", {}) if p.endswith("feedback/REVIEW_FEEDBACK.md")]
    assert len(paths) == 1, paths
    return paths[0]


def set_status(repo, status):
    path = feedback_path(repo)
    text = working(repo, path)
    lines = [f"Status: {status}" if line.startswith("Status:") else line for line in text.split("\n")]
    assert lines != text.split("\n")
    put(repo, path, "\n".join(lines), "untracked")
    return repo


def add_commit(repo, path, text, message):
    repo["commits"].append({"files": {path: text}, "message": message})
    return repo


def derive(repo, argv, scratch, hook=True):
    """Run the Python reference step once on `repo` (with the refusing hook) in SCRATCH and
    return the repo with the state file and index it left (staged when it staged it)."""
    work = scratch / "derive"
    if work.exists():
        shutil.rmtree(work)
    home, cwd = work / "home", work / "cwd"
    home.mkdir(parents=True)
    cwd.mkdir()
    (home / "empty-gitconfig").write_bytes(b"")

    class C:
        env = {}
    env = parity.hermetic_env(C, home, {"GIT_CEILING_DIRECTORIES": str(work)})
    parity.build_repo("derive", parity.parse_repo("derive", repo), cwd, env)
    script = (HOOK if hook else "") + '"$@"'
    cmd = ["sh", "-c", script, "sh"] + [parity.expand(a) for a in PY] + argv
    subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, check=False)
    text = (cwd / WSJ).read_text("utf-8")
    staged = subprocess.run(["git", "diff", "--cached", "--name-only"], cwd=cwd, env=env,
                            capture_output=True, text=True, check=True).stdout.split()
    out = copy.deepcopy(repo)
    put(out, WSJ, text, "staged" if WSJ in staged else "unstaged")
    shutil.rmtree(work)
    return out


class Gen:
    def __init__(self, cases, scratch):
        self.cases, self.scratch = cases, scratch
        self.made = []

    def base(self, name):
        return base(name, self.cases)

    def case(self, cid, description, argv, repo=None, hook=False, now=True, defect=None, normalize=(),
             pre="", evidence=None):
        cid = "a2a-" + cid
        full = (["--now", NOW] if now else []) + argv
        if repo is not None:
            script = (HOOK if hook else "") + pre + (evidence or EVIDENCE)
            wrap = ["sh", "-c", script, "sh"]
        elif pre:
            wrap = ["sh", "-c", pre + '"$@"', "sh"]
        else:
            wrap = []
        spec = {
            "id": cid, "kind": "cli", "description": description,
            "argv": {"python": wrap + PY + full, "rust": wrap + RS + full},
            "cwd_tree": False, "env": {}, "normalize": list(normalize),
        }
        if defect is not None:
            spec["defect"] = defect
        if repo is not None:
            spec["repo"] = repo
        d = self.cases / cid
        d.mkdir(parents=True, exist_ok=True)
        (d / "case.json").write_text(json.dumps(spec, indent=2, ensure_ascii=True) + "\n", "utf-8")
        self.made.append(cid)


GC_I = ["gate", "check", "--stage", "implementation"]
GS_I = ["gate", "satisfy", "--stage", "implementation"]
PF = ["policy", "floor-commit", "--stage"]
RESTORE = "DIV-OQ2-RESTORE-ON-FAILED-COMMIT"
PENDING = "DIV-OQ2-PENDING-TECHNICAL-APPROVAL"


def argv_cases(g):
    c = g.case
    c("argv-unknown-verb", "an unknown verb after a step noun: invalid_request, step null", ["bundle", "bogus"])
    c("argv-missing-verb", "a step noun alone: invalid_request", ["gate"])
    c("argv-noun-without-the-verb", "a noun of the grammar with a verb no slice defines", ["amendment", "zz-none"])
    c("argv-unknown-option", "an option the step does not take", GC_I + ["--bogus", "x"])
    c("argv-confirmation-refused", "gate satisfy takes no --confirmation: the policy record carries none",
      GS_I + ["--confirmation", "approve wi implementation"])
    c("argv-missing-stage", "--stage is required", ["gate", "check"])
    c("argv-stage-not-admitted", "a stage the step does not admit", ["gate", "check", "--stage", "acceptance"])
    c("argv-stage-unknown-word", "a stage word outside the grammar", ["bundle", "inputs-context", "--stage", "Plan"])
    c("argv-option-twice", "an option given twice", GC_I + ["--stage", "plan"])
    c("argv-option-needs-value", "an option with no value", ["gate", "check", "--stage"])
    c("argv-positional", "no positional arguments", ["gate", "check", "implementation"])
    c("argv-equals-form", "--option=value is not the grammar's form", ["gate", "check", "--stage=implementation"])
    c("argv-global-after-verb", "a global option after the verb", GC_I + ["--repo-root", "."])
    c("argv-global-twice", "a global option given twice", ["--now", NOW] + GC_I, now=True)
    c("argv-nonutf8-value", "an argument that is not UTF-8 (byte 0xff): refused before the parse",
      GC_I + ["--work-item", "w\udcff"])
    c("argv-nonutf8-global", "a --repo-root that is not UTF-8: refused before the parse",
      ["--repo-root", "r\udcff"] + GC_I, now=False)
    c("argv-attribution-no-colon", "an --attribution line with no 'Key: value' shape",
      GS_I + ["--attribution", "Co-Authored-By X"])
    c("argv-attribution-newline", "an --attribution value holding a newline",
      GS_I + ["--attribution", "Co-Authored-By: A <a@x>\nWorkflow-Work-Item: wi"])
    c("argv-attribution-empty-value", "an --attribution line with an empty value",
      GS_I + ["--attribution", "Claude-Session: "])
    c("argv-attribution-key-space", "an --attribution key holding a space",
      GS_I + ["--attribution", "Co Authored: x"])
    c("argv-repo-root-missing", "a --repo-root that is not a directory",
      ["--repo-root", "no-such-dir"] + GC_I, normalize=TMP)


def item_cases(g):
    c, b = g.case, g.base
    c("item-not-a-repository", "no --repo-root outside any repository: git's own failure, exit 1",
      ["bundle", "assert-not-rejected"])
    c("item-repo-root-dot", "--repo-root . names the repository", ["--repo-root", "."] +
      ["bundle", "assert-not-rejected"], repo=b("impl"))
    c("item-repo-root-from-subdirectory", "no --repo-root, run from a subdirectory: git's top level",
      ["bundle", "assert-not-rejected"], repo=b("impl"), pre="cd docs && ")
    c("item-explicit-work-item", "--work-item names the item (work_item_source argument)",
      ["bundle", "assert-not-rejected", "--work-item", "wi"], repo=b("impl"))
    c("item-work-item-required", "no --work-item and no active work item",
      ["bundle", "assert-not-rejected"], repo=b("complete"))
    c("item-unknown-work-item", "--work-item names no work item",
      ["bundle", "assert-not-rejected", "--work-item", "nope"], repo=b("impl"))
    c("item-unknown-active", "the active work item id names no work item",
      ["bundle", "assert-not-rejected"], repo=edit_state(b("impl"), lambda s: s.update(active_work_item_id="ghost")))
    c("item-active-not-string", "an active_work_item_id that is not a string",
      ["bundle", "assert-not-rejected"], repo=edit_state(b("impl"), lambda s: s.update(active_work_item_id=5)))
    r = b("impl")
    remove(r, WSJ)
    c("item-state-missing", "no state file", ["bundle", "assert-not-rejected"], repo=r)
    r = b("impl")
    put(r, WSJ, "null\n")
    c("item-state-null", "a state file holding JSON null", ["bundle", "assert-not-rejected"], repo=r)
    r = b("impl")
    put(r, WSJ, "[]\n")
    c("item-state-not-object", "a state file holding a list", ["bundle", "assert-not-rejected"], repo=r)
    r = b("impl")
    put(r, WSJ, "{\n")
    c("item-state-corrupt", "a state file that is not JSON: CorruptJsonError",
      ["bundle", "assert-not-rejected"], repo=r, normalize=TMP)
    c("item-work-item-not-object", "a work_items entry that is not an object",
      ["bundle", "assert-not-rejected", "--work-item", "x"],
      repo=edit_state(b("impl"), lambda s: s["work_items"].update(x=3)))


def bundle_cases(g):
    c, b = g.case, g.base
    c("bundle-anr-pass", "no REJECTED marker", ["bundle", "assert-not-rejected"], repo=b("impl"))
    r = b("impl")
    put(r, ".ai-review/wi/REJECTED", "rejected by the reviewer\n", "untracked")
    c("bundle-anr-rejected", "a REJECTED marker refuses", ["bundle", "assert-not-rejected"], repo=r)
    c("bundle-anr-plan-item", "an item at the plan stage", ["bundle", "assert-not-rejected"], repo=b("plan"))
    c("bundle-ic-plan", "the plan stage's inputs", ["bundle", "inputs-context", "--stage", "plan"], repo=b("plan"))
    c("bundle-ic-implementation", "the implementation stage's inputs",
      ["bundle", "inputs-context", "--stage", "implementation"], repo=b("impl"))
    c("bundle-ic-post-fix", "the post-fix stage reads the implementation stage's values",
      ["bundle", "inputs-context", "--stage", "post-fix", "--work-item", "wi"], repo=b("impl2"))
    c("bundle-ic-human-gate", "a human technical gate asks for no reviewer model",
      ["bundle", "inputs-context", "--stage", "implementation"], repo=b("impl-h22"))
    c("bundle-ic-plan-v1", "a \"1\" item's plan inputs", ["bundle", "inputs-context", "--stage", "plan"],
      repo=b("plan-v1"))
    r = b("plan")
    plan_path = state(r)["work_items"]["wi"]["plan_path"]
    remove(r, plan_path)
    c("bundle-ic-plan-absent", "the plan document is absent: the entry point's refusal",
      ["bundle", "inputs-context", "--stage", "plan"], repo=r)
    c("bundle-gen-unknown-work-item", "bundle generate for no work item",
      ["bundle", "generate", "--stage", "implementation", "--work-item", "nope"], repo=b("impl"))
    c("bundle-gen-no-script", "no scripts/prepare-ai-review.sh in the repository: the spawn fails (exit 1)",
      ["bundle", "generate", "--stage", "implementation"], repo=b("impl"))
    c("bundle-gen-script-refuses", "the generator refuses a base that resolves to no commit",
      ["bundle", "generate", "--stage", "implementation", "--base", "0000000"], repo=b("impl"),
      pre="mkdir -p scripts && cp {WF}/scripts/prepare-ai-review.sh scripts/ && ")


def bundle_generate_success(g):
    c, b = g.case, g.base
    # the generator runs for real: the wrapper sorts what it wrote, so a file's order never matters
    c("bundle-gen-success", "the generator succeeds: the envelope's base default, bundle_dir and the generator's "
      "own output, and the files it wrote",
      ["bundle", "generate", "--stage", "implementation"], repo=b("impl"),
      pre="ln -s {WF}/scripts scripts && echo /scripts >> .git/info/exclude && ",
      evidence=EVIDENCE_BUNDLE)


def gate_check_cases(g):
    c, b = g.case, g.base
    c("gc-impl-reachable", "the technical gate is reachable", GC_I, repo=b("impl"))
    c("gc-impl-reachable-clock", "the same, without --now (nothing here reads the clock)", GC_I, repo=b("impl"),
      now=False)
    c("gc-impl-second-round", "reachable after a reopen", GC_I + ["--work-item", "wi"], repo=b("impl2"))
    c("gc-impl-human-policy", "reachable; the gate's mode is not this step's", GC_I, repo=b("impl-mixtech"))
    c("gc-impl-v1", "a \"1\" item", GC_I, repo=b("impl-v1"))
    r = b("impl")
    remove(r, feedback_path(r))
    c("gc-impl-no-review-round", "no REVIEW_FEEDBACK.md", GC_I, repo=r)
    c("gc-impl-review-blocked", "a feedback status other than APPROVE or REVISE", GC_I,
      repo=set_status(b("impl"), "PENDING"))
    c("gc-impl-block-unpinned", "a BLOCK feedback: gate check writes no pin", GC_I, repo=set_status(b("impl"), "BLOCK"))
    r = b("impl")
    put(r, "impl.txt", working(r, "impl.txt") + "dirty\n")
    c("gc-impl-protected-dirty", "a protected path is dirty", GC_I, repo=r)
    r = b("impl")
    remove(r, ".ai-review/wi/current/DIFF.patch")
    c("gc-impl-bundle-file-removed", "a bundle file removed: the gate wrapper still reaches (the bundle id changes)",
      GC_I, repo=r)
    r = add_commit(b("impl"), "NOTES.md", "later\n", "a later commit\n")
    c("gc-impl-generation-mismatch", "HEAD moved past the bundle's generation", GC_I, repo=r)

    def ledger_revise(s):
        s["work_items"]["wi"]["implementation_review_stages"]["MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"]["verdict"] = "REVISE"
    c("gc-impl-ledger-stale", "the ledger does not hold two APPROVEs", GC_I, repo=edit_state(b("impl"), ledger_revise))

    def head_elsewhere(s):
        s["work_items"]["wi"]["reviewed_implementation_head"] = "0" * 40
    c("gc-impl-provenance-stale", "reviewed_implementation_head names no ancestor: the verifier's message",
      GC_I, repo=edit_state(b("impl"), head_elsewhere))
    r = b("impl")
    put(r, ".ai-review/wi/REJECTED", "x\n", "untracked")
    c("gc-impl-rejected", "reachable, then the REJECTED marker refuses", GC_I, repo=r)
    c("gc-impl-version-unknown", "governing_workflow_version \"3\"", GC_I,
      repo=edit_state(b("impl"), lambda s: s["work_items"]["wi"].update(governing_workflow_version="3")))
    c("gc-impl-version-null", "no governing_workflow_version", GC_I,
      repo=edit_state(b("impl"), lambda s: s["work_items"]["wi"].update(governing_workflow_version=None)))
    c("gc-impl-version-int", "a governing_workflow_version that is a number", GC_I,
      repo=edit_state(b("impl"), lambda s: s["work_items"]["wi"].update(governing_workflow_version=2)))
    GC_P = ["gate", "check", "--stage", "plan"]
    c("gc-plan-reachable", "the plan gate is reachable (2.2)", GC_P, repo=b("plan"))
    c("gc-plan-21", "a 2.1 item at AWAITING_PLAN_APPROVAL", GC_P, repo=b("plan-21"))
    c("gc-plan-v1", "a \"1\" item", GC_P, repo=b("plan-v1"))
    c("gc-plan-other-bundle", "the feedback names another bundle", GC_P, repo=b("plan-other"))
    c("gc-plan-wrong-phase", "an item past the plan stage: the bundle-bound check refuses", GC_P, repo=b("impl"))


def gate_satisfy_cases(g):
    c, b, s = g.case, g.base, g.scratch
    c("gs-satisfied", "satisfied by policy: one transaction, one commit, both validators", GS_I, repo=b("impl"))
    c("gs-satisfied-attribution", "two --attribution lines, their own paragraph before the trailers",
      GS_I + ["--attribution", "Co-Authored-By: A Person <a@example.invalid>",
              "--attribution", "Claude-Session: https://example.invalid/s/1"], repo=b("impl"))
    c("gs-satisfied-explicit", "--work-item given", GS_I + ["--work-item", "wi"], repo=b("impl"))
    c("gs-satisfied-second-round", "satisfied after a reopen", GS_I + ["--work-item", "wi"], repo=b("impl2"))

    def other_item(s):
        s["work_items"]["other"] = copy.deepcopy(s["work_items"]["wi"])
        s["work_items"]["other"]["work_item_id"] = "other"
    c("gs-satisfied-scoped", "another item's residue stays out of the commit (scoped staging)", GS_I,
      repo=edit_state(b("impl"), other_item))
    r = b("impl")
    put(r, "README.md", working(r, "README.md") + "staged too\n", "staged")
    c("gs-satisfied-index-other-path", "the commit takes the index as staged, as the body's plain git commit does",
      GS_I, repo=r)
    c("gs-human-policy", "the policy turns the technical gate human", GS_I, repo=b("impl-mixtech"))
    c("gs-human-no-policy", "no gate policy: the technical gate is human", GS_I, repo=b("impl-h22"))
    c("gs-human-v1", "a \"1\" item's technical gate is always human", GS_I, repo=b("impl-v1"))
    c("gs-block-pins", "a BLOCK feedback: the pin is written, then the gate refuses (state_changed)", GS_I,
      repo=set_status(b("impl"), "BLOCK"))
    pinned = derive(set_status(b("impl"), "BLOCK"), ["--now", NOW] + GS_I, s, hook=False)
    c("gs-block-already-pinned", "the pin is already recorded: the write is idempotent", GS_I, repo=pinned)
    r = b("impl")
    remove(r, feedback_path(r))
    c("gs-no-review-round", "no feedback: the gate is not reachable", GS_I, repo=r)
    r = b("impl")
    put(r, "impl.txt", working(r, "impl.txt") + "dirty\n")
    c("gs-protected-dirty", "a protected path is dirty", GS_I, repo=r)
    r = add_commit(b("impl"), "NOTES.md", "later\n", "a later commit\n")
    c("gs-generation-mismatch", "HEAD moved past the bundle's generation", GS_I, repo=r)
    r = b("impl")
    remove(r, ".ai-review/wi/current/DIFF.patch")
    c("gs-bundle-file-removed", "a bundle file removed: the verdicts no longer name the bundle, a requirement is "
      "unmet", GS_I, repo=r)

    def head_elsewhere(st):
        st["work_items"]["wi"]["reviewed_implementation_head"] = "0" * 40
    c("gs-provenance-stale", "the provenance interval does not verify", GS_I, repo=edit_state(b("impl"), head_elsewhere))
    r = b("impl")
    put(r, ".ai-review/wi/REJECTED", "x\n", "untracked")
    c("gs-rejected", "the REJECTED marker refuses before the evaluation", GS_I, repo=r)
    c("gs-version-unknown", "governing_workflow_version \"3\"", GS_I,
      repo=edit_state(b("impl"), lambda st: st["work_items"]["wi"].update(governing_workflow_version="3")))

    def same_family(st):
        st["work_items"]["wi"]["implementation_review_stages"]["MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"][
            "reviewer_model"] = "anthropic/claude-other"
    c("gs-requirement-unmet", "the gate is automatic and reachable, distinct_reviewer_models is unmet", GS_I,
      repo=edit_state(b("impl"), same_family))
    c("gs-already-committed", "the approval is already committed: HEAD moved past the generation (parity)",
      GS_I, repo=b("impl-done"))
    # the crash windows (A2-INV section 6, rows 8 and 9; owner decision OQ2)
    hooked = derive(b("impl"), ["--now", NOW] + GS_I, s)
    c("gs-commit-refused", "a hook refuses the commit: Python leaves the record published and staged, "
      "Rust restores the state file and the index", GS_I, repo=b("impl"), hook=True, defect=RESTORE)
    c("gs-pending-staged", "the record published and staged by a run whose commit failed: Python re-stamps it, "
      "Rust commits it as it is", GS_I, repo=hooked, defect=PENDING)
    unstaged = copy.deepcopy(hooked)
    put(unstaged, WSJ, working(hooked, WSJ), "unstaged")
    c("gs-pending-unstaged", "the record published, not staged (the process stopped before its commit): "
      "Python re-stamps it, Rust commits it as it is", GS_I, repo=unstaged, defect=PENDING)

    c("gs-commit-landed-nonzero", "git commits and then exits 128: the commit has landed, so both sides keep the "
      "approval (nothing is restored) and report the failure", GS_I, repo=b("impl"), pre=GIT_LANDS_THEN_FAILS)
    c("gs-hook-probes-lock", "a pre-commit hook finds the state lock free: the commit runs without it (parity)",
      GS_I, repo=b("impl"), pre=HOOK_PROBE, evidence=EVIDENCE_LOCKS)
    c("gs-refusal-no-lock-file", "a refusal before the first write creates no lock file", GS_I,
      repo=b("impl-mixtech"), evidence=EVIDENCE_LOCKS)

    def other_fields(st):
        rec = st["work_items"]["wi"]["technical_approval"]
        rec["waived_guarantees"] = ["other-waiver"]
        rec["user_confirmation"] = "other"
        rec["policy_evidence"]["trust"] = "other"
    c("gs-pending-other-fields", "a published record whose waived_guarantees, user_confirmation and policy_evidence "
      "trust differ from the ones the step builds: both sides build the record again", GS_I,
      repo=edit_state(copy.deepcopy(unstaged), other_fields))

    for cid, rev in (("zero", 0), ("below-head", 4)):
        c("gs-pending-revision-" + cid, "a published record whose state_revision is %d (HEAD's is 11): recovered "
          "only above HEAD's, otherwise both sides write it again" % rev, GS_I,
          repo=edit_state(copy.deepcopy(unstaged), lambda st, rev=rev: st["work_items"]["wi"].update(state_revision=rev)))

    def other_digest(st):
        rec = st["work_items"]["wi"]["technical_approval"]
        rec["policy_evidence"]["policy_digest"] = "f" * 64
    c("gs-pending-not-own", "a published record naming another policy digest is not this step's pending write: "
      "both re-stamp it", GS_I, repo=edit_state(copy.deepcopy(unstaged), other_digest))

    def residue(st):
        st["work_items"]["wi"]["functional_review_round"] = 7
    c("gs-validator-refuses", "the commit carries a field outside the approval's set: exit 4, the commit stays",
      GS_I, repo=edit_state(b("impl"), residue))

    def other_and_staged(r):
        edit_state(r, other_item)
        return r
    r = other_and_staged(b("impl"))
    st = state(r)
    st["work_items"]["wi"]["last_transition"] = "staged-before"
    put_state(r, st, "staged")
    st2 = copy.deepcopy(st)
    st2["work_items"]["other"]["last_transition"] = "unstaged-after"
    r["unstaged"][WSJ] = json.dumps(st2, indent=2, ensure_ascii=False) + "\n"
    c("gs-staging-refused", "the state file is already staged and another item has residue: the scoped "
      "staging refuses after the write; Python leaves it published, Rust restores it", GS_I, repo=r,
      defect=RESTORE)


def floor_cases(g):
    c, b, s = g.case, g.base, g.scratch
    c("pf-committed-implementation", "a stricter setting observed: the floor commit", PF + ["implementation"],
      repo=b("floor"))
    c("pf-committed-plan", "the same at the plan stage", PF + ["plan"], repo=b("floor"))
    c("pf-nothing", "the floor is committed already", PF + ["implementation"], repo=b("floor-done"))
    c("pf-nothing-plan-item", "nothing stricter observed", PF + ["plan"], repo=b("plan"))
    hooked = derive(b("floor"), ["--now", NOW] + PF + ["implementation"], s)
    c("pf-commit-refused", "a hook refuses the floor commit: Python leaves the floor published and staged, "
      "Rust restores the state file and the index", PF + ["implementation"], repo=b("floor"), hook=True,
      defect=RESTORE)
    c("pf-pending-staged", "a floor published and staged by a run whose commit failed, beside other residue: the "
      "scoped staging refuses the staged state file", PF + ["implementation"], repo=hooked)
    unstaged = copy.deepcopy(hooked)
    put(unstaged, WSJ, working(hooked, WSJ), "unstaged")
    c("pf-recovered", "a floor published, not committed: commit_pending_gate_policy_floor commits it",
      PF + ["plan"], repo=unstaged)

    def broken(st):
        st["gate_policy_floor"]["digest"] = "0" * 64
    c("pf-recovery-record-invalid", "the waiting floor's record does not verify",
      PF + ["implementation"], repo=edit_state(copy.deepcopy(unstaged), broken))

    def stricter(st):
        floor = st["gate_policy_floor"]
        floor["policy"]["technical_approval"]["human"] = True
        floor["digest"] = frozen_gate_policy().policy_digest(floor["policy"])
    c("pf-recovered-stricter", "a waiting floor stricter than the observed one is the floor the Workflow computes",
      PF + ["implementation"], repo=edit_state(copy.deepcopy(unstaged), stricter))
    r = b("floor")
    put(r, "README.md", working(r, "README.md") + "staged\n", "staged")
    c("pf-index-dirty", "another path is staged: the floor commit refuses before writing", PF + ["implementation"],
      repo=r)
    c("pf-acceptance-not-complete", "acceptance: the item is not MILESTONE_COMPLETE", PF + ["acceptance"],
      repo=b("floor"))
    c("pf-acceptance-complete", "acceptance: the completion is committed", PF + ["acceptance", "--work-item", "wi"],
      repo=b("complete"))
    c("pf-acceptance-uncommitted", "acceptance: HEAD does not hold the completed copy",
      PF + ["acceptance", "--work-item", "wi"],
      repo=edit_state(b("complete"), lambda st: st["work_items"]["wi"].update(last_transition="later")))


def main(argv):
    cases, scratch = Path(argv[0]), Path(argv[1])
    scratch.mkdir(parents=True, exist_ok=True)
    g = Gen(cases, scratch)
    for fn in (argv_cases, item_cases, bundle_cases, bundle_generate_success, gate_check_cases, gate_satisfy_cases, floor_cases):
        fn(g)
    print(f"{len(g.made)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
