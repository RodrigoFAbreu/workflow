#!/usr/bin/env python3
"""Generate slice A2b-ii's step cases (`a2bii-*`): the plan review and amendment steps (`review
context`, `review record-local`, `review ingest-manual`, `review apply-check`, `amendment request`,
`amendment clear-witness`, `amendment clear-resolution`), run as the Python reference step on one
side and `{RUST_TARGET}/workflow` on the other, on the same repository fixture.

The fixtures are slice P9c's and P9d's lifecycle states (`BASES`), edited per case through slices
A2a's and A2b-i's helpers. The verdicts the review steps record are written from the values the
reference `review context` answers on the fixture (run once in SCRATCH). The amendment witness
lives under the git common directory, outside the fixture's tree: a case that needs one writes it
in its `sh -c` wrapper (`witness_pre`) from bytes the frozen `_witness_template` builds, and a case
that needs a request's own published state runs the Python reference step once in the wrapper
with the refusing hook, on both sides, before the step under test (`PENDING_PRE`).

Usage: gen_cases.py CASES_DIR SCRATCH        (writes CASES_DIR/a2bii-*/case.json)
"""
import base64
import copy
import hashlib
import importlib.util
import json
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
PARITY = HERE.parent.parent
sys.path.insert(0, str(PARITY))

import parity  # noqa: E402


def _load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


A = _load("a2a_gen", HERE.parent / "a2a" / "gen_cases.py")
B = _load("a2b_gen", HERE.parent / "a2b" / "gen_cases.py")

NOW, WSJ, PY, RS, HOOK = A.NOW, A.WSJ, A.PY, A.RS, A.HOOK
EVIDENCE, EVIDENCE_LOCKS, TMP = A.EVIDENCE, A.EVIDENCE_LOCKS, A.TMP
working, put, remove, state, edit_state, add_commit = A.working, A.put, A.remove, A.state, A.edit_state, A.add_commit
edit_item, plan_append, journal, run_python = B.edit_item, B.plan_append, B.journal, B.run_python
FEEDBACK = ".ai-review/wi/feedback/REVIEW_FEEDBACK.md"
CLAIMS = ".git/ai-workflow/checkpoint-claims"
#: The evidence of an amendment case: the commit, the index and the work item's witness. The
#: lifecycle's messages and the witness name this worktree's absolute path: the wrapper writes it as
#: `<CWD>` on both sides (a divergence case's Rust side may not name it at all, so a normalizer
#: declared for the Python side would be stale on the other).
SED_CWD = 'sed "s#$PWD#<CWD>#g"'
EVIDENCE_WITNESS = (
    '"$@" > .git/a2bii-out 2> .git/a2bii-err; s=$?; ' + SED_CWD + ' .git/a2bii-out; ' + SED_CWD
    + ' .git/a2bii-err >&2; rm -f .git/a2bii-out .git/a2bii-err; { git rev-parse HEAD; '
    'git log -1 --format="%T%n%B"; git status --porcelain=v1 --untracked-files=no; cat ' + CLAIMS
    + '/*.amendment.json 2>/dev/null | ' + SED_CWD + '; } > .a2a-git 2>&1; exit $s')
#: The same, listing the lock files the step left beside the state file.
EVIDENCE_WITNESS_LOCKS = EVIDENCE_WITNESS.replace(
    "; } > .a2a-git", "; ls .ai-review/runtime 2>&1; } > .a2a-git")
TMP_FILE = [{"name": "tmp-paths", "where": "file:.a2a-git:re:.*"}]
OQ2_RESTORE = "DIV-OQ2-RESTORE-ON-FAILED-COMMIT"
OQ2_PENDING = "DIV-OQ2-PENDING-AMENDMENT-REQUEST"

#: The lifecycle states the cases start from: name -> the committed case whose `repo` it is.
BASES = {
    "bound": "protocol-p9c-h22-s02-r1-next",            # 2.2 AWAITING_LOCAL_PLAN_REVIEW, human gates
    "bound-auto": "protocol-p9d-auto-s02-r1-next",      # the same, automatic gates (distinct models)
    "revising": "protocol-p9c-h22-s05-r12-next",        # 2.2 REVISING_PLAN after a local REVISE
    "revising-21": "protocol-p9d-routeplan-s00-rnone-next",  # 2.1 REVISING_PLAN
    "manual": "protocol-p9c-h22-s11-r12-next",          # 2.2 AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW, round 2
    "manual-auto": "protocol-p9d-auto-s05-r12-next",    # the same, automatic gates
    "manual-21": "protocol-p9d-routeplan-s04-r8-next",  # 2.1 AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW
    "v1": "protocol-p9c-v1plan-s05-r18-next",           # "1" at AWAITING_EXTERNAL_PLAN_REVIEW
    "impl": "protocol-p9c-h22-s22-r15-next",            # 2.2 IMPLEMENTING, plan approved
    "impl-auto": "protocol-p9d-auto-s11-r14a-next",     # the same, automatic gates
    "self-review": "protocol-p9c-h22-s28-r23-next",     # 2.2 SELF_REVIEWING_IMPLEMENTATION
    "impl-v1": "protocol-p9c-v1plan-s06-r20-next",      # "1" IMPLEMENTING
    "complete": "protocol-p9c-h22-s55-r39-next",        # MILESTONE_COMPLETE
}

CONTEXT = ["review", "context", "--stage", "plan"]
#: The verdict file the review steps read: under `.ai-review/`, which the plan stage never
#: classifies (a file elsewhere is an unclassified path to the content id).
VERDICT = ".ai-review/verdict.md"
RECORD = ["review", "record-local", "--stage", "plan", "--verdict-file", VERDICT]
INGEST = ["review", "ingest-manual", "--stage", "plan", "--two-stage-only", "true"]
APPLY = ["review", "apply-check", "--stage", "plan"]
CONFIRM = "I request the amendment of wi"
REQUEST = ["amendment", "request", "--work-item", "wi", "--confirmation", CONFIRM, "--reason",
           "the second checkpoint needs a new design"]
CLEAR_W = ["amendment", "clear-witness", "--work-item", "wi", "--authorization"]
CLEAR_R = ["amendment", "clear-resolution", "--work-item", "wi", "--authorization"]


def frozen_ws():
    return B.frozen_ws()


