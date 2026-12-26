#!/usr/bin/env python3
"""Generate slice A2d's step cases (`a2d-*`): implementation review and technical approval (`bundle
verify`, `review write-advisory`, `review apply-begin`, `review pin-block`, and the implementation
stage of `review context`, `review record-local`, `review ingest-manual` and `gate approve`), run as
the Python reference step on one side and `{RUST_TARGET}/workflow` on the other, on the same
repository fixture.

The fixtures are slice P9c's and P9d's lifecycle states (`BASES`), edited per case through slices
A2a's, A2b-i's and A2b-ii's helpers. The verdicts the review steps record are written from the values
the reference `review context --stage implementation` answers on the fixture (run once in SCRATCH).
A commit that must fail on its own fails through a `git` first on the PATH (slice A2b2's `gitw`) or
slice A2a's refusing hook; a state a refused run leaves (a pin or an approval published, its commit
not made) is made by running the Python reference step once in the case's wrapper on both sides, or
by slice A2a's `derive` when it leaves no commit behind. A setup run in the wrapper (`run_py`) names
the exit it must end with and the state it must leave: when it does not, the wrapper stops with
`SETUP-FAILED` and exit 97 (`parity.py record` and `record-rust` refuse a run that carries it), so a
setup that silently built nothing cannot pass. Both sides' setup runs the same verified frozen
oracle (the harness hands it to either side whose argv names the reference steps).

Usage: gen_cases.py CASES_DIR SCRATCH        (writes CASES_DIR/a2d-*/case.json)
"""
import copy
import importlib.util
import json
import re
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
BII = _load("a2bii_gen", HERE.parent / "a2bii" / "gen_cases.py")
B2 = _load("a2b2_gen", HERE.parent / "a2b2" / "gen_cases.py")

NOW, WSJ, PY, RS, HOOK = A.NOW, A.WSJ, A.PY, A.RS, A.HOOK
EVIDENCE, EVIDENCE_LOCKS = A.EVIDENCE, A.EVIDENCE_LOCKS
working, put, remove, state, edit_state, add_commit = A.working, A.put, A.remove, A.state, A.edit_state, A.add_commit
edit_item, run_python = B.edit_item, B.run_python
gitw, UNWRAP, REFUSE, first = B2.gitw, B2.UNWRAP, B2.REFUSE, B2.first
verdict = BII.verdict
FEEDBACK = ".ai-review/wi/feedback/REVIEW_FEEDBACK.md"
VERDICT = ".ai-review/verdict.md"
#: The evidence of a case that may make two commits: both commits, the index.
EVIDENCE2 = EVIDENCE.replace('git log -1 --format="%T%n%B"', 'git log -2 --format="%T%n%B"')
RESTORE = "DIV-OQ2-RESTORE-ON-FAILED-COMMIT"
PENDING_PIN = "DIV-OQ2-PENDING-BLOCK-PIN"
PENDING_APPROVAL = "DIV-OQ2-PENDING-USER-TECHNICAL-APPROVAL"

#: The lifecycle states the cases start from: name -> the committed case whose `repo` it is.
BASES = {
    "local": "protocol-p9c-h22-s31-r24-next",         # 2.2 AWAITING_LOCAL_IMPLEMENTATION_REVIEW, human gate
    "local-auto": "protocol-p9d-auto-s20-r24-next",   # the same, automatic gate (distinct models)
    "applying": "protocol-p9c-h22-s34-r26-next",      # 2.2 APPLYING_REVIEW_FEEDBACK after a local REVISE, uncommitted
    "manual": "protocol-p9c-h22-s40-r26-next",        # 2.2 AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW
    "manual-auto": "protocol-p9d-auto-s23-r26-next",  # the same, automatic gate
    "external": "protocol-p9c-h22-s50-r28-next",      # 2.2 AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW, both APPROVEs
    "external-auto": "protocol-p9d-auto-s25-r28-next",  # the same, automatic gate
    "v1": "protocol-p9c-v1impl-s07-r35-next",         # "1" AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW, APPROVE
    "v1-revise": "protocol-p9c-v1impl-s02-r35-next",  # the same, REVISE
    "v1-block": "protocol-p9d-v1block-s00-rnone-next",  # the same, BLOCK
    "v21": "protocol-p9d-v1applied-s00-rnone-next",   # 2.1 AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW, REVISE
    "v1-functional": "protocol-p9c-v1impl-s08-r33-next",  # "1" AWAITING_FUNCTIONAL_REVIEW, approved
    "self-review": "protocol-p9c-h22-s28-r23-next",   # 2.2 SELF_REVIEWING_IMPLEMENTATION
    "complete": "protocol-p9c-h22-s55-r39-next",      # MILESTONE_COMPLETE
}

CONTEXT = ["review", "context", "--stage", "implementation"]
VERIFY = ["bundle", "verify", "--stage", "implementation"]
ADVISORY = ["review", "write-advisory", "--verdict-file", VERDICT]
RECORD = ["review", "record-local", "--stage", "implementation", "--verdict-file", VERDICT]
INGEST_BASE = ["review", "ingest-manual", "--stage", "implementation"]
INGEST = INGEST_BASE + ["--two-stage-only", "true"]
APPLY = ["review", "apply-begin", "--stage", "implementation"]
PIN_AR = ["review", "pin-block", "--command", "approve-review"]
PIN_AP = ["review", "pin-block", "--command", "apply-implementation-review"]  # no longer admitted
CONFIRM = "I approve wi at the implementation stage"
APPROVE = ["gate", "approve", "--stage", "implementation", "--work-item", "wi", "--confirmation", CONFIRM]
ATTRIBUTION = ["--attribution", "Co-Authored-By: A Person <a@example.invalid>",
               "--attribution", "Claude-Session: https://example.invalid/s/1"]
LOCAL_ROLE = "LOCAL_MODEL_IMPLEMENTATION_REVIEW"
MANUAL_ROLE = "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"


SETUP_FAILED = "SETUP-FAILED"
#: After a wrapper is removed and before another is made: the shell must not remember the first one
#: as `git` (the second wrapper would then name itself as the real git).
REHASH = "hash -r; "


def run_py(argv, expect=0, work_item=None, staged=None):
    """The wrapper prefix running the Python reference step once as setup. It must end with exit
    `expect`; `work_item` is a Python expression over the item `w` that must hold in the state it
    left, and `staged` (True/False) whether the state file must (not) be staged. A setup that did
    otherwise stops the wrapper with SETUP-FAILED and exit 97."""
    quoted = " ".join(shlex.quote(a) for a in ["--now", NOW] + argv)
    fail = "{ echo %s >&2; exit 97; }" % SETUP_FAILED
    out = "{PYTHON} {PARITY}/tools/steps/step.py " + quoted + " > /dev/null 2>&1; "
    out += "[ $? -eq %d ] || %s; " % (expect, fail)
    if work_item is not None:
        code = "import json;w=json.load(open(%r))['work_items']['wi'];assert %s" % (WSJ, work_item)
        out += "{PYTHON} -c %s || %s; " % (shlex.quote(code), fail)
    if staged is not None:
        out += "%sgit diff --cached --quiet -- %s || %s; " % ("" if staged is False else "! ", WSJ, fail)
    return out


