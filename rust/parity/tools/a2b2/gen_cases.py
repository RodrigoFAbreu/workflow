#!/usr/bin/env python3
"""Generate slice A2b2's step cases (`a2b2-*`): the plan-approval journal transaction (`gate approve
--stage plan`, `gate satisfy --stage plan`, `gate evidence`, `gate takeover`), run as the Python
reference step on one side and `{RUST_TARGET}/workflow` on the other, on the same repository fixture.

The fixtures are slice P9c's and P9d's lifecycle states at AWAITING_PLAN_APPROVAL (`BASES`), edited
per case through slices A2a's and A2b-i's helpers. The transaction's windows run no repository hook
before the commit, so a case makes one window fail through a `git` wrapper first on the PATH
(`gitw`): it refuses, or changes a file, when one git command of that window runs. A journal a
crashed run leaves is made in the case's wrapper on both sides: the Python reference step runs once
with a wrapper that kills it at a chosen git command (`crashed`). The owner tokens and lease ids are
random: the wrapper writes them as `<TOKEN>`, and the worktree's path as `<CWD>`, and it records the
runtime directory's files (journal fields, lease, progress) in `.a2a-git` before removing them.

Usage: gen_cases.py CASES_DIR SCRATCH        (writes CASES_DIR/a2b2-*/case.json)
"""
import copy
import importlib.util
import json
import shlex
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
PARITY = HERE.parent.parent
sys.path.insert(0, str(PARITY))


def _load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


A = _load("a2a_gen", HERE.parent / "a2a" / "gen_cases.py")
B = _load("a2b_gen", HERE.parent / "a2b" / "gen_cases.py")

NOW, WSJ, PY, RS, HOOK = A.NOW, A.WSJ, A.PY, A.RS, A.HOOK
working, put, remove, edit_state, add_commit, set_status = (A.working, A.put, A.remove, A.edit_state,
                                                            A.add_commit, A.set_status)
edit_item, plan_append, journal_text = B.edit_item, B.plan_append, B.journal
RUNTIME = ".ai-review/runtime"
POLICY = "docs/ai-workflow/GATE_POLICY.json"
PLAN_DOC = "docs/ai-workflow/WORKFLOW_V2_PLAN.md"
SED = 'sed -E "s#$PWD#<CWD>#g; s/\\b[0-9a-f]{32}\\b/<TOKEN>/g"'
#: The evidence of a case: the step's output with the worktree path and the tokens written as
#: placeholders, then the commit, the index, the state file's blob and the runtime directory (the
#: whole journal, the lease, the progress records), which is then removed so the files
#: snapshot holds no random name.
EVIDENCE = (
    '"$@" > .git/a2b2-out 2> .git/a2b2-err; s=$?; ' + SED + ' .git/a2b2-out; ' + SED
    + ' .git/a2b2-err >&2; rm -f .git/a2b2-out .git/a2b2-err; { git rev-parse HEAD; '
    'git log -1 --format="%T%n%B"; git status --porcelain=v1 --untracked-files=no; git hash-object ' + WSJ
    + '; ls ' + RUNTIME + ' 2>&1; cat ' + RUNTIME
    + '/PLAN_APPROVAL_JOURNAL.json 2>/dev/null; cat ' + RUNTIME + '/PLAN_APPROVAL_MUTATION.lease 2>/dev/null; '
    'for f in ' + RUNTIME + '/PLAN_APPROVAL_OWNER.*.json; do [ -f "$f" ] && tr -d "\\n" < "$f" && echo; done | '
    + SED + ' | sort; } 2>&1 | ' + SED + ' > .a2a-git; rm -rf ' + RUNTIME
    + '; exit $s')

BASES = {
    "h22": "protocol-p9c-h22-s21-r14-next",          # 2.2 AWAITING_PLAN_APPROVAL, human gates
    "auto": "protocol-p9d-auto-s07-r14-next",        # the same, automatic gates
    "r21": "protocol-p9d-routeplan-s05-r14-next",    # 2.1 AWAITING_PLAN_APPROVAL
    "v1": "protocol-p9c-v1plan-s05-r18-next",        # "1" at AWAITING_EXTERNAL_PLAN_REVIEW
    "mixplan": "protocol-p9d-mixplan-s07-r14-next",  # 2.2, the plan gate human by policy
    "other": "protocol-p9d-autoadd-s08-r14a-next-feedback-other-bundle",  # the feedback names another bundle
    "impl": "protocol-p9c-h22-s22-r15-next",         # 2.2 IMPLEMENTING, plan approved
    "complete": "protocol-p9c-h22-s55-r39-next",     # MILESTONE_COMPLETE
}