def verdict(status, ids, *, role="LOCAL_MODEL_PLAN_REVIEW", model=None, work_item="wi", blocking=None,
            important=None, optional=None, scope=None, round_=None, content_id=None, extra_header=""):
    """A verdict in REVIEW_PROTOCOL.md's shape, its binding fields from `ids` (a `review context`
    envelope or a dict with the same keys)."""
    lines = ["# Review Decision", "", f"Status: {status}", ""]
    if role is not None:
        lines.append(f"Reviewer role: {role}")
    if model is not None:
        lines.append(f"Reviewer model: {model}")
    if ids.get("bundle_id") is not None:
        lines.append(f"Reviewed bundle ID: {ids['bundle_id']}")
    lines.append(f"Reviewed base commit: {ids['base_commit']}")
    if work_item is not None:
        lines.append(f"Work item: {work_item}")
    lines.append(f"Reviewed review_content_id: {content_id or ids['review_content_id']}")
    if round_ is not None:
        lines.append(f"Round: {round_}")
    if scope is not None:
        lines.append(f"Review scope: {scope}")
    if extra_header:
        lines.append(extra_header)
    lines += ["", "## Blocking findings", ""]
    lines += [f"- {f}" for f in blocking] if blocking else ["None."]
    lines += ["", "## Important findings", ""]
    lines += [f"- {f}" for f in important] if important else ["None."]
    lines += ["", "## Optional findings", ""]
    lines += [f"- {f}" for f in optional] if optional else ["None."]
    return "\n".join(lines) + "\n"


def witness_bytes(wi, **fields):
    """A witness the frozen template builds, serialised as `_publish_amendment_witness` writes it."""
    ws = frozen_ws()
    return (json.dumps(ws._witness_template(wi, **fields), indent=2, sort_keys=True) + "\n").encode("utf-8")


def none_witness(wi="wi"):
    return json.loads(witness_bytes(wi, amendment_seq=0, status="NONE"))


GONE = "/nonexistent/requester"


def open_witness(wi="wi", seq=1, digest="0" * 64):
    """An OPEN witness whose requester worktree no longer exists: undecidable, so the literal."""
    return witness_bytes(wi, amendment_seq=seq, status="OPEN", request_projection_sha256=digest,
                         requester_worktree_root=GONE, requester_worktree_git_dir=GONE + "/.git",
                         requester_branch="master", requested_at="t-request", previous=none_witness(wi))


def resolving_witness(wi="wi"):
    opened = json.loads(open_witness(wi))
    reservation = {"journal_owner_token": "0" * 32, "resolver_worktree_root": GONE + "-resolver",
                   "resolver_worktree_git_dir": GONE + "-resolver/.git", "resolver_branch": "master",
                   "pre_procedure_head": "0" * 40, "approved_review_content_id": "a" * 64,
                   "resolution_projection_sha256": "b" * 64, "reserved_at": "t-reserve"}
    return witness_bytes(wi, amendment_seq=1, status="RESOLVING", request_projection_sha256="0" * 64,
                         requester_worktree_root=GONE, requester_worktree_git_dir=GONE + "/.git",
                         requester_branch="master", requested_at="t-request", resolution_reservation=reservation,
                         previous=opened)


def resolved_witness(wi="wi", digest="c" * 64):
    return witness_bytes(wi, amendment_seq=1, status="RESOLVED", request_projection_sha256="0" * 64,
                         resolution_projection_sha256=digest, resolved_commit="0" * 40, previous=none_witness(wi))


def witness_pre(data, wi="wi"):
    """The wrapper prefix writing `data` as `wi`'s amendment witness."""
    token = hashlib.sha256(wi.encode()).hexdigest()
    b64 = base64.b64encode(data).decode("ascii")
    return (f"mkdir -p {CLAIMS} && printf %s {b64} | base64 -d > {CLAIMS}/{token}.amendment.json && ")


def literal(kind, data, wi="wi"):
    return f"clear amendment {kind} {wi} {hashlib.sha256(data).hexdigest()}"


#: The wrapper prefix leaving a published, uncommitted amendment request of the Python reference
#: step (its commit refused by the hook), on both sides, before the step under test.
def pending_pre(reason="the second checkpoint needs a new design", unstage=False):
    quoted = " ".join("'" + a + "'" for a in ["--now", NOW] + REQUEST[:-1] + [reason])
    run = "{PYTHON} {PARITY}/tools/steps/step.py " + quoted + " > /dev/null 2>&1; "
    pre = HOOK + run + "rm -f .git/hooks/pre-commit && "
    if unstage:
        pre += "git restore --staged -- " + WSJ + " && "
    return pre


class Gen(A.Gen):
    def case(self, cid, description, argv, repo=None, hook=False, now=True, defect=None, normalize=(),
             pre="", evidence=None):
        cid = "a2bii-" + cid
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

    def observe(self, repo, argv):
        """The `tmp-paths` uses a repository case needs: one per place (stdout, stderr, the
        `.a2a-git` evidence) where a run of the Python side in SCRATCH writes its own work path."""
        work = self.scratch / "observe"
        if work.exists():
            shutil.rmtree(work)
        home, cwd = work / "home", work / "cwd"
        home.mkdir(parents=True)
        cwd.mkdir()
        (home / "empty-gitconfig").write_bytes(b"")

        class C:
            env = {}
        env = parity.hermetic_env(C, home, {"GIT_CEILING_DIRECTORIES": str(work)})
        parity.build_repo("observe", parity.parse_repo("observe", repo), cwd, env)
        done = subprocess.run([parity.expand(a) for a in argv], cwd=cwd, env=env, capture_output=True,
                              check=False)
        needle = str(work).encode()
        evidence = (cwd / ".a2a-git").read_bytes() if (cwd / ".a2a-git").exists() else b""
        shutil.rmtree(work)
        uses = []
        if needle in done.stdout:
            uses.append({"name": "tmp-paths", "where": "stdout:re:.*"})
        if needle in done.stderr:
            uses.append({"name": "tmp-paths", "where": "stderr:re:.*"})
        if needle in evidence:
            uses += TMP_FILE
        return uses

    def bundle_id(self, repo, rel=".ai-review/wi/current"):
        """The frozen `compute_bundle_id` of `repo`'s bundle, built in SCRATCH."""
        work = self.scratch / "bundle"
        if work.exists():
            shutil.rmtree(work)
        home, cwd = work / "home", work / "cwd"
        home.mkdir(parents=True)
        cwd.mkdir()
        (home / "empty-gitconfig").write_bytes(b"")

        class C:
            env = {}
        env = parity.hermetic_env(C, home, {"GIT_CEILING_DIRECTORIES": str(work)})
        parity.build_repo("bundle", parity.parse_repo("bundle", repo), cwd, env)
        frozen_ws()
        import workflow_fingerprint
        bundle_id, _ = workflow_fingerprint.compute_bundle_id(cwd / rel)
        shutil.rmtree(work)
        return bundle_id

    def ids(self, repo):
        """The binding values `review context` answers on `repo` (an item made ready if needed)."""
        envelope = run_python(repo, ["--now", NOW] + CONTEXT, self.scratch)
        assert envelope["ok"], envelope
        return envelope


def real_journal(repo, work_item_id):
    """An open journal whose base commit is the item's, so the takeover evidence classifies it."""
    fields = json.loads(journal(work_item_id))
    fields["base_commit"] = state(repo)["work_items"]["wi"]["base_commit"]
    return json.dumps(fields, indent=2) + "\n"


def installed(repo):
    """A committed installation record of a current release: this worktree does not lag."""
    return add_commit(repo, ".workflow-manager/installation.json", '{"workflow_version": "2.29.22"}\n',
                      "the installation record\n")