def refused_once(pattern, argv, unstage=False):
    """The wrapper prefix leaving what a Python run of `argv` leaves when git refuses the command
    matching `pattern` (the state it published, staged as it staged it), before the step under
    test; `unstage` takes the state file out of the index (a run stopped before its staging). The
    run ends with the commit's refusal (exit 1) and the pin published."""
    pre = (gitw(pattern, REFUSE) + run_py(argv, expect=1, work_item="w['technical_review_block_pins']",
                                          staged=True) + UNWRAP)
    if unstage:
        pre += "git restore --staged -- " + WSJ + " && "
    return pre


PIN_COMMIT = "commit*pin-block*"
ENTRY_COMMIT = "commit*APPLYING_REVIEW_FEEDBACK*"


class Gen(BII.Gen):
    def case(self, cid, description, argv, repo=None, hook=False, now=True, defect=None, normalize=(),
             pre="", evidence=None):
        cid = "a2d-" + cid
        full = (["--now", NOW] if now else []) + argv
        if repo is not None:
            wrap = ["sh", "-c", (HOOK if hook else "") + pre + (evidence or EVIDENCE), "sh"]
        elif pre:
            wrap = ["sh", "-c", pre + '"$@"', "sh"]
        else:
            wrap = []
        if repo is not None:
            normalize = self.observe(repo, wrap + PY + full)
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

    def ids(self, repo):
        envelope = run_python(repo, ["--now", NOW] + CONTEXT, self.scratch)
        assert envelope["ok"], envelope
        return envelope


def with_verdict(repo, text, path=VERDICT):
    put(repo, path, text, "untracked")
    return repo


def with_feedback(repo, text):
    put(repo, FEEDBACK, text, "untracked")
    return repo


def set_status(repo, status):
    return A.set_status(repo, status)


def other_item(st, phase="IMPLEMENTING"):
    st["work_items"]["other"] = copy.deepcopy(st["work_items"]["wi"])
    st["work_items"]["other"]["work_item_id"] = "other"
    st["work_items"]["other"]["phase"] = phase


def state_commit(repo, message="a state-only commit after the generation\n"):
    """A commit of the state file alone (an excluded path): HEAD moves, the content id does not."""
    st = state(repo)
    st["work_items"]["wi"]["last_transition"] = "a later state commit"
    text = json.dumps(st, indent=2, ensure_ascii=False) + "\n"
    for key in ("unstaged", "staged"):
        repo.get(key, {}).pop(WSJ, None)
    return add_commit(repo, WSJ, text, message)


def edit_manifest(repo, fn):
    """The reviewed bundle's MANIFEST.md with `fn` applied to its text."""
    path = ".ai-review/wi/current/MANIFEST.md"
    put(repo, path, fn(working(repo, path)), "unstaged" if any(path in c["files"] for c in repo["commits"])
        else "untracked")
    return repo


def remove_manifest(repo):
    remove(repo, ".ai-review/wi/current/MANIFEST.md")
    return repo


def rejected(repo):
    put(repo, ".ai-review/wi/REJECTED", "rejected by the reviewer\n", "untracked")
    return repo


# ------------------------------------------------------------------------------------- argv


def argv_cases(g):
    c = g.case
    c("argv-verify-stage-missing", "bundle verify needs --stage", ["bundle", "verify"])
    c("argv-verify-stage-plan", "bundle verify admits the implementation stage only", ["bundle", "verify", "--stage", "plan"])
    c("argv-advisory-verdict-missing", "review write-advisory needs --verdict-file", ["review", "write-advisory"])
    c("argv-advisory-stage", "review write-advisory takes no --stage", ADVISORY + ["--stage", "implementation"])
    c("argv-advisory-attribution", "review write-advisory commits nothing: --attribution is unknown",
      ADVISORY + ["--attribution", "Co-Authored-By: A <a@x>"])
    c("argv-apply-stage-missing", "review apply-begin needs --stage", ["review", "apply-begin"])
    c("argv-apply-stage-plan", "review apply-begin admits the implementation stage only",
      ["review", "apply-begin", "--stage", "plan"])
    c("argv-apply-attribution", "an --attribution that is not one 'Key: value' line", APPLY + ["--attribution", "x"])
    c("argv-pin-command-missing", "review pin-block needs --command", ["review", "pin-block"])
    c("argv-pin-command-unknown", "review pin-block admits approve-review only", ["review", "pin-block",
                                                                                 "--command", "satisfy-gate"])
    c("argv-pin-command-apply", "the apply pin is written only by apply-begin: review pin-block refuses its command",
      PIN_AP)
    c("argv-ingest-attribution-plan", "the plan stage commits nothing: --attribution is unknown there",
      ["review", "ingest-manual", "--stage", "plan", "--attribution", "Co-Authored-By: A <a@x>"])
    c("argv-context-stage-post-fix", "review context admits plan and implementation", ["review", "context",
                                                                                       "--stage", "post-fix"])
    c("argv-approve-confirmation-missing", "gate approve is user-only: --confirmation is required",
      ["gate", "approve", "--stage", "implementation", "--work-item", "wi"])
    c("argv-approve-work-item-missing", "gate approve is user-only: --work-item is required",
      ["gate", "approve", "--stage", "implementation", "--confirmation", CONFIRM])
    c("argv-record-attribution-bad", "the implementation stage's REVISE commit takes attribution lines in shape",
      RECORD + ["--attribution", "Co-Authored-By X"])


# ------------------------------------------------------------------------------------ items


def item_cases(g):
    c, b = g.case, g.base
    c("item-verify-unknown", "--work-item names no work item", VERIFY + ["--work-item", "nope"], repo=b("local"))
    c("item-context-required", "no --work-item and no active work item", CONTEXT, repo=b("complete"))
    c("item-apply-unknown", "apply-begin for an id that is not a work item", APPLY + ["--work-item", "nope"],
      repo=b("v1-revise"))
    c("item-pin-unknown", "pin-block for an id that is not a work item", PIN_AR + ["--work-item", "nope"],
      repo=b("v1-block"))
    c("item-approve-unknown", "gate approve for an id that is not a work item",
      APPROVE[:5] + ["nope"] + APPROVE[6:], repo=b("v1"))


# ---------------------------------------------------------------------------------- verify