CONFIRM = "I approve wi at the plan stage"
APPROVE = ["gate", "approve", "--stage", "plan", "--work-item", "wi", "--confirmation", CONFIRM]
SATISFY = ["gate", "satisfy", "--stage", "plan"]
EVIDENCE_STEP = ["gate", "evidence"]
TAKEOVER = ["gate", "takeover", "--work-item", "wi"]
HUMAN_POLICY = '{"schema_version": 1, "human_approval": true}\n'
OTHER_POLICY = '{"schema_version": 1, "gates": {"acceptance": {"human": true}}}\n'


def gitw(pattern, action):
    """The wrapper prefix putting a `git` first on the PATH that runs `action` (shell, with `$REAL`
    the real git) when its arguments match the `case` pattern `pattern`, and the real git otherwise."""
    lines = ['case "$*" in %s) %s;; esac' % (pattern, action), 'exec "$REAL" "$@"']
    return ('mkdir -p .git/wbin && REAL=$(command -v git) && { echo "#!/bin/sh"; echo "REAL=$REAL"; '
            'printf "%s\\n" ' + " ".join(shlex.quote(line) for line in lines)
            + '; } > .git/wbin/git && chmod +x .git/wbin/git && PATH="$PWD/.git/wbin:$PATH" && ')


UNWRAP = "rm -rf .git/wbin && "
REFUSE = 'echo "git: refused" >&2; exit 1'


def then(cmd):
    """Run the real git, then `cmd`, keeping git's status."""
    return '"$REAL" "$@"; s=$?; ' + cmd + '; exit $s'


def first(cmd):
    return cmd + '; exec "$REAL" "$@"'


def run_py(argv, now=NOW):
    quoted = " ".join(shlex.quote(a) for a in ["--now", now] + argv)
    return "{PYTHON} {PARITY}/tools/steps/step.py " + quoted + " > /dev/null 2>&1; "


def crashed(pattern, after, argv=APPROVE, extra=""):
    """The wrapper prefix leaving the journal of a Python run killed at the git command matching
    `pattern` (before it runs, or `after` it ran); `extra` runs after it, before the step under test."""
    kill = ('"$REAL" "$@"; kill -9 $PPID; exit 0' if after else 'kill -9 $PPID; exit 1')
    return gitw(pattern, kill) + run_py(argv) + UNWRAP + extra


def json_of(argv, key):
    """A shell expression: `key` of the Python reference step's envelope for `argv`."""
    quoted = " ".join(shlex.quote(a) for a in ["--now", NOW] + argv)
    return ('$({PYTHON} {PARITY}/tools/steps/step.py ' + quoted + ' 2>/dev/null | {PYTHON} -c '
            '\'import json,sys; v=json.load(sys.stdin).get("' + key + '"); print(v if v is not None else "")\')')


#: Takeover with the literals read from `gate evidence` at run time (the tokens are random).
LITERALS = ('L=' + json_of(EVIDENCE_STEP, "takeover_literal") + '; R=' + json_of(EVIDENCE_STEP, "guard_release_literal")
            + '; set -- "$@" --authorization "$L"; [ -n "$R" ] && set -- "$@" --guard-release "$R"; ')
LITERAL_ONLY = 'L=' + json_of(EVIDENCE_STEP, "takeover_literal") + '; set -- "$@" --authorization "$L"; '
DROP_LEASE = "rm -f " + RUNTIME + "/PLAN_APPROVAL_MUTATION.lease && "


def other_journal(repo):
    """A well-formed open journal of another item, with a base commit that exists."""
    fields = json.loads(journal_text("other"))
    fields["base_commit"] = A.state(repo)["work_items"]["wi"]["base_commit"]
    return json.dumps(fields, indent=2) + "\n"