def ready(repo):
    """The manual fixture taken back to AWAITING_LOCAL_PLAN_REVIEW: a second local round, the bound
    record kept, the prior feedback and CHANGES_SINCE_REVIEW.md on disk."""
    return edit_item(repo, lambda w: w.update(phase="AWAITING_LOCAL_PLAN_REVIEW"))


def with_verdict(repo, text, path=VERDICT):
    put(repo, path, text, "untracked")
    return repo


def with_feedback(repo, text):
    put(repo, FEEDBACK, text, "untracked")
    return repo


# ------------------------------------------------------------------------------------- argv


def argv_cases(g):
    c, b = g.case, g.base
    c("argv-context-stage-missing", "review context needs --stage", ["review", "context"])
    c("argv-context-stage-implementation", "the implementation stage is admitted since slice A2d: the call parses and stops at the repository root",
      ["review", "context", "--stage", "implementation"])
    c("argv-record-verdict-missing", "review record-local needs --verdict-file", ["review", "record-local",
                                                                                 "--stage", "plan"])
    c("argv-record-verdict-absent", "a --verdict-file that names no file: invalid_request",
      ["review", "record-local", "--stage", "plan", "--verdict-file", "none.md"], repo=b("bound"),
      evidence=EVIDENCE_LOCKS)
    c("argv-ingest-two-stage-word", "--two-stage-only admits true and false only",
      ["review", "ingest-manual", "--stage", "plan", "--two-stage-only", "yes"])
    c("argv-apply-verdict-file", "review apply-check reads the feedback file: --verdict-file is unknown",
      APPLY + ["--verdict-file", "v.md"])
    c("argv-request-work-item-missing", "amendment request is user-only: --work-item is required",
      ["amendment", "request", "--confirmation", CONFIRM, "--reason", "r"])
    c("argv-request-confirmation-missing", "amendment request needs the user's literal",
      ["amendment", "request", "--work-item", "wi", "--reason", "r"])
    c("argv-request-reason-missing", "amendment request needs a reason",
      ["amendment", "request", "--work-item", "wi", "--confirmation", CONFIRM])
    c("argv-request-attribution", "an --attribution that is not one 'Key: value' line",
      REQUEST + ["--attribution", "Co-Authored-By X"])
    c("argv-clear-witness-authorization-missing", "clear-witness needs the user's literal",
      ["amendment", "clear-witness", "--work-item", "wi"])
    c("argv-clear-resolution-work-item-missing", "clear-resolution needs --work-item",
      ["amendment", "clear-resolution", "--authorization", "x"])
    c("argv-record-attribution", "no plan review step commits: --attribution is unknown",
      RECORD + ["--attribution", "Co-Authored-By: A <a@x>"])


# ------------------------------------------------------------------------------------ items


def item_cases(g):
    c, b = g.case, g.base
    c("item-context-unknown", "--work-item names no work item", CONTEXT + ["--work-item", "nope"], repo=b("bound"))
    c("item-context-required", "no --work-item and no active work item", CONTEXT, repo=b("complete"))
    c("item-request-unknown", "amendment request for an id that is not a work item", REQUEST[:3] + ["nope"]
      + REQUEST[4:], repo=b("impl"))
    c("item-clear-unknown", "clear-witness for an id that is not a work item", CLEAR_W[:3] + ["nope", "--authorization", "x"],
      repo=b("impl"))


# ---------------------------------------------------------------------------------- context


def context_cases(g):
    c, b = g.case, g.base
    c("ctx-bound", "a bound round 1 under a human gate: the ids, no reviewer model, round 1", CONTEXT,
      repo=b("bound"), evidence=EVIDENCE_LOCKS)
    c("ctx-bound-auto", "an automatic plan gate requiring distinct models: requires_distinct", CONTEXT +
      ["--work-item", "wi"], repo=b("bound-auto"))
    c("ctx-second-round", "a second local round: the counter plus one, the prior feedback and "
      "CHANGES_SINCE_REVIEW.md present", CONTEXT, repo=ready(b("manual")))
    c("ctx-counter-null", "a stage the counter does not keep: round 1", CONTEXT,
      repo=edit_item(ready(b("manual")), lambda w: w["review_round_counts"].update(plan=None)))
    c("ctx-counter-malformed", "a malformed counter: round 1, never a refusal", CONTEXT,
      repo=edit_item(ready(b("manual")), lambda w: w.update(review_round_counts={"plan": 3})))
    c("ctx-counter-absent", "no counter at all: round 1", CONTEXT,
      repo=edit_item(ready(b("manual")), lambda w: w.pop("review_round_counts")))
    c("ctx-wrong-phase-revising", "REVISING_PLAN: WrongPhaseForPlanReviewStageError naming /apply-plan-review",
      CONTEXT, repo=b("revising"), evidence=EVIDENCE_LOCKS)
    c("ctx-wrong-phase-manual", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW: already reviewed this round", CONTEXT,
      repo=b("manual"))
    c("ctx-wrong-phase-complete", "a completed item", CONTEXT + ["--work-item", "wi"], repo=b("complete"))
    c("ctx-v1", "a \"1\" item: WrongGoverningVersionForPlanReviewStageError", CONTEXT, repo=b("v1"))
    c("ctx-version-unknown", "an unknown governing version: refused, naming it", CONTEXT,
      repo=edit_item(b("bound"), lambda w: w.update(governing_workflow_version="3")))
    r = b("bound")
    remove(r, ".ai-review/wi/current/MANIFEST.md")
    c("ctx-no-manifest", "no MANIFEST.md: the recomputed bundle id cannot be made", CONTEXT, repo=r)
    r = b("bound")
    put(r, ".ai-review/wi/REJECTED", "rejected by the reviewer\n", "untracked")
    c("ctx-rejected", "a REJECTED bundle: BundleRejectedError", CONTEXT, repo=r)
    c("ctx-drifted", "the plan edited after the bind: ReviewedContentDriftError", CONTEXT,
      repo=plan_append(b("bound")))
    c("ctx-head-moved", "a commit after the generation: WorktreeOrHeadMismatchError", CONTEXT,
      repo=add_commit(b("bound"), "AGENTS.md", "a later commit\n", "a commit after the generation\n"))

    def published_at_ready(w):
        w["plan_review_binding"]["status"] = "PUBLISHED"
        w["plan_review_binding"]["bound"] = None
    c("ctx-row4d", "a ready phase holding a PUBLISHED record: PlanReviewBindingInconsistentError", CONTEXT,
      repo=edit_item(b("bound"), published_at_ready))
    c("ctx-legacy-ready", "a ready item with no record whose bundle verifies: accepted, nothing written",
      CONTEXT, repo=edit_item(b("bound"), lambda w: w.pop("plan_review_binding")))
    c("ctx-advisory", "current_bundle_id differing from the bundle's: the advisory, never a refusal", CONTEXT,
      repo=edit_item(b("bound"), lambda w: w.update(current_bundle_id="f" * 64)))


# --------------------------------------------------------------------------------- record-local