def verify_cases(g):
    c, b = g.case, g.base
    c("verify-local", "a 2.2 bundle at AWAITING_LOCAL_IMPLEMENTATION_REVIEW verifies", VERIFY, repo=b("local"),
      evidence=EVIDENCE_LOCKS)
    c("verify-v1", "a \"1\" item's bundle verifies", VERIFY + ["--work-item", "wi"], repo=b("v1"))
    c("verify-external", "a 2.2 item at its terminal review phase", VERIFY, repo=b("external"))
    r = b("local")
    remove(r, ".ai-review/wi/current/MANIFEST.md")
    c("verify-no-manifest", "no MANIFEST.md: ImplementationReviewBundleUnverifiedError naming both candidates",
      VERIFY, repo=r)
    r = b("local")
    remove(r, ".ai-review/wi/current/DIFF.patch")
    c("verify-bundle-file-removed", "a bundle file removed: the recomputed bundle id differs from the manifest's",
      VERIFY, repo=r)
    c("verify-head-moved", "a state-only commit after the generation: the content id holds, "
      "WorktreeOrHeadMismatchError", VERIFY, repo=state_commit(b("local")))
    c("verify-content-moved", "a commit of a protected path after the generation: the content id differs",
      VERIFY, repo=add_commit(b("local"), "impl.txt", "changed after the review\n", "a later change\n"))
    c("verify-rejected", "a REJECTED bundle: BundleRejectedError (first of two)", VERIFY, repo=rejected(b("local")))


# --------------------------------------------------------------------------------- context


def context_cases(g):
    c, b = g.case, g.base
    c("ctx-authoritative", "2.2 at AWAITING_LOCAL_IMPLEMENTATION_REVIEW, human gate: authoritative, round 1",
      CONTEXT, repo=b("local"), evidence=EVIDENCE_LOCKS)
    c("ctx-authoritative-auto", "the automatic technical gate requiring distinct models: requires_distinct",
      CONTEXT + ["--work-item", "wi"], repo=b("local-auto"))
    c("ctx-authoritative-second-round", "a second local round: the counter plus one", CONTEXT,
      repo=edit_item(b("local"), lambda w: w["review_round_counts"]["implementation"].update(local=2)))
    c("ctx-authoritative-counter-absent", "no counter: round 1", CONTEXT,
      repo=edit_item(b("local"), lambda w: w.pop("review_round_counts")))
    c("ctx-advisory-v1", "a \"1\" item at AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW: advisory, no round", CONTEXT,
      repo=b("v1"))
    c("ctx-advisory-21", "a 2.1 item: advisory", CONTEXT, repo=b("v21"))
    c("ctx-advisory-22-terminal", "a 2.2 item at its terminal review phase: advisory", CONTEXT, repo=b("external"))
    c("ctx-advisory-version-unknown", "an unknown governing version at the advisory phase: the body has no "
      "version refusal here, so advisory", CONTEXT,
      repo=edit_item(b("v1"), lambda w: w.update(governing_workflow_version="3")))
    c("ctx-wrong-phase-manual", "2.2 at AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW: the advisory phase guard",
      CONTEXT, repo=b("manual"), evidence=EVIDENCE_LOCKS)
    c("ctx-wrong-phase-applying", "APPLYING_REVIEW_FEEDBACK: the advisory phase guard", CONTEXT, repo=b("applying"))
    c("ctx-wrong-phase-self-review", "SELF_REVIEWING_IMPLEMENTATION: the advisory phase guard", CONTEXT,
      repo=b("self-review"))
    c("ctx-wrong-phase-v1-functional", "a \"1\" item past the review: the advisory phase guard", CONTEXT,
      repo=b("v1-functional"))
    c("ctx-local-21", "a 2.1 item at AWAITING_LOCAL_IMPLEMENTATION_REVIEW: not the authoritative branch, so the "
      "advisory phase guard", CONTEXT, repo=edit_item(b("local"), lambda w: w.update(governing_workflow_version="2.1")))
    c("ctx-head-moved", "a state-only commit after the generation: WorktreeOrHeadMismatchError", CONTEXT,
      repo=state_commit(b("local")))
    c("ctx-rejected", "REJECTED: BundleRejectedError", CONTEXT, repo=rejected(b("v1")))
    r = b("v1")
    remove(r, ".ai-review/wi/current/MANIFEST.md")
    c("ctx-no-manifest", "no manifest: ImplementationReviewBundleUnverifiedError", CONTEXT, repo=r)


# --------------------------------------------------------------------------------- advisory


def advisory_cases(g):
    c, b = g.case, g.base
    ids_v1 = g.ids(b("v1"))
    ids_21 = g.ids(b("v21"))
    ids_22 = g.ids(b("external"))
    approve = verdict("APPROVE", ids_v1, role=None)
    c("adv-written-v1", "a \"1\" item: the self-check passes, REVIEW_FEEDBACK.md replaced, no state write",
      ADVISORY, repo=with_verdict(b("v1"), approve), evidence=EVIDENCE_LOCKS)
    c("adv-written-21-revise", "a 2.1 item, a REVISE opinion", ADVISORY,
      repo=with_verdict(b("v21"), verdict("REVISE", ids_21, role=None, blocking=["a missing test"])))
    c("adv-written-22-terminal", "a 2.2 item at its terminal review phase", ADVISORY + ["--work-item", "wi"],
      repo=with_verdict(b("external"), verdict("APPROVE", ids_22, role=None)))
    c("adv-wrong-phase-authoritative", "a 2.2 item at AWAITING_LOCAL_IMPLEMENTATION_REVIEW: the authoritative "
      "branch, so the advisory write refuses", ADVISORY, repo=with_verdict(b("local"), approve))
    c("adv-self-check-bundle", "the composed text names another bundle: FeedbackBundleMismatchError, nothing written",
      ADVISORY, repo=with_verdict(b("v1"), verdict("APPROVE", dict(ids_v1, bundle_id="f" * 64), role=None)))
    c("adv-self-check-work-item", "the composed text names another work item", ADVISORY,
      repo=with_verdict(b("v1"), verdict("APPROVE", ids_v1, role=None, work_item="other")))
    c("adv-self-check-missing-field", "the composed text has no Reviewed bundle ID: MissingFeedbackBindingFieldError",
      ADVISORY, repo=with_verdict(b("v1"), verdict("APPROVE", dict(ids_v1, bundle_id=None), role=None)))
    c("adv-rejected", "REJECTED: refused before the report is written", ADVISORY,
      repo=rejected(with_verdict(b("v1"), approve)))
    r = with_feedback(with_verdict(b("v1"), approve), verdict("APPROVE", ids_v1, role=None, work_item="other"))
    c("adv-owned-by-other", "a scoped item's directory holding another item's feedback: "
      "FeedbackOwnedByOtherWorkItemError", ADVISORY, repo=edit_state(r, other_item))

    def legacy_terminal_owner(st):
        st["work_items"]["wi"].pop("feedback_layout")
        other_item(st, "MILESTONE_COMPLETE")
    c("adv-terminal-owner", "a legacy writer replacing a terminal owner's feedback: the bounded relaxation",
      ADVISORY, repo=edit_state(copy.deepcopy(r), legacy_terminal_owner))

    def legacy_live_owner(st):
        st["work_items"]["wi"].pop("feedback_layout")
        other_item(st)
    c("adv-live-owner", "a legacy writer facing a live owner's feedback: refused", ADVISORY,
      repo=edit_state(copy.deepcopy(r), legacy_live_owner))
    c("adv-head-moved", "a state-only commit after the generation: WorktreeOrHeadMismatchError", ADVISORY,
      repo=with_verdict(state_commit(b("v1")), approve))
    c("adv-verdict-absent", "a --verdict-file that names no file: invalid_request", ADVISORY, repo=b("v1"))
    # the frozen order: the phase and the bundle before the verdict is read
    c("adv-phase-before-verdict", "the authoritative phase and no verdict file: the phase refusal, not the file "
      "error", ADVISORY, repo=b("local"))
    c("adv-bundle-before-verdict", "a moved HEAD and no verdict file: the bundle refusal, not the file error",
      ADVISORY, repo=state_commit(b("v1")))
    # the bundle refusals at the advisory entry point, the existing feedback left intact
    old = verdict("REVISE", ids_v1, role=None, blocking=["an older opinion"])
    r = remove_manifest(with_feedback(with_verdict(b("v1"), approve), old))
    c("adv-bundle-unverified", "no manifest: ImplementationReviewBundleUnverifiedError, the existing feedback "
      "and the state untouched", ADVISORY, repo=r)
    c("adv-base-commit-mismatch", "the composed text names another base commit: refused by the self-check, the "
      "existing feedback and the state untouched", ADVISORY,
      repo=with_feedback(with_verdict(b("v1"), verdict("APPROVE", dict(ids_v1, base_commit="0" * 40), role=None)),
                         old))