class Gen(A.Gen):
    def case(self, cid, description, argv, repo=None, hook=False, now=True, defect=None, normalize=(),
             pre="", evidence=None):
        cid = "a2b2-" + cid
        full = (["--now", NOW] if now else []) + argv
        if repo is not None:
            wrap = ["sh", "-c", (HOOK if hook else "") + pre + (evidence or EVIDENCE), "sh"]
        elif pre:
            wrap = ["sh", "-c", pre + '"$@"', "sh"]
        else:
            wrap = []
        spec = {"id": cid, "kind": "cli", "description": description,
                "argv": {"python": wrap + PY + full, "rust": wrap + RS + full},
                "cwd_tree": False, "env": {}, "normalize": list(normalize)}
        if defect is not None:
            spec["defect"] = defect
        if repo is not None:
            spec["repo"] = repo
        d = self.cases / cid
        d.mkdir(parents=True, exist_ok=True)
        (d / "case.json").write_text(json.dumps(spec, indent=2, ensure_ascii=True) + "\n", "utf-8")
        self.made.append(cid)


def with_policy(repo, text):
    put(repo, POLICY, text, "untracked" if working(repo, POLICY) is None else "unstaged")
    return repo


# ------------------------------------------------------------------------------------- argv


def argv_cases(g):
    c = g.case
    c("argv-approve-work-item-missing", "gate approve is user-only: --work-item is required",
      ["gate", "approve", "--stage", "plan", "--confirmation", CONFIRM])
    c("argv-approve-confirmation-missing", "gate approve needs the user's literal",
      ["gate", "approve", "--stage", "plan", "--work-item", "wi"])
    c("argv-approve-stage-missing", "gate approve needs --stage", ["gate", "approve", "--work-item", "wi",
                                                                    "--confirmation", CONFIRM])
    c("argv-approve-stage-implementation", "the implementation stage is admitted since slice A2d: the call parses and stops at the repository root",
      ["gate", "approve", "--stage", "implementation", "--work-item", "wi", "--confirmation", CONFIRM])
    c("argv-approve-attribution", "an --attribution that is not one 'Key: value' line",
      APPROVE + ["--attribution", "Co-Authored-By X"])
    c("argv-approve-authorization", "gate approve takes no --authorization", APPROVE + ["--authorization", "x"])
    c("argv-satisfy-confirmation", "gate satisfy records no person's decision: --confirmation is unknown",
      SATISFY + ["--confirmation", CONFIRM])
    c("argv-satisfy-stage-acceptance", "gate satisfy's stages are plan and implementation here (acceptance is A2e's)",
      ["gate", "satisfy", "--stage", "acceptance"])
    c("argv-evidence-stage", "gate evidence takes no --stage", EVIDENCE_STEP + ["--stage", "plan"])
    c("argv-takeover-authorization-missing", "gate takeover needs the user's literal", TAKEOVER)
    c("argv-takeover-work-item-missing", "gate takeover is user-only: --work-item is required",
      ["gate", "takeover", "--authorization", "x"])
    c("argv-takeover-attribution-empty", "an empty --attribution value", ["gate", "takeover", "--work-item", "wi",
                                                                          "--authorization", "x", "--attribution", ""])


def item_cases(g):
    c, b = g.case, g.base
    c("item-approve-unknown", "--work-item names no work item", APPROVE[:5] + ["nope"] + APPROVE[6:], repo=b("h22"))
    c("item-satisfy-required", "no --work-item and no active work item", SATISFY, repo=b("complete"))
    c("item-evidence-required", "gate evidence with no --work-item and no active item", EVIDENCE_STEP,
      repo=b("complete"))
    c("item-takeover-unknown", "gate takeover for an id that is not a work item",
      ["gate", "takeover", "--work-item", "nope", "--authorization", "x"], repo=b("h22"))
    r = b("h22")
    remove(r, WSJ)
    c("item-approve-state-missing", "no state file", APPROVE, repo=r)


# ------------------------------------------------------------------------------- steps 0 to 4