def record_cases(g):
    c, b = g.case, g.base
    ids = g.ids(b("bound"))
    ids_auto = g.ids(b("bound-auto"))
    ids2 = g.ids(ready(b("manual")))
    approve = verdict("APPROVE", ids)
    c("rec-approve", "APPROVE under a human gate: the ledger, AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW, no audit, "
      "the verdict stored", RECORD, repo=with_verdict(b("bound"), approve), evidence=EVIDENCE_LOCKS)
    c("rec-verdict-in-repo", "a verdict file inside the repository but outside .ai-review/: the plan stage "
      "classifies it, UnclassifiedPathError on both sides", RECORD[:-1] + ["verdict.md"],
      repo=with_verdict(b("bound"), approve, path="verdict.md"))
    c("rec-verdict-in-docs", "the same under docs/", RECORD[:-1] + ["docs/verdict.md"],
      repo=with_verdict(b("bound"), approve, path="docs/verdict.md"))
    c("rec-approve-optional", "APPROVE with an Optional finding: recorded in the item's state", RECORD,
      repo=with_verdict(b("bound"), verdict("APPROVE", ids, optional=["a note for later"])))
    c("rec-approve-auto-model", "APPROVE under an automatic gate with its model line: the audit names the model",
      RECORD, repo=with_verdict(b("bound-auto"), verdict("APPROVE", ids_auto, model="anthropic/claude-opus-5-5")))
    c("rec-approve-auto-no-model", "APPROVE under an automatic gate without the line: the audit has no model",
      RECORD, repo=with_verdict(b("bound-auto"), verdict("APPROVE", ids_auto)))
    c("rec-revise", "REVISE: REVISING_PLAN and the CONSUMED record", RECORD,
      repo=with_verdict(b("bound"), verdict("REVISE", ids, blocking=["the plan misses a checkpoint"])))
    c("rec-revise-important", "REVISE naming an Important finding only", RECORD,
      repo=with_verdict(b("bound"), verdict("REVISE", ids, important=["a weak test plan"])))
    c("rec-block", "BLOCK: the verdict stored, the state a true no-op", RECORD,
      repo=with_verdict(b("bound"), verdict("BLOCK", ids, blocking=["out of scope"])))
    c("rec-second-round", "a second local round: the counter's round", RECORD,
      repo=with_verdict(ready(b("manual")), verdict("APPROVE", ids2)))
    c("rec-verdict-in-place", "the verdict written at the feedback path itself", RECORD[:-1] + [FEEDBACK],
      repo=with_feedback(b("bound"), approve))
    c("rec-explicit-item", "--work-item names the item", RECORD + ["--work-item", "wi"],
      repo=with_verdict(b("bound"), approve))
    c("rec-malformed-revise", "REVISE with no Blocking or Important finding: MalformedVerdictError, nothing "
      "written", RECORD, repo=with_verdict(b("bound"), verdict("REVISE", ids, optional=["only optional"])),
      evidence=EVIDENCE_LOCKS)
    c("rec-malformed-approve-blocking", "APPROVE listing a Blocking finding: MalformedVerdictError", RECORD,
      repo=with_verdict(b("bound"), verdict("APPROVE", ids, blocking=["a blocker"])))
    c("rec-malformed-approve-scope", "APPROVE declaring Review scope: changes: MalformedVerdictError", RECORD,
      repo=with_verdict(b("bound"), verdict("APPROVE", ids, scope="changes")))
    c("rec-no-status", "a verdict with no Status line: UnknownPlanReviewVerdictError", RECORD,
      repo=with_verdict(b("bound"), approve.replace("Status: APPROVE\n", "")))
    c("rec-unknown-status", "Status: MAYBE: UnknownPlanReviewVerdictError", RECORD,
      repo=with_verdict(b("bound"), approve.replace("Status: APPROVE", "Status: MAYBE")))
    c("rec-wrong-phase", "an item already past local review: WrongPhaseForPlanReviewStageError, nothing written",
      RECORD, repo=with_verdict(b("manual"), approve))
    r = with_verdict(b("bound"), approve)
    put(r, ".ai-review/wi/REJECTED", "rejected by the reviewer\n", "untracked")
    c("rec-rejected", "a REJECTED bundle: BundleRejectedError, nothing written", RECORD, repo=r)
    c("rec-drifted", "the plan edited after the bind: refused before the verdict is stored", RECORD,
      repo=with_verdict(plan_append(b("bound")), approve))
    c("rec-foreign-owner", "a feedback file naming another work item in the scoped directory: "
      "FeedbackOwnedByOtherWorkItemError", RECORD,
      repo=with_feedback(with_verdict(b("bound"), approve), verdict("APPROVE", ids, work_item="other")))

    def legacy_layout(st):
        st["work_items"]["wi"].pop("feedback_layout")
        st["work_items"]["old"] = {"work_item_id": "old", "phase": "MILESTONE_COMPLETE"}
    r = with_feedback(with_verdict(b("bound"), approve), verdict("APPROVE", ids, work_item="old"))
    c("rec-terminal-owner", "a legacy layout whose foreign owner is MILESTONE_COMPLETE: relaxed, overwritten",
      RECORD, repo=edit_state(r, legacy_layout))

    def legacy_absent_owner(st):
        st["work_items"]["wi"].pop("feedback_layout")
    r = with_feedback(with_verdict(b("bound"), approve), verdict("APPROVE", ids, work_item="old"))
    c("rec-absent-owner", "a legacy layout whose foreign owner is not in the state: refused", RECORD,
      repo=edit_state(r, legacy_absent_owner))
    # the refusal names the temporary file's random name: written as <tmp> on both sides
    tmpname = "sed -E 's/REVIEW_FEEDBACK[.]md-[^.]*[.]tmp/REVIEW_FEEDBACK.md-<tmp>.tmp/g; s#'\"$PWD\"'#<CWD>#g'"
    readonly = ('"$@" > .git/a2bii-out 2> .git/a2bii-err; s=$?; chmod u+w .ai-review/wi/feedback; ' + tmpname
                + ' .git/a2bii-out; ' + tmpname + ' .git/a2bii-err >&2; rm -f .git/a2bii-out .git/a2bii-err; '
                + EVIDENCE[EVIDENCE.index("{ git rev-parse"):])
    c("rec-store-refused", "the verdict file cannot be stored (its directory read-only): the transaction stores "
      "it in before_publish, so the state is not published either (A2-INV default D7)", RECORD,
      repo=with_verdict(b("bound"), approve), pre="mkdir -p .ai-review/wi/feedback && chmod a-w "
      ".ai-review/wi/feedback && ", evidence=readonly)


# --------------------------------------------------------------------------------- ingest