# --------------------------------------------------------------------------------- record-local


def record_cases(g):
    c, b = g.case, g.base
    ids = g.ids(b("local"))
    ids_auto = g.ids(b("local-auto"))
    approve = verdict("APPROVE", ids, role=LOCAL_ROLE, round_=1)
    revise = verdict("REVISE", ids, role=LOCAL_ROLE, blocking=["a crash on empty input"], round_=1)
    c("rec-approve", "APPROVE under a human gate: the ledger, AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW, left "
      "uncommitted, the verdict stored", RECORD, repo=with_verdict(b("local"), approve), evidence=EVIDENCE_LOCKS)
    c("rec-approve-optional", "APPROVE with an Optional finding: recorded in the same transaction", RECORD,
      repo=with_verdict(b("local"), verdict("APPROVE", ids, role=LOCAL_ROLE, optional=["a note for later"])))
    c("rec-approve-auto-model", "APPROVE under an automatic gate with the model line: the audit names it", RECORD,
      repo=with_verdict(b("local-auto"), verdict("APPROVE", ids_auto, role=LOCAL_ROLE,
                                                 model="anthropic/claude-opus-5-5")))
    c("rec-approve-auto-no-model", "APPROVE under an automatic gate without the line", RECORD,
      repo=with_verdict(b("local-auto"), verdict("APPROVE", ids_auto, role=LOCAL_ROLE)))
    c("rec-approve-second-round", "a second local round: the counter plus one", RECORD,
      repo=with_verdict(edit_item(b("local"), lambda w: w["review_round_counts"]["implementation"].update(local=2)),
                        approve))
    c("rec-revise", "REVISE: APPLYING_REVIEW_FEEDBACK, committed alone", RECORD,
      repo=with_verdict(b("local"), revise))
    c("rec-revise-attribution", "REVISE with attribution lines: their own paragraph before the trailer",
      RECORD + ATTRIBUTION, repo=with_verdict(b("local"), revise))
    c("rec-revise-important", "REVISE naming an Important finding only", RECORD + ["--work-item", "wi"],
      repo=with_verdict(b("local"), verdict("REVISE", ids, role=LOCAL_ROLE, important=["a weak test"])))
    c("rec-revise-commit-refused", "REVISE, the commit refused by a hook: the write stays published, as frozen "
      "(row 25: apply-begin commits it)", RECORD, repo=with_verdict(b("local"), revise), hook=True)
    r = with_verdict(b("local"), revise)
    put(r, "README.md", working(r, "README.md") + "staged\n", "staged")
    c("rec-revise-index-dirty", "REVISE with another path staged: DirtyIndexBeforeStagingError after the write",
      RECORD, repo=r)
    c("rec-block", "BLOCK: the verdict stored, the state a true no-op", RECORD,
      repo=with_verdict(b("local"), verdict("BLOCK", ids, role=LOCAL_ROLE, blocking=["unsafe"])))
    c("rec-malformed", "a REVISE naming no Blocking or Important finding: MalformedVerdictError, nothing written",
      RECORD, repo=with_verdict(b("local"), verdict("REVISE", ids, role=LOCAL_ROLE)))
    c("rec-wrong-phase", "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW: WrongPhaseForImplementationReviewStageError",
      RECORD, repo=with_verdict(b("manual"), approve))
    c("rec-wrong-version", "a 2.1 item: WrongGoverningVersionForImplementationReviewStageError", RECORD,
      repo=with_verdict(edit_item(b("local"), lambda w: w.update(governing_workflow_version="2.1")), approve))
    c("rec-rejected", "REJECTED: refused before anything is written", RECORD,
      repo=rejected(with_verdict(b("local"), approve)))
    c("rec-head-moved", "a state-only commit after the generation: refused", RECORD,
      repo=with_verdict(state_commit(b("local")), approve))
    r = with_feedback(with_verdict(b("local"), approve), verdict("APPROVE", ids, work_item="other"))
    c("rec-owned-by-other", "another item's feedback in the scoped directory: refused, no phase change", RECORD,
      repo=edit_state(r, other_item))
    c("rec-bundle-unverified", "no manifest: ImplementationReviewBundleUnverifiedError, nothing written", RECORD,
      repo=remove_manifest(with_verdict(b("local"), approve)))
    c("rec-revise-not-committable", "a REVISE beside an uncommitted field outside the entry's set: "
      "ReviewStageWriteNotCommittableError after the write (the write stays published)", RECORD,
      repo=edit_item(with_verdict(b("local"), revise), lambda w: w.update(functional_review_round=7)))
    # the frozen order: the guards and the bundle before the verdict is read
    c("rec-phase-before-verdict", "a wrong phase and no verdict file: the phase refusal, not the file error",
      RECORD, repo=b("manual"))
    c("rec-bundle-before-verdict", "a moved HEAD and no verdict file: the bundle refusal, not the file error",
      RECORD, repo=state_commit(b("local")))