def gate_cases(g):
    c, b = g.case, g.base
    c("ap-h22", "2.2, human gates: approved (EXTERNAL_APPROVE), committed with the two trailers, the state "
      "materialized, the journal closed", APPROVE, repo=b("h22"))
    c("ap-attribution", "the attribution lines are their own paragraph before the trailers",
      APPROVE + ["--attribution", "Co-Authored-By: A <a@example.invalid>", "--attribution", "Claude-Session: s1"],
      repo=b("h22"))
    c("ap-21", "a 2.1 item", APPROVE, repo=b("r21"))
    c("ap-v1", "a \"1\" item at AWAITING_EXTERNAL_PLAN_REVIEW (no phase guard): USER_OVERRIDE", APPROVE, repo=b("v1"))
    c("ap-auto", "an automatic gate is approved by a person all the same", APPROVE, repo=b("auto"))
    c("ap-other-bundle", "the feedback names another bundle: USER_OVERRIDE", APPROVE, repo=b("other"))
    c("ap-revise", "a REVISE feedback over the two approving stages: USER_OVERRIDE",
      APPROVE, repo=set_status(b("h22"), "REVISE"))
    c("ap-version-unknown", "governing_workflow_version \"3\": refused, naming it", APPROVE,
      repo=edit_item(b("h22"), lambda w: w.update(governing_workflow_version="3")))
    c("ap-wrong-phase", "an item past the plan stage: the generation check refuses first",
      APPROVE, repo=b("impl"))
    r = b("h22")
    remove(r, A.feedback_path(r))
    c("ap-no-feedback", "no REVIEW_FEEDBACK.md: no_review_round", APPROVE, repo=r)
    c("ap-blocked", "a BLOCK feedback: review_blocked", APPROVE, repo=set_status(b("h22"), "BLOCK"))

    def ledger_revise(w):
        w["plan_review_stages"]["MANUAL_EXTERNAL_PLAN_REVIEW"]["verdict"] = "REVISE"
    c("ap-ledger-stale", "the ledger does not record two APPROVEs: review_ledger_stale", APPROVE,
      repo=edit_item(b("h22"), ledger_revise))
    c("ap-head-moved", "a commit after the generation: bundle_generation_mismatch", APPROVE,
      repo=add_commit(b("h22"), "NOTES.md", "later\n", "a later commit\n"))
    c("ap-drifted", "the plan edited after the bind: plan_review_bundle_unbound", APPROVE, repo=plan_append(b("h22")))
    r = b("h22")
    put(r, ".ai-review/wi/REJECTED", "rejected by the reviewer\n", "untracked")
    c("ap-rejected", "a REJECTED bundle of a two-stage item: the bound check refuses it first", APPROVE, repo=r)
    r = b("v1")
    put(r, ".ai-review/wi/REJECTED", "rejected by the reviewer\n", "untracked")
    c("ap-rejected-v1", "a REJECTED bundle of a \"1\" item: BundleRejectedError (step 2), nothing written", APPROVE,
      repo=r)
    c("ap-confirm-empty", "an empty confirmation: UserConfirmationRejectedError", APPROVE[:-1] + [""], repo=b("h22"))
    c("ap-confirm-no-id", "a confirmation that does not name the item", APPROVE[:-1] + ["I approve the plan stage"],
      repo=b("h22"))
    c("ap-confirm-no-stage", "a confirmation that does not name the stage", APPROVE[:-1] + ["I approve wi"],
      repo=b("h22"))
    c("ap-confirm-implementation", "a confirmation naming the implementation stage, not the plan",
      APPROVE[:-1] + ["I approve wi at the implementation stage"], repo=b("h22"))


def satisfy_cases(g):
    c, b = g.case, g.base
    c("sa-auto", "an automatic plan gate: satisfied, POLICY_SATISFIED, the third trailer", SATISFY, repo=b("auto"))
    c("sa-auto-item", "the same, naming the item", SATISFY + ["--work-item", "wi"], repo=b("auto"))
    c("sa-attribution", "the attribution paragraph before the three trailers",
      SATISFY + ["--attribution", "Co-Authored-By: A <a@example.invalid>"], repo=b("auto"))
    c("sa-human-policy", "the plan gate human by policy: human_gate, nothing written", SATISFY, repo=b("mixplan"))
    c("sa-human-default", "no policy: the gate is human (human_gate)", SATISFY, repo=b("h22"))
    c("sa-v1", "a \"1\" item: always human", SATISFY, repo=b("v1"))
    c("sa-21", "a 2.1 item with no policy: human_gate", SATISFY, repo=b("r21"))
    c("sa-unreachable", "an item past the plan stage: not reachable (the generation check)", SATISFY, repo=b("impl"))
    r = b("auto")
    put(r, ".ai-review/wi/REJECTED", "x\n", "untracked")
    c("sa-rejected", "a REJECTED bundle: the bound check refuses it", SATISFY, repo=r)
    c("sa-toggle-at-pin", "the policy turned human after the record was built: the first re-check (6.2) refuses, "
      "the transaction is rolled back", SATISFY, repo=b("auto"),
      pre=gitw("*'literal-pathspecs add'*", then("printf '%s' '" + HUMAN_POLICY.strip() + "' > " + POLICY)))
    c("sa-toggle-at-commit", "the policy turned human after the closure proof: the second re-check (6.4) refuses, "
      "6a finds nothing committed and rolls back", SATISFY, repo=b("auto"),
      pre=gitw("write-tree*", then("printf '%s' '" + HUMAN_POLICY.strip() + "' > " + POLICY)))
    c("sa-digest-changed", "the effective policy changed (still automatic): the re-check names the digests",
      SATISFY, repo=b("auto"),
      pre=gitw("*'literal-pathspecs add'*", then("printf '%s' '" + OTHER_POLICY.strip() + "' > " + POLICY)))
    c("sa-commit-refused", "a hook refuses the satisfying commit: rolled back, the failure reported", SATISFY,
      repo=b("auto"), hook=True)