def ingest_cases(g):
    c, b = g.case, g.base
    m = probe_ids(g, "manual")
    ma = probe_ids(g, "manual-auto")
    m21 = probe_ids(g, "manual-21")
    man = dict(role="MANUAL_EXTERNAL_PLAN_REVIEW")
    approve = verdict("APPROVE", m, **man)
    c("ing-approve", "the pasted manual APPROVE: AWAITING_PLAN_APPROVAL, the baseline", INGEST,
      repo=with_feedback(b("manual"), approve), evidence=EVIDENCE_LOCKS)
    c("ing-revise", "a manual REVISE: REVISING_PLAN, the baseline", INGEST,
      repo=with_feedback(b("manual"), verdict("REVISE", m, blocking=["rework the second checkpoint"], **man)))
    c("ing-block", "a manual BLOCK", INGEST,
      repo=with_feedback(b("manual"), verdict("BLOCK", m, blocking=["out of scope"], **man)))
    c("ing-round", "a stated Round: recorded instead of the local round", INGEST,
      repo=with_feedback(b("manual"), verdict("APPROVE", m, round_=7, **man)))
    c("ing-21", "a 2.1 item", INGEST, repo=with_feedback(b("manual-21"), verdict("APPROVE", m21, **man)))
    c("ing-no-bundle-id", "no Reviewed bundle ID: the advisory, bundle_id null", INGEST,
      repo=with_feedback(b("manual"), verdict("APPROVE", dict(m, bundle_id=None), **man)))
    c("ing-auto-model", "an automatic gate: a second model family admitted, the audit", INGEST,
      repo=with_feedback(b("manual-auto"), verdict("APPROVE", ma, model="openai/gpt-6", **man)))
    c("ing-auto-same-family", "the local stage's family again: DistinctReviewerModelsRequiredError", INGEST,
      repo=with_feedback(b("manual-auto"), verdict("APPROVE", ma, model="anthropic/claude-x", **man)))
    c("ing-auto-no-model", "no Reviewer model line under that gate: refused", INGEST,
      repo=with_feedback(b("manual-auto"), verdict("APPROVE", ma, **man)))
    c("ing-verdict-file", "--verdict-file: its text is ingested and written to the feedback path", INGEST +
      ["--verdict-file", ".ai-review/pasted.md"], repo=with_verdict(b("manual"), approve, ".ai-review/pasted.md"))
    c("ing-run-ref", "--run-ref: the reporter's reference (an automatic gate's audit records it)", INGEST +
      ["--run-ref", "codex:run-42"], repo=with_feedback(b("manual-auto"), verdict("APPROVE", ma, model="openai/gpt-6",
                                                                                  **man)))
    c("ing-missing", "no REVIEW_FEEDBACK.md: FeedbackMissing naming the resolved path", INGEST,
      repo=remove_feedback(b("manual")), evidence=EVIDENCE_LOCKS)
    c("ing-wrong-role", "the local stage's own verdict pasted: WrongReviewerRoleError", INGEST, repo=b("manual"))
    c("ing-no-status", "no Status: ManualVerdictHeaderError", INGEST,
      repo=with_feedback(b("manual"), approve.replace("Status: APPROVE\n", "")))
    c("ing-bad-round", "Round: x: ManualVerdictHeaderError", INGEST,
      repo=with_feedback(b("manual"), verdict("APPROVE", m, round_="x", **man)))
    c("ing-malformed", "a REVISE with only an Optional finding: MalformedVerdictError", INGEST,
      repo=with_feedback(b("manual"), verdict("REVISE", m, optional=["only optional"], **man)))
    c("ing-foreign", "a verdict naming another work item: ManualFeedbackForeignWorkItemError", INGEST,
      repo=with_feedback(b("manual"), verdict("APPROVE", m, work_item="other", **man)))
    c("ing-stale-content", "a verdict for other content: StaleReviewContentIdError", INGEST,
      repo=with_feedback(b("manual"), verdict("APPROVE", m, content_id="e" * 64, **man)))
    c("ing-wrong-phase", "an item at AWAITING_LOCAL_PLAN_REVIEW: WrongPhaseForPlanReviewStageError", INGEST,
      repo=with_feedback(b("bound"), verdict("APPROVE", g.ids(b("bound")), **man)))
    c("ing-v1-two-stage-only", "a \"1\" item with --two-stage-only true: WrongGoverningVersionForPlanReviewStageError",
      INGEST, repo=b("v1"))
    v1 = probe_revising(g, "v1")
    current = g.bundle_id(b("v1"))
    c("ing-v1-feedback-only", "a \"1\" item without it: the feedback-only row writes the verdict, no state",
      ["review", "ingest-manual", "--stage", "plan", "--verdict-file", ".ai-review/pasted.md"],
      repo=with_verdict(b("v1"), verdict("REVISE", dict(v1, bundle_id=current), role=None, blocking=["x"]),
                        ".ai-review/pasted.md"))
    c("ing-v1-feedback-only-stale", "the feedback-only row refuses a verdict for an older bundle",
      ["review", "ingest-manual", "--stage", "plan"], repo=b("v1"))

    def duplicate(w):
        w["plan_review_stages"]["MANUAL_EXTERNAL_PLAN_REVIEW"] = {
            "bundle_id": m["bundle_id"], "completed_at": "t", "round": 3, "verdict": "APPROVE"}
    c("ing-duplicate", "a manual stage already on the ledger: DuplicateManualStageIngestionError", INGEST,
      repo=with_feedback(edit_item(b("manual"), duplicate), approve))
    r = with_feedback(b("manual"), approve)
    put(r, ".ai-review/wi/REJECTED", "rejected by the reviewer\n", "untracked")
    c("ing-rejected", "a REJECTED bundle: BundleRejectedError", INGEST, repo=r)
    r = with_verdict(with_feedback(b("manual"), verdict("APPROVE", m, work_item="other", **man)), approve,
                     ".ai-review/pasted.md")
    c("ing-on-failure", "the feedback file owned by another item refuses in before_publish: on_failure removes "
      "the baseline the mutator wrote, nothing is published", INGEST + ["--verdict-file", ".ai-review/pasted.md"], repo=r,
      evidence=EVIDENCE_LOCKS)


def probe_ids(g, name):
    """The binding values of a fixture at the manual stage: its bound bundle and content."""
    item = state(g.base(name))["work_items"]["wi"]
    return {"bundle_id": item["current_bundle_id"], "base_commit": item["base_commit"],
            "review_content_id": item["plan_review_stages"]["review_content_id"]}


def remove_feedback(repo):
    remove(repo, FEEDBACK)
    return repo


# --------------------------------------------------------------------------------- apply-check