# --------------------------------------------------------------------------------- ingest


def ingest_cases(g):
    c, b = g.case, g.base
    ids = g.ids(edit_item(b("manual"), lambda w: w.update(phase="AWAITING_LOCAL_IMPLEMENTATION_REVIEW")))
    ids_auto = g.ids(edit_item(b("manual-auto"), lambda w: w.update(phase="AWAITING_LOCAL_IMPLEMENTATION_REVIEW")))
    approve = verdict("APPROVE", ids, role=MANUAL_ROLE)
    revise = verdict("REVISE", ids, role=MANUAL_ROLE, blocking=["an unchecked error path"])
    c("ing-approve", "APPROVE: the manual ledger entry, AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW, left uncommitted",
      INGEST, repo=with_feedback(b("manual"), approve), evidence=EVIDENCE_LOCKS)
    c("ing-revise", "REVISE: APPLYING_REVIEW_FEEDBACK, committed alone (the local APPROVE rides in)", INGEST,
      repo=with_feedback(b("manual"), revise))
    c("ing-revise-attribution", "REVISE with attribution lines", INGEST + ATTRIBUTION,
      repo=with_feedback(b("manual"), revise))
    c("ing-revise-commit-refused", "REVISE, the commit refused: the write stays published, as frozen", INGEST,
      repo=with_feedback(b("manual"), revise), hook=True)
    c("ing-block", "BLOCK: nothing written", INGEST,
      repo=with_feedback(b("manual"), verdict("BLOCK", ids, role=MANUAL_ROLE, blocking=["unsafe"])))
    c("ing-verdict-file", "--verdict-file instead of the pasted file", INGEST + ["--verdict-file", VERDICT],
      repo=with_verdict(b("manual"), approve))
    c("ing-run-ref", "a reporter's --run-ref belongs to the protocol's record-external-result: the command "
      "port takes none (invalid_request)", INGEST + ["--run-ref", "session:external run-7"],
      repo=with_feedback(b("manual"), approve))
    c("ing-omitted-22", "--two-stage-only omitted on a 2.2 item: the frozen command passes True, so the same "
      "ingest, run_ref session:local and the resolved paste path", INGEST_BASE,
      repo=with_feedback(b("manual"), approve))
    c("ing-omitted-v1", "--two-stage-only omitted on a \"1\" item: WrongGoverningVersionForImplementationReview"
      "StageError, as with the flag explicit", INGEST_BASE,
      repo=with_feedback(b("v1"), verdict("APPROVE", g.ids(b("v1")), role=MANUAL_ROLE)))
    c("ing-omitted-v21", "--two-stage-only omitted on a 2.1 item: refused the same way", INGEST_BASE,
      repo=with_feedback(b("v21"), verdict("APPROVE", g.ids(b("v21")), role=MANUAL_ROLE)))
    c("ing-false-22", "an explicit --two-stage-only false on a 2.2 item: not the frozen command's call "
      "(invalid_request)", INGEST_BASE + ["--two-stage-only", "false"], repo=with_feedback(b("manual"), approve))
    c("ing-false-v1", "an explicit --two-stage-only false on a \"1\" item: invalid_request, never the "
      "feedback-only row", INGEST_BASE + ["--two-stage-only", "false"],
      repo=with_feedback(b("v1"), verdict("APPROVE", g.ids(b("v1")), role=MANUAL_ROLE)))
    c("ing-verdict-file-run-ref", "--verdict-file does not change the run reference: session:local and the "
      "resolved paste path", INGEST_BASE + ["--verdict-file", VERDICT], repo=with_verdict(b("manual"), approve))
    c("ing-auto-distinct", "an automatic gate, a distinct reviewer model: admitted", INGEST,
      repo=with_feedback(b("manual-auto"), verdict("APPROVE", ids_auto, role=MANUAL_ROLE, model="openai/gpt-6.1")))
    c("ing-auto-no-model", "an automatic gate, an APPROVE stating no Reviewer model line: "
      "DistinctReviewerModelsRequiredError before any write", INGEST,
      repo=with_feedback(b("manual-auto"), verdict("APPROVE", ids_auto, role=MANUAL_ROLE)))
    c("ing-auto-same-family", "an automatic gate, the local reviewer's model: DistinctReviewerModelsRequiredError",
      INGEST, repo=with_feedback(b("manual-auto"), verdict("APPROVE", ids_auto, role=MANUAL_ROLE,
                                                             model="anthropic/claude-opus-5-5")))
    r = b("manual")
    remove(r, A.feedback_path(r))
    c("ing-missing", "no pasted feedback: FeedbackMissing naming the resolved path", INGEST, repo=r)
    c("ing-wrong-role", "the local role's header: refused", INGEST,
      repo=with_feedback(b("manual"), verdict("APPROVE", ids, role=LOCAL_ROLE)))
    c("ing-stale-content", "another review_content_id: refused", INGEST,
      repo=with_feedback(b("manual"), verdict("APPROVE", ids, role=MANUAL_ROLE, content_id="a" * 64)))
    c("ing-wrong-phase", "AWAITING_LOCAL_IMPLEMENTATION_REVIEW: refused", INGEST,
      repo=with_feedback(b("local"), verdict("APPROVE", g.ids(b("local")), role=MANUAL_ROLE)))
    c("ing-v1", "a \"1\" item with --two-stage-only true: refused", INGEST,
      repo=with_feedback(b("v1"), verdict("APPROVE", g.ids(b("v1")), role=MANUAL_ROLE)))
    # the refusals at the step boundary, each before any publication
    c("ing-header-no-role", "no Reviewer role line: refused before anything is written", INGEST,
      repo=with_feedback(b("manual"), verdict("APPROVE", ids, role=None)))
    c("ing-header-no-content-id", "no Reviewed review_content_id line: refused", INGEST,
      repo=with_feedback(b("manual"), verdict("APPROVE", ids, role=MANUAL_ROLE).replace(
          "Reviewed review_content_id: " + ids["review_content_id"] + "\n", "")))
    c("ing-malformed-revise", "a REVISE naming no Blocking or Important finding: MalformedVerdictError", INGEST,
      repo=with_feedback(b("manual"), verdict("REVISE", ids, role=MANUAL_ROLE)))
    c("ing-foreign-work-item", "a verdict naming another work item: refused", INGEST,
      repo=with_feedback(b("manual"), verdict("APPROVE", ids, role=MANUAL_ROLE, work_item="other")))
    r = with_feedback(b("manual"), approve)
    put(r, ".ai-review/wi/feedback/REVIEW_FEEDBACK.md", verdict("APPROVE", ids, role=MANUAL_ROLE, work_item="other"),
        "untracked")
    c("ing-foreign-owner", "the scoped directory's feedback names another work item: FeedbackOwnedByOtherWorkItemError",
      INGEST + ["--verdict-file", VERDICT], repo=edit_state(with_verdict(r, approve), other_item))
    c("ing-no-local-approve", "no current LOCAL_MODEL_IMPLEMENTATION_REVIEW APPROVE in the ledger: refused",
      INGEST, repo=with_feedback(edit_item(b("manual"), lambda w: w["implementation_review_stages"].clear()
                                           if "implementation_review_stages" in w else None), approve))
    c("ing-duplicate-manual", "the manual stage already recorded at the manual phase: refused", INGEST,
      repo=with_feedback(edit_item(b("external"), lambda w: w.update(phase="AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW")),
                         verdict("APPROVE", g.ids(b("external")), role=MANUAL_ROLE)))
    r = b("manual")
    remove(r, ".ai-review/wi/current/MANIFEST.md")
    c("ing-bundle-unverified", "no manifest: ImplementationReviewBundleUnverifiedError, nothing written", INGEST,
      repo=with_feedback(r, approve))
    c("ing-bundle-stale", "a state-only commit after the generation: refused", INGEST,
      repo=with_feedback(state_commit(b("manual")), approve))
    c("ing-bundle-rejected", "REJECTED: refused before anything is written", INGEST,
      repo=rejected(with_feedback(b("manual"), approve)))
    r = with_feedback(b("manual"), revise)
    put(r, "README.md", working(r, "README.md") + "staged\n", "staged")
    c("ing-revise-index-dirty", "a REVISE with another path staged: DirtyIndexBeforeStagingError after the write",
      INGEST, repo=r)
    c("ing-revise-not-committable", "a REVISE beside an uncommitted field outside the entry's set: "
      "ReviewStageWriteNotCommittableError after the write", INGEST,
      repo=edit_item(with_feedback(b("manual"), revise), lambda w: w.update(functional_review_round=7)))