# ---------------------------------------------------------------------------- 4a to 6.4


def window_cases(g):
    c, b = g.case, g.base
    r = b("h22")
    put(r, "README.md", working(r, "README.md") + "staged\n", "staged")
    c("ap-index-dirty", "another path is staged: DirtyIndexBeforeStagingError before the journal", APPROVE, repo=r)
    c("ap-journal-open-own", "an open journal of this item: stop, naming the recovery (code: the outcome)",
      APPROVE, repo=b("h22"), pre=crashed("*'literal-pathspecs add'*", False))
    r = b("h22")
    put(r, RUNTIME + "/PLAN_APPROVAL_JOURNAL.json", other_journal(r), "untracked")
    c("ap-journal-open-other", "an open journal of another item: stop, never take it over under this one",
      APPROVE, repo=r)
    r = b("h22")
    put(r, RUNTIME + "/PLAN_APPROVAL_JOURNAL.json", "{\n", "untracked")
    c("ap-journal-unreadable", "a journal that does not parse: PlanApprovalJournalUnavailableError", APPROVE, repo=r)
    c("ap-stage-fails", "step 5's staging fails: rolled back (the index reset, the journal closed), the failure reported",
      APPROVE, repo=b("h22"), pre=gitw("*'literal-pathspecs add'*", REFUSE))
    c("ap-rerun-after-pin", "killed just after 6.2's pin: a re-run stops at 4a (DirtyIndexBeforeStagingError, the pinned "
      "index is dirty), before it reads the journal", APPROVE, repo=b("h22"),
      pre=crashed("update-index*", True))
    c("ap-pin-fails", "6.2's pin fails: rolled back", APPROVE, repo=b("h22"),
      pre=gitw("update-index*", REFUSE))
    c("ap-cas-stale", "the state file changes between the journal and 6.2: PlanApprovalStateStale, rolled back",
      APPROVE, repo=b("h22"), pre=gitw("*'literal-pathspecs add'*", then("printf '\\n' >> " + WSJ)))
    c("ap-staged-extra", "a path outside the members staged with them: UnexpectedStagedPathSetError (6.3), rolled back",
      APPROVE, repo=b("h22"), pre="printf 'more\\n' >> README.md && " + gitw("*'literal-pathspecs add'*",
                                                                           then('"$REAL" add -- README.md')))
    c("ap-closure-fails", "a member staged with other bytes: PlanApprovalClosureProofError (6.3a), rolled back",
      APPROVE, repo=b("h22"),
      pre=gitw("*'literal-pathspecs add'*", then(
          'b=$({ "$REAL" show :' + PLAN_DOC + '; echo other; } | "$REAL" hash-object -w --stdin); '
          '"$REAL" update-index --cacheinfo 100644,$b,' + PLAN_DOC)))
    c("ap-write-tree-fails", "the closure proof's write-tree fails: rolled back", APPROVE, repo=b("h22"),
      pre=gitw("write-tree*", REFUSE))
    c("ap-commit-refused", "a pre-commit hook refuses: 6a finds nothing committed, rolled back, the failure reported",
      APPROVE, repo=b("h22"), hook=True)
    c("ap-commit-lands-then-fails", "git exits non-zero after the commit landed: 6a classifies it COMMITTED and the "
      "transaction completes", APPROVE, repo=b("h22"), pre=gitw("'commit -q'*", then("exit 128")))
    c("ap-ambiguous", "the commit is replaced by one without the trailers: AMBIGUOUS, the journal left open",
      APPROVE, repo=b("h22"), pre=gitw("'commit -q'*", '"$REAL" commit -q -m "not the approval"; exit 0'))
    c("ap-rollback-fails", "the rollback's own reset fails: its failure is reported and the journal stays",
      APPROVE, repo=b("h22"), pre=gitw("write-tree*|reset*", REFUSE))