def apply_cases(g):
    c, b = g.case, g.base
    rid = probe_revising(g, "revising")
    c("apply-revising", "a 2.2 REVISE at row 10: the bundle acceptance, bound by content", APPLY,
      repo=b("revising"), evidence=EVIDENCE_LOCKS)
    c("apply-revising-21", "a 2.1 item", APPLY, repo=b("revising-21"))
    c("apply-edited", "the plan edited (row 11): the durable acceptance, no bundle binding", APPLY,
      repo=plan_append(b("revising")))
    c("apply-block", "a BLOCK verdict: FeedbackStatusNotApplicableError, nothing written", APPLY,
      repo=with_feedback(b("revising"), verdict("BLOCK", rid, blocking=["out of scope"])))
    c("apply-approve", "an APPROVE verdict: FeedbackStatusNotApplicableError", APPLY,
      repo=with_feedback(b("revising"), verdict("APPROVE", rid)))
    c("apply-durable-other", "row 11 with a verdict for other content: FeedbackNotForConsumedContentError", APPLY,
      repo=with_feedback(plan_append(b("revising")), verdict("REVISE", rid, content_id="e" * 64,
                                                             blocking=["x"])))
    c("apply-content-mismatch", "row 10 with a verdict for other content: FeedbackContentMismatchError and its "
      "binding", APPLY, repo=with_feedback(b("revising"), verdict("REVISE", rid, content_id="e" * 64,
                                                                   blocking=["x"])))
    r = b("revising")
    manifest = ".ai-review/wi/current/MANIFEST.md"
    put(r, manifest, working(r, manifest).replace("work_item_id: wi", "work_item_id: other"), "untracked")
    c("apply-manifest-other", "a bundle whose manifest names another item: ReviewBundleManifestMismatchError",
      APPLY, repo=r)
    c("apply-v1", "a \"1\" item: the bundle binding", APPLY, repo=b("v1"))
    v1 = probe_revising(g, "v1")
    c("apply-v1-mismatch", "a \"1\" verdict for another bundle: FeedbackBundleMismatchError and its binding",
      APPLY, repo=with_feedback(b("v1"), verdict("REVISE", dict(v1, bundle_id="d" * 64), role=None,
                                                 blocking=["x"])))
    c("apply-v1-missing-field", "a \"1\" verdict with no Reviewed bundle ID: MissingFeedbackBindingFieldError",
      APPLY, repo=with_feedback(b("v1"), verdict("REVISE", dict(v1, bundle_id=None), role=None, blocking=["x"])))
    c("apply-missing", "no REVIEW_FEEDBACK.md: FeedbackMissing", APPLY, repo=remove_feedback(b("revising")))
    r = b("revising")
    put(r, ".ai-review/wi/REJECTED", "rejected by the reviewer\n", "untracked")
    c("apply-rejected", "a REJECTED bundle after the binding: BundleRejectedError", APPLY, repo=r)


def probe_revising(g, name):
    """The binding values a REVISING fixture's own feedback carries."""
    repo = g.base(name)
    text = working(repo, FEEDBACK)
    fields = {}
    for line in text.splitlines():
        for label, key in (("Reviewed bundle ID: ", "bundle_id"), ("Reviewed base commit: ", "base_commit"),
                           ("Reviewed review_content_id: ", "review_content_id")):
            if line.startswith(label):
                fields[key] = line[len(label):]
    fields.setdefault("review_content_id", "")
    return fields


# --------------------------------------------------------------------------------- amendment