# --------------------------------------------------------------------------------- apply-begin


def apply_cases(g):
    c, b = g.case, g.base
    ids_v1 = g.ids(b("v1"))
    ids_manual = g.ids(edit_item(b("manual"), lambda w: w.update(phase="AWAITING_LOCAL_IMPLEMENTATION_REVIEW")))
    c("ab-22-revise-pending", "2.2 at APPLYING_REVIEW_FEEDBACK with the local REVISE uncommitted: the entry skipped, "
      "the content binding, the REVISE committed (row 25)", APPLY + ATTRIBUTION, repo=b("applying"),
      evidence=EVIDENCE_LOCKS)
    c("ab-22-revise-again", "the same, run twice: the second finds the write committed (nothing to commit)", APPLY,
      repo=b("applying"), pre=run_py(APPLY, work_item="w['phase'] == 'APPLYING_REVIEW_FEEDBACK'", staged=False))
    c("ab-v1-revise", "a \"1\" REVISE: the entry written and committed alone, the bundle binding", APPLY,
      repo=b("v1-revise"))
    c("ab-21-revise", "a 2.1 REVISE bound to the current bundle", APPLY + ["--work-item", "wi"],
      repo=with_feedback(b("v21"), verdict("REVISE", g.ids(b("v21")), role=None, blocking=["a missing test"])))
    c("ab-21-other-bundle", "the 2.1 fixture's REVISE names an earlier bundle: FeedbackBundleMismatchError after "
      "the entry write (row 26)", APPLY, repo=b("v21"))
    c("ab-v1-block", "a \"1\" BLOCK: the entry committed, then the pin committed alone", APPLY + ATTRIBUTION,
      repo=b("v1-block"), evidence=EVIDENCE2)
    c("ab-v1-block-again", "the BLOCK pin already committed: idempotent, no new commit", APPLY, repo=b("v1-block"),
      pre=run_py(APPLY, work_item="w['technical_review_block_pins']", staged=False), evidence=EVIDENCE2)
    c("ab-terminal", "a completed item: TerminalWorkItem, nothing written", APPLY + ["--work-item", "wi"],
      repo=b("complete"))
    c("ab-version-unknown", "an unknown governing version: refused before the entry", APPLY,
      repo=edit_item(b("v1-revise"), lambda w: w.update(governing_workflow_version="3")))
    c("ab-wrong-phase", "AWAITING_LOCAL_IMPLEMENTATION_REVIEW: IllegalApplyingReviewFeedbackEntryPhaseError", APPLY,
      repo=b("local"))
    r = b("v1-revise")
    remove(r, A.feedback_path(r))
    c("ab-feedback-missing", "no feedback: refused after the entry write (state_changed true, row 26)", APPLY,
      repo=r)
    r = with_feedback(b("v1-revise"), verdict("REVISE", dict(ids_v1, bundle_id="f" * 64), role=None,
                                                blocking=["x"]))
    c("ab-binding-mismatch", "feedback for another bundle: FeedbackBundleMismatchError after the entry write", APPLY,
      repo=r)
    c("ab-binding-mismatch-again", "re-entry after the binding refusal: the entry skipped, refused again", APPLY,
      repo=copy.deepcopy(r),
      pre=run_py(APPLY, expect=3, work_item="w['phase'] == 'APPLYING_REVIEW_FEEDBACK'"))
    c("ab-rejected", "REJECTED: refused after the entry write", APPLY, repo=rejected(b("v1-revise")))
    r = b("v1-revise")
    put(r, "README.md", working(r, "README.md") + "staged\n", "staged")
    c("ab-index-dirty", "another path staged: commit-pending's DirtyIndexBeforeStagingError", APPLY, repo=r)
    c("ab-entry-commit-refused", "the entry commit refused: left published, as frozen (row 26)", APPLY,
      repo=b("v1-revise"), hook=True)
    c("ab-residue-pin", "approve-review's uncommitted pin beside the entry: commit-pending refuses the pin field",
      APPLY, repo=b("v1-block"), pre=run_py(PIN_AR, work_item="w['technical_review_block_pins']"))
    # OQ2, row 27: the pin's own commit
    c("ab-pin-commit-refused", "the pin's commit refused: Python leaves the pin published and staged, Rust "
      "restores it (the entry commit stays)", APPLY, repo=b("v1-block"), pre=gitw(PIN_COMMIT, REFUSE),
      evidence=EVIDENCE2, defect=RESTORE)
    c("ab-pin-pending-staged", "a pin published and staged by a run whose commit failed: Python finds it "
      "idempotent and commits nothing, Rust commits it as it is", APPLY, repo=b("v1-block"),
      pre=refused_once(PIN_COMMIT, APPLY), evidence=EVIDENCE2, defect=PENDING_PIN)
    c("ab-pin-pending-unstaged", "the same, not staged (the process stopped before its staging)", APPLY,
      repo=b("v1-block"), pre=refused_once(PIN_COMMIT, APPLY, unstage=True), evidence=EVIDENCE2,
      defect=PENDING_PIN)
    c("ab-pin-pending-staged-refused", "the recovered pin's commit refused again (staged): Python finds the pin "
      "idempotent and commits nothing, Rust restores the state file and its index entry as they stood",
      APPLY, repo=b("v1-block"), pre=refused_once(PIN_COMMIT, APPLY) + REHASH + gitw(PIN_COMMIT, REFUSE),
      evidence=EVIDENCE2, defect=RESTORE)
    c("ab-pin-pending-unstaged-refused", "the same, not staged: Rust leaves the pin published and unstaged",
      APPLY, repo=b("v1-block"), pre=refused_once(PIN_COMMIT, APPLY, unstage=True) + REHASH + gitw(PIN_COMMIT, REFUSE),
      evidence=EVIDENCE2, defect=RESTORE)

    other_pin = ("{PYTHON} -c " + shlex.quote(
        "import json;p=%r;s=json.load(open(p));"
        "s['work_items']['wi']['technical_review_block_pins'][-1]['review_content_id']='a'*64;"
        "open(p,'w').write(json.dumps(s,indent=2,ensure_ascii=False)+chr(10))" % WSJ) + " && ")
    c("ab-pin-pending-not-own", "a pending pin naming another content id is not this call's write: both find "
      "the bundle pinned and commit nothing", APPLY, repo=b("v1-block"),
      pre=refused_once(PIN_COMMIT, APPLY) + other_pin, evidence=EVIDENCE2)
    c("ab-pin-pending-other-staged", "a pending pin with another path staged: not verified as the pin alone, so "
      "both find the bundle pinned and commit nothing", APPLY, repo=b("v1-block"),
      pre=refused_once(PIN_COMMIT, APPLY) + "echo staged >> README.md && git add README.md && ",
      evidence=EVIDENCE2)
    # the binding's refusals after the entry write (rows 26), each branch of the frozen helper
    c("ab-binding-missing-field", "feedback with no Reviewed bundle ID: MissingFeedbackBindingFieldError, the "
      "binding in the evidence", APPLY,
      repo=with_feedback(b("v1-revise"), verdict("REVISE", dict(ids_v1, bundle_id=None), role=None, blocking=["x"])))
    c("ab-binding-base-commit-missing", "an item with no base_commit: the frozen binding's KeyError stays a "
      "raised error (internal_error), the entry write published", APPLY,
      repo=edit_item(b("v1-revise"), lambda w: w.pop("base_commit")))
    c("ab-binding-bundle-file-missing", "the bundle's MANIFEST.md absent on the bundle-bound path: the binding "
      "refusal after the entry write", APPLY, repo=remove_manifest(b("v1-revise")))
    applying = working(b("applying"), FEEDBACK)
    c("ab-content-mismatch", "a 2.2 REVISE stating another review_content_id: FeedbackContentMismatchError on the "
      "content-bound path", APPLY, repo=with_feedback(b("applying"), re.sub(
          r"(Reviewed review_content_id: )\w+", r"\g<1>" + "a" * 64, applying)))
    c("ab-content-manifest-mismatch", "the reviewed bundle's manifest names another work item: "
      "ReviewBundleManifestMismatchError on the content-bound path", APPLY,
      repo=edit_manifest(b("applying"), lambda t: t.replace("wi", "zz")))
    # the pending write left by a failed manual REVISE commit (row 25)
    manual_revise = verdict("REVISE", ids_manual, role=MANUAL_ROLE, blocking=["an unchecked error path"])
    left = A.derive(with_feedback(b("manual"), manual_revise), ["--now", NOW] + INGEST, g.scratch)
    c("ab-manual-revise-pending", "a manual REVISE whose commit failed, then apply-begin: the pending write "
      "committed alone (row 25), the entry skipped", APPLY + ATTRIBUTION, repo=left, evidence=EVIDENCE_LOCKS)