# ---------------------------------------------------------------------------- 6a to 6d


def commit_cases(g):
    c, b = g.case, g.base
    amend_hook = ('mkdir -p .git/hooks && printf \'#!/bin/sh\\nb=$({ git show :' + PLAN_DOC + '; echo corrupted; } | '
                  'git hash-object -w --stdin)\\n'
                  'git update-index --cacheinfo 100644,$b,' + PLAN_DOC + '\\nrm -f "$0"\\n\' > .git/hooks/pre-commit '
                  '&& chmod +x .git/hooks/pre-commit && ')
    c("ap-amend-recovered", "a one-shot hook re-stages a member with other bytes: TREE_CONTENT, 6a1 amends with the "
      "approved bytes, verified, completed (amended)", APPROVE, repo=b("h22"), pre=amend_hook)
    twice = amend_hook.replace('\\nrm -f "$0"', '')
    c("ap-amend-fails-twice", "the hook re-stages the member on the amend too: the second verification fails, stop "
      "(never a second amend), the journal open", APPROVE, repo=b("h22"), pre=twice)
    extra = ('mkdir -p .git/hooks && printf \'#!/bin/sh\\ngit add -- README.md\\n\' > .git/hooks/pre-commit && '
             'chmod +x .git/hooks/pre-commit && printf "more\\n" >> README.md && ')
    c("sa-amend-recovered", "the policy path through 6a1: amended, verified with the policy record, satisfied",
      SATISFY, repo=b("auto"), pre=amend_hook)
    c("sa-commit-lands-then-fails", "git exits non-zero after the satisfying commit landed: completed", SATISFY,
      repo=b("auto"), pre=gitw("'commit -q'*", then("exit 128")))
    c("to-amend-recovered", "killed after a commit a hook corrupted: taken over, TREE_CONTENT, amended, completed",
      TAKEOVER, repo=b("h22"), pre=amend_hook + crashed("'interpret-trailers --parse'*", False) + LITERAL_ONLY)
    c("ap-record-or-input", "a hook adds a path outside the members to the commit: CommittedPathSetMismatchError "
      "(RECORD_OR_INPUT), no amend, the journal open", APPROVE, repo=b("h22"), pre=extra)
    c("to-record-or-input", "killed after a commit holding an extra path: taken over, RECORD_OR_INPUT, stop "
      "with the journal open", TAKEOVER, repo=b("h22"),
      pre=extra + crashed("'interpret-trailers --parse'*", False) + LITERAL_ONLY)
    c("to-materialize-divergent", "killed after the commit; this item's entry edited since: taken over, stop",
      TAKEOVER, repo=b("h22"), pre=crashed("'interpret-trailers --parse'*", False,
                                           extra="sed -i s/AWAITING_PLAN_APPROVAL/SOMETHING_ELSE/ " + WSJ + " && ")
      + LITERAL_ONLY)
    post = 'mkdir -p .git/hooks && printf \'#!/bin/sh\\n%s\\n\' > .git/hooks/post-commit && chmod +x .git/hooks/post-commit && '
    c("ap-materialize-deferred", "the state file changes after the commit: the write is deferred, the journal open",
      APPROVE, repo=b("h22"), pre=post.replace("%s", "printf \"\\\\\\\\n\" >> " + WSJ))
    c("ap-materialize-noop", "the committed state is already in the working tree: NOOP, completed", APPROVE,
      repo=b("h22"), pre=post.replace("%s", "git show HEAD:" + WSJ + " > " + WSJ))
    c("ap-materialize-divergent", "this item's own entry changed after the commit: "
      "PlanApprovalMaterializeDivergentEntryError, the journal open", APPROVE, repo=b("h22"),
      pre=post.replace("%s", "sed -i s/AWAITING_PLAN_APPROVAL/SOMETHING_ELSE/ " + WSJ))
    c("ap-member-dirty-after", "a hook leaves a member dirty after the commit: completed, the leftover named",
      APPROVE, repo=b("h22"), pre=post.replace("%s", "printf \"\\\\\\\\nlater\\\\\\\\n\" >> " + PLAN_DOC))