def amendment_cases(g):
    c, b = g.case, g.base
    W, WL = EVIDENCE_WITNESS, EVIDENCE_WITNESS_LOCKS
    c("req-implementing", "IMPLEMENTING: AMENDING_PLAN, the history entry, the OPEN witness, the state file "
      "committed alone", REQUEST, repo=b("impl"), evidence=WL)
    c("req-self-review", "SELF_REVIEWING_IMPLEMENTATION", REQUEST, repo=b("self-review"), evidence=W)
    c("req-v1", "a \"1\" item: no CONSUMED record", REQUEST, repo=b("impl-v1"), evidence=W)
    c("req-auto", "an automatic-gate item", REQUEST, repo=b("impl-auto"), evidence=W)
    c("req-attribution", "--attribution lines go in their own paragraph before the trailer",
      REQUEST + ["--attribution", "Co-Authored-By: A <a@x>", "--attribution", "Claude-Session: s1"],
      repo=b("impl"), evidence=W)
    lock = hashlib.sha256(b"wi").hexdigest() + ".lifecycle.lock"
    probe = ('mkdir -p .git/hooks && printf \'#!/bin/sh\\nflock -n ' + CLAIMS + '/' + lock + ' true || { echo '
             '"pre-commit: the lifecycle lock is held" >&2; exit 1; }\\nflock -n .ai-review/runtime/'
             'WORKFLOW_STATE.lock true || { echo "pre-commit: the state lock is held" >&2; exit 1; }\\n\' '
             '> .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit && ')
    c("req-hook-probes-locks", "a pre-commit hook finds the lifecycle lock and the state lock free: the commit "
      "runs after the transaction, as the body commits", REQUEST, repo=b("impl"), pre=probe, evidence=W)
    # the guard
    c("req-confirmation-empty", "an empty literal: UserConfirmationRejectedError, nothing written",
      REQUEST[:5] + [""] + REQUEST[6:], repo=b("impl"), evidence=WL)
    c("req-confirmation-blank", "a blank literal", REQUEST[:5] + ["   "] + REQUEST[6:], repo=b("impl"))
    c("req-confirmation-no-id", "a literal not naming the work item", REQUEST[:5] + ["I request the amendment"]
      + REQUEST[6:], repo=b("impl"))
    c("req-confirmation-no-word", "a literal without the word amendment", REQUEST[:5] + ["change wi please"]
      + REQUEST[6:], repo=b("impl"))
    c("req-reason-empty", "an empty reason: AmendmentReasonRequired", REQUEST[:7] + [""], repo=b("impl"))
    c("req-reason-blank", "a blank reason", REQUEST[:7] + [" \t "], repo=b("impl"))
    # the open-journal stop
    r = b("impl")
    put(r, B.JOURNAL, real_journal(r, "wi"), "untracked")
    c("req-journal-own", "an open plan-approval journal for this item: PlanApprovalInProgressError", REQUEST,
      repo=r, evidence=WL)
    r = b("bound")
    put(r, B.JOURNAL, real_journal(r, "wi"), "untracked")
    c("req-journal-wrong-phase", "an open journal at a phase the amendment refuses (AWAITING_LOCAL_PLAN_REVIEW): "
      "the journal stop is reported first, as the lifecycle refusals all are (a documented order)", REQUEST,
      repo=r, evidence=W)
    r = b("impl")
    put(r, B.JOURNAL, real_journal(r, "other"), "untracked")
    c("req-journal-other", "an open journal for another item also stops it", REQUEST, repo=r)
    r = b("impl")
    put(r, B.JOURNAL, "{\n", "untracked")
    c("req-journal-unreadable", "an unreadable journal: PlanApprovalJournalUnavailableError", REQUEST, repo=r)
    # request_plan_amendment's refusals
    c("req-wrong-phase", "an item at AWAITING_LOCAL_PLAN_REVIEW: WrongPhaseForAmendmentRequestError", REQUEST,
      repo=b("bound"), evidence=W)
    c("req-amending", "an item already AMENDING_PLAN (committed): WrongPhaseForAmendmentRequestError", REQUEST,
      repo=edit_item(b("impl"), lambda w: w.update(phase="AMENDING_PLAN"), where="staged"), evidence=W)

    def in_progress(w):
        w["checkpoints"]["CP1"] = {"status": "IN_PROGRESS"}
        w["current_checkpoint_id"] = "CP1"
    c("req-checkpoint-active", "a checkpoint IN_PROGRESS: AmendmentCheckpointActiveError", REQUEST,
      repo=edit_item(b("impl"), in_progress), evidence=W)
    claim = json.dumps({"schema_version": 3, "work_item_id": "wi", "checkpoint_id": "CP1",
                        "repo_root": "/gone-claim", "git_common_dir": "/gone-claim/.git",
                        "worktree_root": "/gone-claim", "worktree_git_dir": "/gone-claim/.git",
                        "claimed_at": "2026-01-01T00:00:00Z", "owner_token": "0" * 32}).encode()
    c("req-claim-outstanding", "no checkpoint IN_PROGRESS but a checkpoint claim outstanding: "
      "AmendmentCheckpointActiveError, the claim half", REQUEST, repo=b("impl"),
      pre=f"mkdir -p {CLAIMS} && printf %s {base64.b64encode(claim).decode('ascii')} | base64 -d > {CLAIMS}/"
      f"{hashlib.sha256(b'wi').hexdigest()}.json && ", evidence=W)
    reg = "docs/ai-workflow/registry/wi-registry.json"
    r = b("impl")
    put(r, reg, working(r, reg).replace('"CP2"', '"STEP2"'))
    c("req-id-shape", "a registry checkpoint id no anchor can name: AmendmentCheckpointIdShapeError", REQUEST,
      repo=r)
    r = b("impl")
    registry = json.loads(working(r, reg))
    registry["checkpoints"][0].pop("id")
    put(r, reg, json.dumps(registry, indent=2) + "\n")
    c("req-registry-missing-id", "a registry row with no id: AmendmentRegistryMissingIdError", REQUEST, repo=r)
    c("req-approval-unreachable", "an approval naming content no commit approved: "
      "AmendmentApprovalCommitUnreachableError", REQUEST,
      repo=edit_item(b("impl"), lambda w: w["plan_approval"].update(approved_review_content_id="e" * 64)))
    # the lifecycle refusals (the witness under the git common directory)
    op = open_witness()
    c("req-in-flight", "an OPEN witness whose requester is gone: AmendmentInFlightError with the literal",
      REQUEST, repo=b("impl"), pre=witness_pre(op), evidence=W)
    c("req-installed", "a worktree with a current installation record: the witness is bootstrapped and opened",
      REQUEST, repo=installed(b("impl")), evidence=W)
    c("req-stale", "a RESOLVED witness HEAD does not show: StaleLifecycleStateError", REQUEST, repo=b("impl"),
      pre=witness_pre(resolved_witness()), evidence=W)

    def resolved_entry(w, digest_reason="resolved earlier"):
        w["amendment_history"] = [{
            "amendment_id": "0", "requested_at": "t-0", "requested_from_phase": "IMPLEMENTING",
            "reason": digest_reason, "superseded_plan_revision": 1, "superseded_plan_approval": None,
            "checkpoints_snapshot": {}, "pre_amendment_approval_commit": "0" * 40,
            "resolved_at_plan_revision": 2, "resolved_review_content_id": "a" * 64,
            "reconciliation_outcome": {}}]
    r = b("impl")
    st = state(r)
    resolved_entry(st["work_items"]["wi"])
    add_commit(r, WSJ, json.dumps(st, indent=2) + "\n", "an amendment resolved earlier\n")
    c("req-resolution-conflict", "HEAD resolves seq 1 differently than the RESOLVED witness records: "
      "AmendmentResolutionConflictError", REQUEST, repo=r, pre=witness_pre(resolved_witness()), evidence=W)
    c("req-resolution-conflict-installed", "the same in a worktree that does not lag: the predicate list's "
      "AmendmentResolutionConflictError", REQUEST, repo=installed(copy.deepcopy(r)),
      pre=witness_pre(resolved_witness()), evidence=W)
    c("req-stale-seq", "a NONE witness while the state already holds seq 1: StaleLifecycleStateError from the "
      "write's own check", REQUEST, repo=copy.deepcopy(r), pre=witness_pre(witness_bytes(
          "wi", amendment_seq=0, status="NONE")), evidence=W)

    def unresolved(w, reason="an amendment before the update"):
        resolved_entry(w, reason)
        w["amendment_history"][0].update(resolved_at_plan_revision=None)
        for key in ("resolved_review_content_id", "reconciliation_outcome"):
            w["amendment_history"][0].pop(key)
    c("req-lagging", "this worktree lags (no installation record) and holds an unresolved amendment the NONE "
      "witness does not record: LaggingWorktreeAmendmentError", REQUEST, repo=edit_item(b("impl"), unresolved),
      pre=witness_pre(witness_bytes("wi", amendment_seq=0, status="NONE")), evidence=W)
    r = b("impl")
    st = state(r)
    unresolved(st["work_items"]["wi"], "the committed request")
    add_commit(r, WSJ, json.dumps(st, indent=2) + "\n", "an amendment requested before the update\n")
    c("req-bootstrap-conflict", "no witness, HEAD and the working tree hold different requests at seq 1: "
      "AmendmentBootstrapConflictError", REQUEST,
      repo=edit_item(r, lambda w: unresolved(w, "a different request")), evidence=W)
    c("req-witness-torn", "a torn witness: AmendmentWitnessUnavailableError", REQUEST, repo=b("impl"),
      pre=witness_pre(b"{\n"), evidence=W)
    r = b("impl")
    add_commit(r, WSJ, "{\n", "a state file that does not parse\n")
    put(r, WSJ, working(b("impl"), WSJ))
    c("req-head-unreadable", "HEAD's state file does not parse: LifecycleStateUnreadableError", REQUEST, repo=r,
      evidence=W)
    # exit 4: the commit takes the whole state file, so a gate-policy change in it lands
    c("req-gate-policy-changed", "the working state carries a gate_policy_adoption change: the commit lands, "
      "then GatePolicyFieldsChangedError (exit 4)", REQUEST,
      repo=edit_state(b("impl"), lambda s: s.update(gate_policy_adoption={"bogus": True})), evidence=W)
    # OQ2, A2-INV section 6 row 6
    c("req-commit-refused", "the commit refused by a hook: Python leaves AMENDING_PLAN published and staged; Rust "
      "restores the state file and its index entry (the OPEN witness is an orphan the next request rolls back)",
      REQUEST, repo=b("impl"), hook=True, defect=OQ2_RESTORE, evidence=W)
    c("req-commit-refused-state-changed", "another session writes the state file while the commit is being "
      "refused: that file, its index entry and the witness of the request it holds all stay", REQUEST, repo=b("impl"),
      pre=HOOK.replace("exit 1", "echo >> " + WSJ + "; exit 1"), evidence=W)
    c("req-restored-then-again", "after the refused commit, the request again: Python refuses (its own request "
      "is open); Rust rolls the orphan witness back and requests", REQUEST, repo=b("impl"),
      pre=HOOK + '"$@" > /dev/null 2>&1; rm -f .git/hooks/pre-commit && ', defect=OQ2_RESTORE, evidence=W)
    c("req-pending-staged", "a published, staged request (Python's refused commit): Python refuses it as an "
      "open amendment; Rust commits it as it is (recovered)", REQUEST, repo=b("impl"), pre=pending_pre(),
      defect=OQ2_PENDING, evidence=W)
    c("req-pending-unstaged", "the same, not staged (a stopped process)", REQUEST, repo=b("impl"),
      pre=pending_pre(unstage=True), defect=OQ2_PENDING, evidence=W)
    # the pending write belongs to the worktree that published it: a copy of the state file in a second
    # linked worktree is not this worktree's request, and both sides refuse it
    wt = ('M=$PWD; git worktree add -q -b wt2 "$M-wt2" && cp docs/ai-workflow/WORKFLOW_STATE.json '
          '"$M-wt2"/docs/ai-workflow/WORKFLOW_STATE.json && cd "$M-wt2" && ')
    wt_evidence = (
        '"$@" > "$M/.git/o" 2> "$M/.git/e"; s=$?; sed "s#$PWD#<WT>#g; s#$M#<CWD>#g" "$M/.git/o"; '
        'sed "s#$PWD#<WT>#g; s#$M#<CWD>#g" "$M/.git/e" >&2; rm -f "$M/.git/o" "$M/.git/e"; '
        '{ git rev-parse HEAD; git status --porcelain=v1 --untracked-files=no; cd "$M"; git rev-parse HEAD; '
        'git status --porcelain=v1 --untracked-files=no; cat ' + CLAIMS + '/*.amendment.json 2>/dev/null '
        '| sed "s#$M#<CWD>#g"; } > "$M/.a2a-git" 2>&1; git worktree remove --force "$M-wt2"; exit $s')
    c("req-pending-other-worktree", "the pending request's state copied into a second linked worktree: not "
      "its requester, so both sides refuse it (the frozen InFlight)", REQUEST, repo=b("impl"),
      pre=pending_pre() + wt, evidence=wt_evidence)
    c("req-pending-other-reason", "a pending request with another reason is not this call's: both refuse",
      REQUEST, repo=b("impl"), pre=pending_pre(reason="another reason"), evidence=W)