# --------------------------------------------------------------------------------- pin-block


def pin_cases(g):
    c, b = g.case, g.base
    c("pin-ar", "approve-review: the pin recorded, left uncommitted (as frozen)", PIN_AR, repo=b("v1-block"),
      evidence=EVIDENCE_LOCKS)
    c("pin-ar-again", "approve-review twice: already pinned", PIN_AR, repo=b("v1-block"),
      pre=run_py(PIN_AR, work_item="w['technical_review_block_pins']"))
    c("pin-ar-not-block", "an APPROVE feedback: nothing to pin, nothing written", PIN_AR, repo=b("v1"))
    r = b("v1-block")
    remove(r, A.feedback_path(r))
    c("pin-ar-feedback-missing", "no feedback: FeedbackMissing", PIN_AR, repo=r)
    c("pin-ar-version-unknown", "an unknown governing version: refused", PIN_AR,
      repo=edit_item(b("v1-block"), lambda w: w.update(governing_workflow_version="3")))
    c("pin-ar-22", "a 2.2 item at its terminal phase with a BLOCK feedback", PIN_AR + ["--work-item", "wi"],
      repo=set_status(b("external"), "BLOCK"))
    c("pin-ar-no-manifest", "no MANIFEST.md: the bundle id cannot be recomputed, nothing written", PIN_AR,
      repo=remove_manifest(b("v1-block")))


# ---------------------------------------------------------------------------------- approve