# ---------------------------------------------------------------------------- evidence and takeover


def takeover_cases(g):
    c, b = g.case, g.base
    c("ev-none", "no journal: no_transaction", EVIDENCE_STEP, repo=b("h22"))
    c("ev-crashed-in-commit", "a run killed inside the commit window: the outcome, the progress, the destructive "
      "guard, both literals", EVIDENCE_STEP + ["--work-item", "wi"], repo=b("h22"),
      pre=crashed("'commit -q'*", True))
    c("ev-crashed-after-commit", "a run killed after the commit, outside a window: COMMITTED, no guard",
      EVIDENCE_STEP, repo=b("h22"), pre=crashed("'interpret-trailers --parse'*", False))
    r = b("h22")
    put(r, RUNTIME + "/PLAN_APPROVAL_JOURNAL.json", other_journal(r), "untracked")
    c("ev-other-item", "a journal of another item: target_matches false", EVIDENCE_STEP, repo=r)
    r = b("h22")
    put(r, RUNTIME + "/PLAN_APPROVAL_JOURNAL.json", "[]\n", "untracked")
    c("ev-malformed", "a journal of the wrong shape: PlanApprovalJournalUnavailableError", EVIDENCE_STEP, repo=r)

    c("to-committed", "killed after the commit, outside a window: taken over, COMMITTED, materialized, completed",
      TAKEOVER, repo=b("h22"), pre=crashed("'interpret-trailers --parse'*", False) + LITERAL_ONLY)
    c("to-committed-guard-gone", "killed inside the commit window after the commit, the lease removed by hand: "
      "completed", TAKEOVER, repo=b("h22"), pre=crashed("'commit -q'*", True, extra=DROP_LEASE) + LITERAL_ONLY)
    c("to-not-committed", "killed inside the commit window before the commit, the lease removed by hand: "
      "NOT_COMMITTED, rolled back", TAKEOVER, repo=b("h22"),
      pre=crashed("'commit -q'*", False, extra=DROP_LEASE) + LITERAL_ONLY)
    c("to-ordinary-guard", "killed inside step 5's window: the guard-release literal too, rolled back", TAKEOVER,
      repo=b("h22"), pre=crashed("*'literal-pathspecs add'*", False) + LITERALS)
    c("to-pin-guard", "killed inside 6.2's window: rolled back", TAKEOVER, repo=b("h22"),
      pre=crashed("update-index*", False) + LITERALS)
    c("to-guard-release-missing", "an ordinary guard held, no release literal: refused, nothing changed", TAKEOVER,
      repo=b("h22"), pre=crashed("*'literal-pathspecs add'*", False) + LITERAL_ONLY)
    c("to-destructive-guard", "killed inside the commit window: no authorization breaks a destructive window",
      TAKEOVER, repo=b("h22"), pre=crashed("'commit -q'*", True) + LITERALS)
    c("to-wrong-literal", "a literal that is not the evidence's: refused", TAKEOVER + ["--authorization", "take over"],
      repo=b("h22"), pre=crashed("'interpret-trailers --parse'*", False))
    c("to-no-journal", "nothing to take over: NoPlanApprovalTransactionError",
      TAKEOVER + ["--authorization", "take over wi plan-approval transaction owner x step_seq none"], repo=b("h22"))
    r = b("h22")
    put(r, RUNTIME + "/PLAN_APPROVAL_JOURNAL.json", other_journal(r), "untracked")
    c("to-other-item", "the journal is another item's: PlanApprovalTakeoverWorkItemMismatchError, nothing changed",
      TAKEOVER + ["--authorization", "take over other plan-approval transaction owner " + "0" * 32 + " step_seq none"],
      repo=r)
    c("to-ambiguous", "a commit without the trailers after a run killed before its commit: AMBIGUOUS, stop",
      TAKEOVER, repo=b("h22"), pre=crashed("'commit -q'*", False, extra=DROP_LEASE
                                           + 'git -c user.name=t -c user.email=t@example.invalid commit -q '
                                             '--allow-empty -m "unrelated" && ') + LITERAL_ONLY)
    c("to-deferred", "killed after the commit; the state file changed since: taken over, the write deferred", TAKEOVER,
      repo=b("h22"), pre=crashed("'interpret-trailers --parse'*", False, extra="printf '\\n' >> " + WSJ + " && ")
      + LITERAL_ONLY)
    c("to-noop", "killed after the commit; the committed state copied by hand: NOOP, completed", TAKEOVER,
      repo=b("h22"), pre=crashed("'interpret-trailers --parse'*", False,
                                 extra="git show HEAD:" + WSJ + " > " + WSJ + " && ") + LITERAL_ONLY)
    c("to-satisfy", "a crashed automatic approval needs the user's takeover too: completed (POLICY_SATISFIED)",
      TAKEOVER, repo=b("auto"), pre=crashed("'interpret-trailers --parse'*", False, argv=SATISFY) + LITERAL_ONLY)

    c("ev-crashed-after-pin", "a run killed just after 6.2's pin: gate evidence still reports the open journal",
      EVIDENCE_STEP, repo=b("h22"), pre=crashed("update-index*", True))
    c("ev-ordinary-guard", "a run killed inside step 5's window: an ordinary guard and its release literal",
      EVIDENCE_STEP, repo=b("h22"), pre=crashed("*'literal-pathspecs add'*", False))
    c("to-between-windows", "killed between 6.2 and 6.3a, outside a window: no guard, rolled back", TAKEOVER,
      repo=b("h22"), pre=crashed("write-tree*", False) + LITERAL_ONLY)
    post_state = ("{PYTHON} -c 'import base64,json; j=json.load(open(\"" + RUNTIME + "/PLAN_APPROVAL_JOURNAL.json\")); "
                  "open(\"" + WSJ + "\", \"wb\").write(base64.b64decode(j[\"expected_post_state_b64\"]))' && ")
    c("to-rollback-invariant", "NOT_COMMITTED, but the working state already holds the approved entry: "
      "PlanApprovalRollbackInvariantViolationError, the journal stays", TAKEOVER, repo=b("h22"),
      pre=crashed("'commit -q'*", False, extra=DROP_LEASE + post_state) + LITERAL_ONLY)
    claim = ("{PYTHON} -c 'import json; j=json.load(open(\"" + RUNTIME + "/PLAN_APPROVAL_JOURNAL.json\")); "
             "open(\"" + RUNTIME + "/PLAN_APPROVAL_JOURNAL.claim.\" + j[\"owner_token\"], \"w\").write(\"x\")' && ")
    c("to-dead-claim", "a dead takeover's claim on the same epoch: cleared, the takeover goes through", TAKEOVER,
      repo=b("h22"),
      pre=crashed("'interpret-trailers --parse'*", False, extra=claim) + LITERAL_ONLY)
    keep = "cp " + WSJ + " .git/wsj.keep && printf '\\n' >> " + WSJ + " && "
    deferred = crashed("'interpret-trailers --parse'*", False, extra=keep) + LITERAL_ONLY.replace(
        'set -- "$@" --authorization "$L"; ', run_py(["gate", "takeover", "--work-item", "wi", "--authorization",
                                                       "@@L@@"]).replace("@@L@@", '"$L"'))
    c("ev-after-takeover", "after a takeover that stopped (the write deferred): takeover_count 1, the new owner",
      EVIDENCE_STEP, repo=b("h22"), pre=deferred)
    c("to-retry-after-deferred", "the deferred write retried after the change is undone: a second takeover completes",
      TAKEOVER, repo=b("h22"), pre=deferred + "cp .git/wsj.keep " + WSJ + " && " + LITERAL_ONLY)
    c("to-satisfy-not-committed", "a crashed automatic approval before its commit: taken over and rolled back",
      TAKEOVER, repo=b("auto"), pre=crashed("'commit -q'*", False, argv=SATISFY, extra=DROP_LEASE) + LITERAL_ONLY)


def main(argv):
    cases, scratch = Path(argv[0]), Path(argv[1]).resolve()
    scratch.mkdir(parents=True, exist_ok=True)
    g = Gen(cases, scratch)
    g.base = lambda name: copy.deepcopy(json.loads((cases / BASES[name] / "case.json").read_text("utf-8"))["repo"])
    for fn in (argv_cases, item_cases, gate_cases, satisfy_cases, window_cases, commit_cases, takeover_cases):
        fn(g)
    print(f"{len(g.made)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