def clear_cases(g):
    c, b = g.case, g.base
    W = EVIDENCE_WITNESS
    op = open_witness()
    c("cw-cleared", "the user's literal for an undecidable OPEN witness: rolled back to NONE", CLEAR_W +
      [literal("witness", op)], repo=b("impl"), pre=witness_pre(op), evidence=W)
    clear_first = ("{PYTHON} {PARITY}/tools/steps/step.py --now " + NOW + " amendment clear-witness --work-item wi "
                   "--authorization '" + literal("witness", op) + "' > /dev/null 2>&1; ")
    c("cw-then-request", "cleared (by the Python reference step), then the request goes through", REQUEST,
      repo=b("impl"), pre=witness_pre(op) + clear_first, evidence=W)
    c("cw-wrong-literal", "any other text: AmendmentWitnessClearRefusedError with the literal in its evidence",
      CLEAR_W + ["clear it"], repo=b("impl"), pre=witness_pre(op), evidence=W)
    c("cw-stale-literal", "a literal for other witness bytes: refused", CLEAR_W + [literal("witness", b"x")],
      repo=b("impl"), pre=witness_pre(op), evidence=W)
    c("cw-absent", "no witness: nothing to clear", CLEAR_W + [literal("witness", op)], repo=b("impl"), evidence=W)
    nw = witness_bytes("wi", amendment_seq=0, status="NONE")
    c("cw-none", "a NONE witness: nothing to clear", CLEAR_W + [literal("witness", nw)], repo=b("impl"),
      pre=witness_pre(nw), evidence=W)
    c("cw-resolving", "a RESOLVING witness is clear-resolution's: refused", CLEAR_W +
      [literal("witness", resolving_witness())], repo=b("impl"), pre=witness_pre(resolving_witness()), evidence=W)
    c("cw-live", "an OPEN witness this worktree's request holds: provably live, refused", CLEAR_W + ["@@LIT@@"],
      repo=b("impl"), pre=pending_pre() + LIT_PRE.replace("@@KIND@@", "witness"), evidence=W)
    c("cw-torn", "a torn witness: AmendmentWitnessUnavailableError", CLEAR_W + ["x"], repo=b("impl"),
      pre=witness_pre(b"{\n"), evidence=W)
    rw = resolving_witness()
    c("cr-cleared", "the user's literal for an undecidable RESOLVING witness: back to its OPEN previous",
      CLEAR_R + [literal("resolution", rw)], repo=b("impl"), pre=witness_pre(rw), evidence=W)
    c("cr-wrong-literal", "any other text: refused with the literal in its evidence", CLEAR_R + ["x"],
      repo=b("impl"), pre=witness_pre(rw), evidence=W)
    c("cr-open", "an OPEN witness is clear-witness's: refused", CLEAR_R + [literal("resolution", op)],
      repo=b("impl"), pre=witness_pre(op), evidence=W)
    c("cr-absent", "no witness: nothing to clear", CLEAR_R + [literal("resolution", rw)], repo=b("impl"),
      evidence=W)


#: The wrapper prefix that replaces the argument `@@LIT@@` with the clear literal of the witness
#: on disk (its bytes hold this run's absolute paths).
LIT_PRE = ('L="clear amendment @@KIND@@ wi $(sha256sum ' + CLAIMS + '/'
           + hashlib.sha256(b"wi").hexdigest() + '.amendment.json | cut -c1-64)"; n=$#; '
           'for a in "$@"; do [ "$a" = @@LIT@@ ] && a="$L"; set -- "$@" "$a"; done; shift $n; ')


def main(argv):
    cases, scratch = Path(argv[0]), Path(argv[1]).resolve()
    scratch.mkdir(parents=True, exist_ok=True)
    g = Gen(cases, scratch)
    g.base = lambda name: copy.deepcopy(json.loads((cases / BASES[name] / "case.json").read_text("utf-8"))["repo"])
    for fn in (argv_cases, item_cases, context_cases, record_cases, ingest_cases, apply_cases, amendment_cases,
               clear_cases):
        fn(g)
    print(f"{len(g.made)} cases")
    return check_recovered_sha(cases)


def check_recovered_sha(cases):
    """The recovery property: a recovered request commits exactly what the direct run commits. Once the
    cases are recorded, the Rust commit of every pending case is the direct case's Python commit."""
    def commit(cid, side):
        out = cases / ("a2bii-" + cid) / side / "stdout"
        return json.loads(out.read_text("utf-8")).get("commit") if out.exists() else None
    direct = commit("req-implementing", "expected")
    if direct is None:
        return 0
    bad = [cid for cid in ("req-pending-staged", "req-pending-unstaged", "req-restored-then-again")
           if commit(cid, "expected-rust") != direct]
    if bad:
        print("recovered commit differs from the direct run's:", ", ".join(bad), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