def approve_cases(g):
    c, b, s = g.case, g.base, g.scratch
    c("ga-v1", "a \"1\" item, APPROVE for this bundle: EXTERNAL_APPROVE, one commit, both validators", APPROVE,
      repo=b("v1"), evidence=EVIDENCE_LOCKS)
    c("ga-22", "a 2.2 item with both APPROVEs (human gate)", APPROVE, repo=b("external"))
    c("ga-22-auto", "a 2.2 item under an automatic gate: the user may still approve", APPROVE,
      repo=b("external-auto"))
    c("ga-attribution", "attribution lines: their own paragraph before the trailers", APPROVE + ATTRIBUTION,
      repo=b("v1"))
    c("ga-v1-revise", "a REVISE round: USER_OVERRIDE", APPROVE, repo=b("v1-revise"))
    c("ga-21-revise", "a 2.1 REVISE round: USER_OVERRIDE", APPROVE, repo=b("v21"))
    ids_v1 = g.ids(b("v1"))
    c("ga-other-bundle", "an APPROVE naming another bundle: USER_OVERRIDE", APPROVE,
      repo=with_feedback(b("v1"), verdict("APPROVE", dict(ids_v1, bundle_id="f" * 64), role=None)))
    c("ga-scoped", "another item's residue stays out of the commit (scoped staging)", APPROVE,
      repo=edit_state(b("v1"), other_item))
    c("ga-block-22", "a 2.2 item with a BLOCK feedback: the pin recorded first, then the gate refuses", APPROVE,
      repo=set_status(b("external"), "BLOCK"))
    ids_ns = g.ids(b("v1"))
    c("ga-no-status", "a feedback with no Status line: not REVISE or APPROVE, the gate refuses (review_blocked)",
      APPROVE, repo=with_feedback(b("v1"), verdict("APPROVE", ids_ns, role=None).replace("Status: APPROVE\n", "")))
    c("ga-block", "a BLOCK feedback: the pin recorded first (left uncommitted), then the gate refuses "
      "(review_block_pinned)", APPROVE, repo=b("v1-block"))
    r = b("v1")
    remove(r, A.feedback_path(r))
    c("ga-no-review-round", "no feedback: no_review_round", APPROVE, repo=r)
    c("ga-ledger-stale", "2.2 at the manual phase: the ledger lacks the manual APPROVE", APPROVE, repo=b("manual"))
    c("ga-head-moved", "a commit after the generation: bundle_generation_mismatch", APPROVE,
      repo=state_commit(b("v1")))
    r = b("v1")
    put(r, "impl.txt", working(r, "impl.txt") + "dirty\n")
    c("ga-protected-dirty", "a protected path is dirty", APPROVE, repo=r)
    c("ga-provenance-stale", "reviewed_implementation_head names no ancestor: the verifier's own message", APPROVE,
      repo=edit_item(b("v1"), lambda w: w.update(reviewed_implementation_head="0" * 40)))
    c("ga-rejected", "reachable, then the REJECTED marker refuses", APPROVE, repo=rejected(b("v1")))
    c("ga-version-unknown", "governing_workflow_version \"3\"", APPROVE,
      repo=edit_item(b("v1"), lambda w: w.update(governing_workflow_version="3")))
    for cid, text in (("empty", "   "), ("no-id", "I approve the implementation stage"),
                      ("no-stage", "I approve wi"), ("plan-word", "I approve wi at the plan stage")):
        c("ga-confirm-" + cid, "the user's literal rejected (%s): nothing written" % cid,
          APPROVE[:-1] + [text], repo=b("v1"))
    r = edit_state(b("v1"), other_item)
    edit_state(r, lambda st: None, where="staged")
    c("ga-staging-dirty", "the state already staged and differing from HEAD, another item's residue: scoped "
      "staging refuses (DirtyIndexBeforeStagingError) after the approval is published; Python leaves it "
      "published, Rust restores the file and its index entry", APPROVE, repo=r, defect=RESTORE)
    c("ga-second-validator-refuses", "the commit takes another staged path (a wrapper stages it as git commits): "
      "the first validator passes, the second refuses (PostApprovalManifestMismatchError, exit 4), the commit "
      "stays", APPROVE, repo=b("v1"),
      pre=gitw("commit*", first('echo changed >> impl.txt; "$REAL" add impl.txt')))
    c("ga-validator-refuses", "the commit carries a field outside the approval's set: exit 4, the commit stays",
      APPROVE, repo=edit_item(b("v1"), lambda w: w.update(functional_review_round=7)))
    c("ga-already-committed", "the approval committed, its validators not run: HEAD moved past the generation, "
      "refused (row 9, parity)", APPROVE, repo=b("v1"),
      pre=run_py(APPROVE, work_item="w['technical_approval']", staged=False))
    c("ga-hook-probes-lock", "a pre-commit hook finds the state lock free", APPROVE, repo=b("v1"),
      pre=A.HOOK_PROBE, evidence=EVIDENCE_LOCKS)
    c("ga-commit-landed-nonzero", "git commits and then exits 128: the commit has landed, nothing restored",
      APPROVE, repo=b("v1"), pre=A.GIT_LANDS_THEN_FAILS)
    # OQ2, row 8
    c("ga-commit-refused", "a hook refuses the commit: Python leaves the approval published and staged, Rust "
      "restores it", APPROVE, repo=b("v1"), hook=True, defect=RESTORE)
    hooked = A.derive(b("v1"), ["--now", NOW] + APPROVE, s)
    c("ga-pending-staged", "the approval published and staged by a run whose commit failed: Python writes it "
      "again, Rust commits it as it is", APPROVE, repo=hooked, defect=PENDING_APPROVAL)
    unstaged = copy.deepcopy(hooked)
    put(unstaged, WSJ, working(hooked, WSJ), "unstaged")
    c("ga-pending-unstaged", "the same, not staged", APPROVE, repo=unstaged, defect=PENDING_APPROVAL)
    c("ga-pending-staged-refused", "the recovered approval's commit refused again (staged): Python writes a new "
      "approval, Rust restores the state file and its index entry as they stood", APPROVE, repo=hooked, hook=True,
      defect=RESTORE)
    c("ga-pending-unstaged-refused", "the same, not staged: Rust leaves the pending approval unstaged", APPROVE,
      repo=copy.deepcopy(unstaged), hook=True, defect=RESTORE)
    staged_other = copy.deepcopy(unstaged)
    put(staged_other, "README.md", working(staged_other, "README.md") + "staged\n", "staged")
    c("ga-pending-other-staged", "a pending approval with another path staged: not verified as the approval "
      "alone, so both write it again and commit what is staged", APPROVE, repo=staged_other)
    c("ga-pending-index-unreadable", "a pending approval while git cannot say what is staged: not verified as the "
      "approval alone, both write it again", APPROVE, repo=copy.deepcopy(unstaged),
      pre=gitw("'diff --cached --name-only'", "exit 128"))
    c("ga-pending-other-confirmation", "a published approval recorded with another literal is not this call's: "
      "both write it again", APPROVE[:-1] + ["approve wi implementation now"], repo=copy.deepcopy(unstaged))
    c("ga-pending-revision-not-above", "a published approval whose state_revision is not above HEAD's: both "
      "write it again", APPROVE,
      repo=edit_item(copy.deepcopy(unstaged), lambda w: w.update(state_revision=1)))


def main(argv):
    cases, scratch = Path(argv[0]), Path(argv[1])
    scratch.mkdir(parents=True, exist_ok=True)
    g = Gen(cases, scratch)
    g.base = lambda name: copy.deepcopy(json.loads((cases / BASES[name] / "case.json").read_text("utf-8"))["repo"])
    for fn in (argv_cases, item_cases, verify_cases, context_cases, advisory_cases, record_cases, ingest_cases,
               apply_cases, pin_cases, approve_cases):
        fn(g)
    print(f"{len(g.made)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
