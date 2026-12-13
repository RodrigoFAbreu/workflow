#!/usr/bin/env python3
"""Generate slice A2b-i's step cases (`a2b-*`): the plan authoring chain (`plan entry`, `plan
route`, `plan authorize-identity-gap`, `plan sync-registry`, `plan publish`, `plan bind`), run as
the Python reference step on one side and `{RUST_TARGET}/workflow` on the other, on the same
repository fixture.

The fixtures are slice P9c's and P9d's plan-stage lifecycle states (`BASES`), edited per case,
through slice A2a's helpers (`tools/a2a/gen_cases.py`: the evidence wrapper, the fixture edits,
`derive`). A state a step itself leaves (a published revision, a withdrawn review, a routed item)
is derived by running the Python reference step once in SCRATCH. The identity-gap fixtures carry
a commit whose state file does not parse: the evidence the refusal carries is derived the same
way, and the literal is the frozen `identity_reference_gap_authorization_literal` of it.

Usage: gen_cases.py CASES_DIR SCRATCH        (writes CASES_DIR/a2b-*/case.json)
"""
import copy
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

_spec = importlib.util.spec_from_file_location("a2a_gen", HERE.parent / "a2a" / "gen_cases.py")
A = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(A)

NOW, WSJ, PY, RS = A.NOW, A.WSJ, A.PY, A.RS
EVIDENCE, EVIDENCE_LOCKS, TMP = A.EVIDENCE, A.EVIDENCE_LOCKS, A.TMP
working, put, remove, state, put_state, edit_state = A.working, A.put, A.remove, A.state, A.put_state, A.edit_state
TMP_OUT = TMP[:1]
CONFIG = "docs/ai-workflow/WORKFLOW_CONFIG.json"
PLAN = "docs/ai-workflow/WORKFLOW_V2_PLAN.md"
REGISTRY = "docs/ai-workflow/registry/wi-registry.json"
MAPPING = "docs/ai-workflow/requirements/wi-mapping.json"
JOURNAL = ".ai-review/runtime/PLAN_APPROVAL_JOURNAL.json"

#: The plan-stage lifecycle states the cases start from: name -> the committed case whose `repo`
#: it is.
BASES = {
    "bound": "protocol-p9c-h22-s02-r1-next",            # 2.2 AWAITING_LOCAL_PLAN_REVIEW, BOUND
    "revising": "protocol-p9c-h22-s05-r12-next",        # 2.2 REVISING_PLAN, CONSUMED (the reviewed content)
    "manual": "protocol-p9c-h22-s10-r12-reconcile-gate-reached",  # 2.2 AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW
    "approval": "protocol-p9d-auto-s07-r14-next",       # 2.2 AWAITING_PLAN_APPROVAL
    "revising-21": "protocol-p9d-routeplan-s00-rnone-next",  # 2.1 REVISING_PLAN, CONSUMED
    "v1": "protocol-p9c-v1plan-s05-r18-next",           # "1" at AWAITING_EXTERNAL_PLAN_REVIEW
    "impl": "protocol-p9d-auto-s25-r28-next",           # 2.2 past the plan stage
    "complete": "protocol-p9c-h22-s55-r39-next",        # MILESTONE_COMPLETE
}

ENTRY_MP = ["plan", "entry", "--command", "milestone-plan"]
ENTRY_AP = ["plan", "entry", "--command", "apply-plan-review"]
PUBLISH = ["plan", "publish"]
BIND = ["plan", "bind"]
SYNC = ["plan", "sync-registry", "--checkpoints-file", "cps.json", "--requirements-file", "reqs.json"]
GAP = ["plan", "authorize-identity-gap"]


def route_argv(wi="wi2", revision="1", mapping=None, base=None, wtype="process"):
    argv = ["plan", "route", "--work-item", wi, "--work-item-type", wtype, "--work-item-kind", "process",
            "--plan-path", f"docs/ai-workflow/{wi.upper()}_PLAN.md",
            "--registry-path", f"docs/ai-workflow/registry/{wi}-registry.json",
            "--mapping-path", mapping or f"docs/ai-workflow/requirements/{wi}-mapping.json",
            "--plan-revision", revision]
    if base is not None:
        argv += ["--base-commit", base]
    return argv


ROUTE_WI = ["plan", "route", "--work-item", "wi", "--work-item-type", "process", "--work-item-kind", "process",
            "--plan-path", PLAN, "--registry-path", REGISTRY, "--mapping-path", MAPPING, "--plan-revision", "1"]


def item(repo, wi="wi"):
    return state(repo)["work_items"][wi]


def edit_item(repo, fn, wi="wi", where="unstaged"):
    return edit_state(repo, lambda s: fn(s["work_items"][wi]), where)


def edit_plan(repo, fn):
    put(repo, PLAN, fn(working(repo, PLAN)))
    return repo


def plan_append(repo, text="\nAn edit after the review.\n"):
    return edit_plan(repo, lambda t: t + text)


def published(repo):
    """The bound fixture taken back to its non-ready phase holding a PUBLISHED record of the bound
    content: row 9 (`PUBLISHED_UNBOUND`), the bundle on disk verifying."""
    def fn(w):
        rec = w["plan_review_binding"]
        w["phase"] = "REVISING_PLAN"
        w["plan_review_binding"] = {"status": "PUBLISHED", "at": "t-publish", "consumed": None,
                                    "published": copy.deepcopy(rec["published"]), "bound": None}
    return edit_item(repo, fn)


def journal(work_item_id):
    """A well-formed open plan-approval journal naming `work_item_id`."""
    fields = {name: "x" for name in ("quiescence_authorization", "stage", "repo_root", "git_common_dir",
                                     "worktree_root", "pre_procedure_head", "pre_procedure_state_b64",
                                     "pre_procedure_state_sha256", "base_commit", "expected_bundle_id",
                                     "expected_review_content_id", "user_confirmation", "approval_now",
                                     "expected_post_state_b64", "expected_post_state_sha256", "created_at")}
    fields.update(schema_version=3, owner_token="0" * 32, work_item_id=work_item_id, applicable_paths=[],
                  removal_paths=[], fifth_member_applies=False, takeover_count=0, previous_owner_tokens=[])
    return json.dumps(fields, indent=2) + "\n"


def with_history_state(repo, text, message):
    """A commit whose state file is `text`, then a commit restoring the working one: the identity
    reference reads both."""
    current = working(repo, WSJ)
    repo["commits"].append({"files": {WSJ: text}, "message": message})
    repo["commits"].append({"files": {WSJ: current}, "message": "restore the state\n"})
    for key in ("unstaged", "staged"):
        repo.get(key, {}).pop(WSJ, None)
    return repo


def undecidable(repo):
    return with_history_state(repo, "{\n", "a state file that does not parse\n")


CHECKPOINTS = [
    {"id": "CP1", "name": "first", "depends_on": [], "complexity": "low", "session_target": 1},
    {"id": "CP2", "name": "second", "depends_on": ["CP1"], "complexity": "medium", "session_target": 1},
]
REQUIREMENTS = {"R1": {"description": "the one requirement", "checkpoint_ids": ["CP1", "CP2"]}}


def inputs(repo, checkpoints=CHECKPOINTS, requirements=REQUIREMENTS):
    put(repo, "cps.json", json.dumps(checkpoints, indent=2) + "\n", "untracked")
    put(repo, "reqs.json", json.dumps(requirements, indent=2) + "\n", "untracked")
    return repo


def frozen_ws():
    sys.path.append(str(PARITY))
    from oracle import frozen_scripts
    sys.path.insert(0, str(frozen_scripts()))
    import workflow_state
    return workflow_state


def run_python(repo, argv, scratch):
    """Run the Python reference step once on `repo` in SCRATCH; return its envelope."""
    work = scratch / "probe"
    if work.exists():
        shutil.rmtree(work)
    home, cwd = work / "home", work / "cwd"
    home.mkdir(parents=True)
    cwd.mkdir()
    (home / "empty-gitconfig").write_bytes(b"")

    class C:
        env = {}
    env = parity.hermetic_env(C, home, {"GIT_CEILING_DIRECTORIES": str(work)})
    parity.build_repo("probe", parity.parse_repo("probe", repo), cwd, env)
    cmd = [parity.expand(a) for a in PY] + argv
    done = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True, check=False)
    shutil.rmtree(work)
    return json.loads(done.stdout)


def derive(repo, argv, scratch):
    return A.derive(repo, ["--now", NOW] + argv, scratch, hook=False)


def chain(first):
    """A pre-script that runs the same program (the case's own prefix) once with `first` before the
    case's step: the prefix is everything before the case's `--now`."""
    quoted = " ".join("'" + a + "'" for a in ["--now", NOW] + first)
    return ('B=""; for a in "$@"; do [ "$a" = --now ] && break; B="$B \'$a\'"; done; '
            'eval "$B ' + quoted.replace('"', '\\"') + '" > /dev/null 2>&1; ')


class Gen(A.Gen):
    def case(self, cid, description, argv, repo=None, hook=False, now=True, defect=None, normalize=(),
             pre="", evidence=None):
        cid = "a2b-" + cid
        full = (["--now", NOW] if now else []) + argv
        if repo is not None:
            wrap = ["sh", "-c", (A.HOOK if hook else "") + pre + (evidence or EVIDENCE), "sh"]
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


# ------------------------------------------------------------------------------------- argv


def argv_cases(g):
    c, b = g.case, g.base
    c("argv-entry-command-missing", "plan entry needs --command", ["plan", "entry"])
    c("argv-entry-command-unknown", "a --command that is not one of the two bodies",
      ["plan", "entry", "--command", "review-plan"])
    c("argv-entry-explicit-id-word", "--explicit-id admits true and false only", ENTRY_MP + ["--explicit-id", "yes"])
    c("argv-route-missing-type", "plan route needs every declared fact",
      ["plan", "route", "--work-item", "wi2", "--work-item-kind", "process", "--plan-path", "p",
       "--registry-path", "r", "--mapping-path", "m", "--plan-revision", "1"])
    c("argv-route-revision-word", "a --plan-revision that is not a whole number", route_argv(revision="one"),
      repo=b("revising"))
    c("argv-route-revision-signed", "a signed --plan-revision is not a whole number", route_argv(revision="+1"),
      repo=b("revising"))
    c("argv-publish-revision-word", "plan publish's --plan-revision", PUBLISH + ["--plan-revision", "1.0"],
      repo=b("revising"))
    c("argv-sync-artifacts-word", "--artifacts admits write and keep only", SYNC + ["--artifacts", "always"])
    c("argv-gap-authorization-missing", "authorize-identity-gap needs the user's literal",
      GAP + ["--work-item", "wi2", "--evidence-file", "ev.json"])
    c("argv-bind-unknown-option", "plan bind takes no --stage", BIND + ["--stage", "plan"])
    c("argv-entry-attribution", "no plan step commits: --attribution is unknown",
      ENTRY_MP + ["--attribution", "Co-Authored-By: A <a@x>"])


# ------------------------------------------------------------------------------------ entry


def entry_cases(g):
    c, b, s = g.case, g.base, g.scratch
    c("entry-mp-revising", "milestone-plan at REVISING_PLAN (row 10): the marker is a no-op, the status once",
      ENTRY_MP, repo=b("revising"), evidence=EVIDENCE_LOCKS)
    c("entry-ap-revising", "apply-plan-review at REVISING_PLAN (row 10)", ENTRY_AP + ["--work-item", "wi"],
      repo=b("revising"))
    c("entry-mp-revising-21", "a 2.1 item at REVISING_PLAN", ENTRY_MP, repo=b("revising-21"))
    c("entry-mp-edited", "the plan edited after the review: row 11", ENTRY_MP, repo=plan_append(b("revising")))
    c("entry-ap-edited", "the same for apply-plan-review", ENTRY_AP, repo=plan_append(b("revising")))
    r = b("revising")
    remove(r, REGISTRY)
    c("entry-mp-no-registry", "no registry file yet: row 7", ENTRY_MP, repo=r)

    def mirror_behind(w):
        w["plan_revision"] = 0
    r = edit_item(b("revising"), mirror_behind)
    c("entry-mp-mirror-behind", "the mirror below the registry's revision: row 8", ENTRY_MP, repo=r)
    c("entry-mp-published", "a published, unbound revision whose bundle verifies: row 9", ENTRY_MP,
      repo=published(b("bound")))
    c("entry-ap-published", "the same for apply-plan-review", ENTRY_AP, repo=published(b("bound")))

    def no_record(w):
        del w["plan_review_binding"]
    c("entry-mp-legacy-unmarked", "REVISING_PLAN with no record (row 5): the marker writes the legacy marker",
      ENTRY_MP, repo=edit_item(b("revising"), no_record))
    c("entry-ap-legacy-unmarked", "the same for apply-plan-review", ENTRY_AP,
      repo=edit_item(b("revising"), no_record))

    def amending_open(w):
        del w["plan_review_binding"]
        w["phase"] = "AMENDING_PLAN"
        w["amendment_history"] = [{"resolved_at_plan_revision": None, "superseded_plan_revision": 1,
                                   "superseded_plan_approval": {"approved_review_content_id": "a" * 64}}]
    c("entry-mp-amending-recorded", "AMENDING_PLAN, no record, the open amendment names the approved id: the "
      "non-legacy CONSUMED record from it", ENTRY_MP, repo=edit_item(b("revising"), amending_open))

    def bound_at_revising(w):
        w["phase"] = "REVISING_PLAN"
    c("entry-mp-row6", "a BOUND record at a non-ready phase (row 6): PlanReviewBindingInconsistentError",
      ENTRY_MP, repo=edit_item(b("bound"), bound_at_revising))

    def published_at_ready(w):
        w["plan_review_binding"]["status"] = "PUBLISHED"
        w["plan_review_binding"]["bound"] = None
    c("entry-ap-row4d", "a ready phase holding a PUBLISHED record (row 4d)", ENTRY_AP,
      repo=edit_item(b("bound"), published_at_ready))
    c("entry-ap-bound", "apply-plan-review at AWAITING_LOCAL_PLAN_REVIEW (row 2): no withdrawal", ENTRY_AP,
      repo=b("bound"))
    c("entry-ap-drifted", "apply-plan-review at a ready phase with the content edited: row 4a", ENTRY_AP,
      repo=plan_append(b("bound")))
    r = b("bound")
    remove(r, ".ai-review/wi/review-bundle.tar.gz")
    c("entry-ap-unverified", "apply-plan-review at a ready phase, the bundle's archive removed: row 4b", ENTRY_AP,
      repo=r, normalize=TMP_OUT)
    def ready_unrecorded(w):
        del w["plan_review_binding"]
    c("entry-ap-legacy-ready", "a ready item with no record whose bundle verifies (row 3)", ENTRY_AP,
      repo=edit_item(b("bound"), ready_unrecorded))
    r = edit_item(b("bound"), ready_unrecorded)
    remove(r, ".ai-review/wi/review-bundle.tar.gz")
    c("entry-ap-legacy-ready-unverified", "a ready item with no record, the bundle not verifying (row 4c)",
      ENTRY_AP, repo=r, normalize=TMP_OUT)
    # the withdrawal (milestone-plan at a ready phase)
    c("entry-mp-withdraw", "milestone-plan <id> at AWAITING_LOCAL_PLAN_REVIEW: the withdrawal, then the marker",
      ENTRY_MP + ["--work-item", "wi", "--explicit-id", "true"], repo=b("bound"), evidence=EVIDENCE_LOCKS)
    c("entry-mp-withdraw-manual", "the withdrawal at AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
      ENTRY_MP + ["--explicit-id", "true"], repo=b("manual"))
    c("entry-mp-withdraw-approval", "the withdrawal at AWAITING_PLAN_APPROVAL", ENTRY_MP + ["--explicit-id", "true"],
      repo=b("approval"))

    def open_amendment(w):
        w["amendment_history"] = [{"resolved_at_plan_revision": None, "superseded_plan_revision": 1}]
    c("entry-mp-withdraw-amending", "the withdrawal with an open amendment: AMENDING_PLAN",
      ENTRY_MP + ["--explicit-id", "true"], repo=edit_item(b("bound"), open_amendment))

    def ready_no_record(w):
        del w["plan_review_binding"]
    c("entry-mp-withdraw-legacy", "the withdrawal of a ready item with no record: the legacy marker",
      ENTRY_MP + ["--explicit-id", "true"], repo=edit_item(b("bound"), ready_no_record))
    c("entry-mp-withdraw-not-explicit", "at a ready phase without --explicit-id true: refused before any write",
      ENTRY_MP, repo=b("bound"), evidence=EVIDENCE_LOCKS)
    c("entry-mp-withdraw-explicit-false", "--explicit-id false is the same refusal",
      ENTRY_MP + ["--work-item", "wi", "--explicit-id", "false"], repo=b("bound"))
    r = b("bound")
    put(r, JOURNAL, journal("wi"), "untracked")
    c("entry-mp-withdraw-journal", "an open plan-approval journal names the item: PlanApprovalInProgressError",
      ENTRY_MP + ["--explicit-id", "true"], repo=r, evidence=EVIDENCE_LOCKS)
    r = b("bound")
    put(r, JOURNAL, journal("other"), "untracked")
    c("entry-mp-withdraw-journal-other", "a journal for another item does not block", ENTRY_MP +
      ["--explicit-id", "true"], repo=r)
    r = b("bound")
    put(r, JOURNAL, "{\n", "untracked")
    c("entry-mp-withdraw-journal-unreadable", "an unparseable journal: PlanApprovalJournalUnavailableError",
      ENTRY_MP + ["--explicit-id", "true"], repo=r, normalize=TMP)
    withdrawn = derive(b("bound"), ENTRY_MP + ["--explicit-id", "true"], s)
    c("entry-mp-after-withdrawal", "the re-run after a withdrawal: the non-ready row, no second withdrawal",
      ENTRY_MP + ["--explicit-id", "true"], repo=withdrawn)
    # refusals before the plan-review entry
    c("entry-mp-row1", "a phase past the plan stage (row 1): PlanReviewPhaseNotPlanStageError", ENTRY_MP,
      repo=b("impl"), evidence=EVIDENCE_LOCKS)
    c("entry-ap-row1", "the same for apply-plan-review", ENTRY_AP, repo=b("impl"))
    c("entry-mp-terminal", "a MILESTONE_COMPLETE item: TerminalWorkItem", ENTRY_MP + ["--work-item", "wi"],
      repo=b("complete"))
    c("entry-mp-v1", "a \"1\" item: the plan-review entry is inert", ENTRY_MP, repo=b("v1"))
    c("entry-ap-v1", "the same for apply-plan-review", ENTRY_AP, repo=b("v1"))
    unknown = edit_item(b("revising"), lambda w: w.update(governing_workflow_version="3"))
    c("entry-ap-version-unknown", "apply-plan-review refuses an unknown governing version, naming it", ENTRY_AP,
      repo=unknown)
    c("entry-mp-version-unknown", "milestone-plan treats it as not two-stage: inert", ENTRY_MP,
      repo=copy.deepcopy(unknown))
    c("entry-unknown-work-item", "--work-item names no work item", ENTRY_MP + ["--work-item", "nope"],
      repo=b("revising"))


# ------------------------------------------------------------------------------------ route


def route_cases(g):
    c, b, s = g.case, g.base, g.scratch
    c("route-fresh", "a fresh id: created on the config's default, the active pointer left alone",
      route_argv(), repo=b("revising"), evidence=EVIDENCE_LOCKS)
    c("route-fresh-base", "a fresh id with its base commit", route_argv(base="0" * 40), repo=b("revising"))
    r = b("revising")
    edit_state(r, lambda st: st.update(active_work_item_id=None))
    c("route-fresh-takes-active", "no active item: the fresh id becomes the active one", route_argv(), repo=r)
    r = b("revising")
    remove(r, WSJ)
    c("route-fresh-no-state", "no state file: the first work item", route_argv(), repo=r)
    c("route-resume", "the item's own id at REVISING_PLAN: the revision and state_revision advance", ROUTE_WI,
      repo=b("revising"))
    c("route-resume-again", "the same route twice: tolerated, not byte-idempotent (state_revision steps again)",
      ROUTE_WI, repo=derive(b("revising"), ROUTE_WI, s))
    c("route-resume-fact-conflict", "a declared fact that disagrees: WorkItemDeclarationFactConflictError",
      [a if a != MAPPING else "docs/ai-workflow/requirements/other.json" for a in ROUTE_WI], repo=b("revising"))
    r = edit_item(b("revising"), lambda w: w.update(mapping_path=None))
    c("route-resume-fill-null", "a null declared fact is filled (a remediation child's mapping_path)",
      ROUTE_WI, repo=r)
    c("route-resume-ready", "the item at a ready phase: PlanReviewInProgressError", ROUTE_WI, repo=b("bound"))
    c("route-resume-past-plan", "the item past the plan stage: PlanReviewPhaseNotPlanStageError", ROUTE_WI,
      repo=b("impl"))
    c("route-terminal", "a MILESTONE_COMPLETE id: WorkItemTerminalReuseError", ROUTE_WI, repo=b("complete"))
    r = b("revising")
    put(r, CONFIG, json.dumps({"schema_version": 1, "default_workflow_version": "2.1",
                               "supported_versions": ["1", "2.1", "2.2"]}) + "\n")
    c("route-retired-default", "a config default of \"2.1\": DefaultWorkflowVersionRetiredError (the config is "
      "read inside the transaction)", route_argv(), repo=r, evidence=EVIDENCE_LOCKS)
    r = b("revising")
    put(r, CONFIG, json.dumps({"schema_version": 1, "default_workflow_version": "3",
                               "supported_versions": ["1", "2.2"]}) + "\n")
    c("route-config-invalid", "a config whose default is not supported: CorruptJsonError", route_argv(), repo=r)
    r = b("revising")
    put(r, CONFIG, json.dumps({"schema_version": 1, "default_workflow_version": "2.2",
                               "supported_versions": ["1", "2.2"]}) + "\n")
    c("route-config-edited", "a config edited before the call: the transaction reads it", route_argv(), repo=r)
    r = b("revising")
    remove(r, CONFIG)
    c("route-config-missing", "no config and no activation: the \"1\" fail-safe", route_argv(), repo=r)
    r = b("revising")
    put(r, CONFIG, json.dumps({"schema_version": 1, "default_workflow_version": "2.2",
                               "supported_versions": ["1", "2.1", "2.2"],
                               "backlog": {"file": "docs/ai-workflow/WI2_PLAN.md"}}) + "\n")
    c("route-collision", "a declared backlog file the generated declaration protects: BacklogError "
      "declaration_conflict, nothing written", route_argv(), repo=r, evidence=EVIDENCE_LOCKS)
    c("route-bad-id", "an id outside the slug shape: refused by the collision check", route_argv(wi="Bad.Id"),
      repo=b("revising"))
    c("route-bad-type", "a work_item_type outside the vocabulary", route_argv(wtype="widget"), repo=b("revising"))

    def gone(st):
        st["work_items"]["old"] = copy.deepcopy(st["work_items"]["wi"])
    r = b("revising")
    hist = state(r)
    gone(hist)
    with_history_state(r, json.dumps(hist, indent=2) + "\n", "an item that later left the state\n")
    c("route-id-reused", "an id the origination reference observed: WorkItemIdReusedError", route_argv(wi="old"),
      repo=r)
    gap = undecidable(b("revising"))
    c("route-undecidable", "a commit whose state does not parse: IdentityReferenceUndecidableError with its "
      "evidence", route_argv(), repo=copy.deepcopy(gap))


# --------------------------------------------------------------------------- identity gap


def gap_cases(g):
    c, b, s = g.case, g.base, g.scratch
    ws = frozen_ws()
    gap = undecidable(b("revising"))
    evidence = run_python(gap, ["--now", NOW] + route_argv(), s)["evidence"]
    literal = ws.identity_reference_gap_authorization_literal("wi2", None, evidence)
    with_ev = copy.deepcopy(gap)
    put(with_ev, "ev.json", json.dumps(evidence, indent=2) + "\n", "untracked")
    auth = GAP + ["--work-item", "wi2", "--evidence-file", "ev.json", "--authorization", literal]
    c("gap-authorized", "the user's literal for the evidence: the authorization record", auth, repo=with_ev,
      normalize=TMP_OUT)
    c("gap-then-route", "authorized, then the route admits the fresh id", route_argv(), repo=copy.deepcopy(with_ev),
      pre=chain(auth))
    c("gap-twice", "a second authorization of the same gap returns the record already written", auth,
      repo=copy.deepcopy(with_ev), pre=chain(auth), normalize=TMP_OUT)
    c("gap-wrong-literal", "a literal that is not the one the evidence derives: refused",
      GAP + ["--work-item", "wi2", "--evidence-file", "ev.json", "--authorization", "authorize it"],
      repo=copy.deepcopy(with_ev))
    c("gap-other-identity", "evidence taken for another id: refused",
      GAP + ["--work-item", "wi3", "--evidence-file", "ev.json", "--authorization", literal],
      repo=copy.deepcopy(with_ev))
    other = copy.deepcopy(with_ev)
    put(other, "ev.json", json.dumps(dict(evidence, route="admit"), indent=2) + "\n", "untracked")
    c("gap-not-undecidable", "evidence of no undecidable read: refused", auth, repo=other)
    c("gap-evidence-missing", "no evidence file: invalid_request",
      GAP + ["--work-item", "wi2", "--evidence-file", "none.json", "--authorization", literal], repo=b("revising"))
    r = b("revising")
    put(r, "ev.json", "[]\n", "untracked")
    c("gap-evidence-not-object", "evidence that is not an object: invalid_request", auth, repo=r)
    r = b("revising")
    put(r, "ev.json", "{\n", "untracked")
    c("gap-evidence-corrupt", "evidence that is not JSON: CorruptJsonError", auth, repo=r, normalize=TMP)
    # the checkpoint form (sync-registry's escape)
    cps = CHECKPOINTS + [{"id": "CP3", "name": "third", "depends_on": ["CP2"], "complexity": "low",
                          "session_target": 1}]
    reqs = {"R1": {"description": "the one requirement", "checkpoint_ids": ["CP1", "CP2", "CP3"]}}
    cgap = inputs(undecidable(b("revising")), cps, reqs)
    cev = run_python(cgap, ["--now", NOW] + SYNC, s)["evidence"]
    clit = ws.identity_reference_gap_authorization_literal("wi", "CP3", cev)
    put(cgap, "ev.json", json.dumps(cev, indent=2) + "\n", "untracked")
    cauth = GAP + ["--work-item", "wi", "--checkpoint", "CP3", "--evidence-file", "ev.json", "--authorization", clit]
    c("gap-checkpoint-authorized", "the checkpoint form: (wi, CP3) authorized", cauth, repo=cgap, normalize=TMP_OUT)
    c("gap-checkpoint-then-sync", "authorized, then sync-registry writes CP3", SYNC, repo=copy.deepcopy(cgap),
      pre=chain(cauth))
    c("gap-checkpoint-missing", "the work-item form of a checkpoint's evidence: refused",
      GAP + ["--work-item", "wi", "--evidence-file", "ev.json", "--authorization", clit], repo=copy.deepcopy(cgap))


# ---------------------------------------------------------------------------------- registry


def sync_cases(g):
    c, b, s = g.case, g.base, g.scratch
    c("sync-same", "the same checkpoints: the registry and mapping rewritten, the table returned", SYNC,
      repo=inputs(b("revising")))
    c("sync-artifacts-write", "--artifacts write: the declaration template written", SYNC + ["--artifacts", "write"],
      repo=inputs(b("revising")))
    c("sync-revision", "--plan-revision 2: the registry's revision", SYNC + ["--plan-revision", "2"],
      repo=inputs(b("revising")))
    cps = CHECKPOINTS + [{"id": "CP3", "name": "third", "depends_on": ["CP2"], "complexity": "low",
                          "session_target": 1}]
    reqs = {"R1": {"description": "the one requirement", "checkpoint_ids": ["CP1", "CP2", "CP3"]}}
    c("sync-new-checkpoint", "a checkpoint new to this revision: its id is checked, then admitted", SYNC,
      repo=inputs(b("revising"), cps, reqs))
    c("sync-new-checkpoint-undecidable", "the new id's reference read is undecidable: the refusal and its evidence",
      SYNC, repo=inputs(undecidable(b("revising")), cps, reqs))

    def cp9(st):
        st["work_items"]["wi"]["checkpoints"] = {"CP9": {}}
    r = b("revising")
    hist = state(r)
    cp9(hist)
    with_history_state(r, json.dumps(hist, indent=2) + "\n", "a checkpoint that later left\n")
    cps9 = CHECKPOINTS + [{"id": "CP9", "name": "back", "depends_on": [], "complexity": "low", "session_target": 1}]
    reqs9 = {"R1": {"description": "the one requirement", "checkpoint_ids": ["CP1", "CP2", "CP9"]}}
    c("sync-checkpoint-reused", "a checkpoint id the reference observed: CheckpointIdReusedError", SYNC,
      repo=inputs(r, cps9, reqs9))
    bad_order = [CHECKPOINTS[1], CHECKPOINTS[0]]
    c("sync-order", "a dependency listed after its dependant: the topological refusal", SYNC,
      repo=inputs(b("revising"), bad_order))
    c("sync-unmapped", "a checkpoint no requirement names: the coverage refusal", SYNC,
      repo=inputs(b("revising"), requirements={"R1": {"description": "d", "checkpoint_ids": ["CP1"]}}))
    c("sync-unknown-in-mapping", "a requirement naming no checkpoint", SYNC,
      repo=inputs(b("revising"), requirements={"R1": {"description": "d", "checkpoint_ids": ["CP1", "CP2", "CP7"]}}))
    r = b("revising")
    put(r, "reqs.json", json.dumps(REQUIREMENTS) + "\n", "untracked")
    c("sync-checkpoints-missing", "no checkpoints file: invalid_request", SYNC, repo=r, evidence=EVIDENCE_LOCKS)
    r = inputs(b("revising"))
    put(r, "cps.json", "{}\n", "untracked")
    c("sync-checkpoints-not-list", "a checkpoints file holding an object: invalid_request", SYNC, repo=r)
    r = inputs(b("revising"))
    put(r, "reqs.json", "[]\n", "untracked")
    c("sync-requirements-not-object", "a requirements file holding a list: invalid_request", SYNC, repo=r)
    r = inputs(b("revising"))
    put(r, "cps.json", "[\n", "untracked")
    c("sync-checkpoints-corrupt", "a checkpoints file that is not JSON: CorruptJsonError", SYNC, repo=r,
      normalize=TMP)
    r = inputs(b("revising"))
    put(r, CONFIG, json.dumps({"schema_version": 1, "default_workflow_version": "2.2",
                               "supported_versions": ["1", "2.1", "2.2"], "backlog": {"file": PLAN}}) + "\n")
    c("sync-artifacts-collision", "--artifacts write with a declared backlog the declaration protects: BacklogError "
      "after the registry write", SYNC + ["--artifacts", "write"], repo=r)
    # a routed fresh item: the four paths marked intent-to-add
    fresh = derive(inputs(b("revising")), route_argv(), s)
    put(fresh, "docs/ai-workflow/WI2_PLAN.md", "# WI2 plan (Revision 1)\n", "untracked")
    c("sync-fresh-intent-to-add", "a fresh item's four plan-stage paths marked intent-to-add",
      SYNC + ["--work-item", "wi2", "--artifacts", "write"], repo=fresh)
    no_plan = copy.deepcopy(fresh)
    remove(no_plan, "docs/ai-workflow/WI2_PLAN.md")
    c("sync-fresh-no-plan", "the plan document not written yet: git add -N fails (exit 1)",
      SYNC + ["--work-item", "wi2", "--artifacts", "write"], repo=no_plan)
    c("sync-fresh-keep-no-artifacts", "--artifacts keep with no declaration on disk: git add -N fails",
      SYNC + ["--work-item", "wi2"], repo=copy.deepcopy(fresh))
    r = inputs(edit_item(b("revising"), lambda w: w.update(mapping_path=None)))
    c("sync-mapping-null", "an item with no mapping_path declared: the path read fails (exit 1)", SYNC, repo=r)


# ----------------------------------------------------------------------------------- publish


def publish_cases(g):
    c, b, s = g.case, g.base, g.scratch
    edited = plan_append(b("revising"))
    c("publish-edited", "the edited plan published: the PUBLISHED record, the phase unchanged, the advisories",
      PUBLISH, repo=edited, evidence=EVIDENCE_LOCKS)
    c("publish-edited-21", "a 2.1 item", PUBLISH, repo=plan_append(b("revising-21")))
    again = derive(plan_append(b("revising")), PUBLISH, s)
    c("publish-again", "the same content published twice: unchanged (no state_revision step)", PUBLISH, repo=again)
    c("publish-consumed", "the reviewed content again: ConsumedPlanReviewContentError", PUBLISH, repo=b("revising"),
      evidence=EVIDENCE_LOCKS)

    def legacy(w):
        w["plan_review_binding"]["consumed"] = {"legacy": True, "plan_revision": 1, "review_content_id": None}
    c("publish-legacy-same-revision", "a legacy marker and no revision advance: ConsumedPlanReviewContentError",
      PUBLISH, repo=edit_item(plan_append(b("revising")), legacy))

    def revision2(repo):
        edit_plan(repo, lambda t: t.replace("(Revision 1)", "(Revision 2)"))
        reg = json.loads(working(repo, REGISTRY))
        reg["plan_revision"] = 2
        put(repo, REGISTRY, json.dumps(reg) + "\n")
        return repo
    c("publish-legacy-advanced", "a legacy marker and the revision advanced: published",
      PUBLISH + ["--plan-revision", "2"], repo=edit_item(revision2(b("revising")), legacy))

    def no_record(w):
        del w["plan_review_binding"]
    c("publish-no-record", "REVISING_PLAN with no record: LegacyPlanReviewBindingUnknownError", PUBLISH,
      repo=edit_item(plan_append(b("revising")), no_record))
    c("publish-ready", "a ready phase: PlanReviewInProgressError", PUBLISH, repo=b("bound"))
    c("publish-past-plan", "past the plan stage", PUBLISH, repo=b("impl"))
    c("publish-terminal", "a MILESTONE_COMPLETE item", PUBLISH + ["--work-item", "wi"], repo=b("complete"))
    c("publish-row6", "a BOUND record at a non-ready phase: PlanReviewBindingInconsistentError", PUBLISH,
      repo=edit_item(plan_append(b("bound")), lambda w: w.update(phase="REVISING_PLAN")))
    c("publish-v1-unchanged", "a \"1\" item already at AWAITING_EXTERNAL_PLAN_REVIEW: unchanged, no F", PUBLISH,
      repo=b("v1"))
    c("publish-v1-advance", "a \"1\" item's revision advanced", PUBLISH + ["--plan-revision", "3"], repo=b("v1"))
    c("publish-version-unknown", "an unknown governing version: UnsupportedGoverningVersionError", PUBLISH,
      repo=edit_item(plan_append(b("revising")), lambda w: w.update(governing_workflow_version="3")))
    c("publish-revision-mismatch", "--plan-revision 2 with the registry at 1: publish does not compare them (the status reads row 8 next)",
      PUBLISH + ["--plan-revision", "2"], repo=plan_append(b("revising")))
    # the three early checks, each failing on its own
    c("publish-anchors-missing", "a checkpoint with no anchor pair: AmendmentAnchorCoverageError, nothing written",
      PUBLISH, repo=edit_plan(plan_append(b("revising")), lambda t: t.replace("<!-- CP2 -->", "").replace(
          "<!-- /CP2 -->", "")), evidence=EVIDENCE_LOCKS)
    c("publish-anchors-malformed", "an anchor opened twice: AmendmentAnchorMalformedError", PUBLISH,
      repo=edit_plan(plan_append(b("revising")), lambda t: t.replace("<!-- /CP2 -->", "<!-- CP2 -->")))
    r = plan_append(b("revising"))
    put(r, REGISTRY, working(r, REGISTRY).replace('"CP2"', '"STEP2"'))
    c("publish-anchor-id-shape", "a registry checkpoint id no anchor can name: AmendmentCheckpointIdShapeError",
      PUBLISH, repo=r)
    r = plan_append(b("revising"))
    put(r, REGISTRY, json.dumps({k: v for k, v in json.loads(working(r, REGISTRY)).items()
                                 if k != "checkpoints"}) + "\n")
    c("publish-registry-malformed", "a registry with no 'checkpoints' key: AmendmentPostRegistryMalformedError",
      PUBLISH, repo=r)
    c("publish-sweep", "a governing-version enumeration in the plan: PlanGoverningVersionSweepError", PUBLISH,
      repo=plan_append(b("revising"), '\nplan review: governing_workflow_version in ("1", "2.1", "2.2")\n'))
    c("publish-declaration", "a Files path the declaration leaves unclassified: "
      "PlanArtifactDeclarationCoverageError", PUBLISH,
      repo=edit_plan(plan_append(b("revising")), lambda t: t.replace(
          "<!-- /CP1 -->", "**Files:** `newtree/module.py`\n<!-- /CP1 -->")))
    c("publish-files-advisory", "a Files paragraph on one checkpoint: the other's advisory", PUBLISH,
      repo=edit_plan(plan_append(b("revising")), lambda t: t.replace(
          "<!-- /CP1 -->", "**Files:** `README.md`\n<!-- /CP1 -->")))


# -------------------------------------------------------------------------------------- bind


def bind_cases(g):
    c, b, s = g.case, g.base, g.scratch
    c("bind-published", "a published revision whose bundle verifies: bound, AWAITING_LOCAL_PLAN_REVIEW", BIND,
      repo=published(b("bound")), evidence=EVIDENCE_LOCKS)
    c("bind-already", "already BOUND to this content at AWAITING_LOCAL_PLAN_REVIEW: already_bound", BIND,
      repo=b("bound"))
    c("bind-after-bind", "the re-run after a bind (a stop before the report)", BIND,
      repo=derive(published(b("bound")), BIND, s))
    c("bind-ready-other", "a ready phase past local review: PlanReviewAlreadyReadyError", BIND, repo=b("manual"))
    c("bind-not-published", "the reviewed (consumed) content again: refused", BIND,
      repo=edit_item(b("bound"), lambda w: w.update(phase="REVISING_PLAN", plan_review_binding={
          "status": "CONSUMED", "at": "t", "published": None, "bound": None,
          "consumed": {"legacy": False, "plan_revision": 1,
                       "review_content_id": w["plan_review_binding"]["bound"]["review_content_id"]}})))

    def other_published(w):
        rec = w["plan_review_binding"]
        w["phase"] = "REVISING_PLAN"
        w["plan_review_binding"] = {"status": "PUBLISHED", "at": "t", "consumed": None, "bound": None,
                                    "published": {"review_content_id": "b" * 64, "plan_revision": 1}}
        del rec
    c("bind-published-other", "the published record names other content: PlanReviewNotPublishedError", BIND,
      repo=edit_item(b("bound"), other_published))
    c("bind-no-record", "no record at REVISING_PLAN: LegacyPlanReviewBindingUnknownError", BIND,
      repo=edit_item(b("bound"), lambda w: (w.update(phase="REVISING_PLAN"), w.pop("plan_review_binding"))))
    c("bind-row6", "a BOUND record at a non-ready phase: PlanReviewBindingInconsistentError", BIND,
      repo=edit_item(b("bound"), lambda w: w.update(phase="REVISING_PLAN")))
    c("bind-past-plan", "past the plan stage", BIND, repo=b("impl"))
    c("bind-v1", "a \"1\" item: the bind is two-stage only", BIND, repo=b("v1"))
    # the verifier, inside the step, on its own
    r = published(b("bound"))
    remove(r, ".ai-review/wi/current/MANIFEST.md")
    c("bind-no-manifest", "no MANIFEST.md: PlanReviewBundleUnverifiedError", BIND, repo=r, evidence=EVIDENCE_LOCKS)
    r = published(b("bound"))
    put(r, ".ai-review/wi/REJECTED", "rejected\n", "untracked")
    c("bind-rejected", "a REJECTED bundle: PlanReviewBundleUnverifiedError", BIND, repo=r)
    r = published(b("bound"))
    remove(r, ".ai-review/wi/review-bundle.tar.gz")
    c("bind-archive-missing", "the archive removed: the bundle ids cannot be recomputed", BIND, repo=r,
      normalize=TMP)
    r = published(b("bound"))
    put(r, ".ai-review/wi/current/CONTEXT_FILES.txt", "changed\n", "untracked")
    c("bind-mixed-bundle", "a bundle file changed: the manifest, current/ and the archive disagree", BIND, repo=r)
    c("bind-stale-revision", "the mirror past the manifest's revision: a stale-revision bundle", BIND,
      repo=edit_item(published(b("bound")), lambda w: w.update(plan_revision=2)))
    c("bind-drifted", "the plan edited after the generation: ReviewedContentDriftError", BIND,
      repo=plan_append(published(b("bound"))))
    # the three early checks, each failing on its own
    c("bind-anchors-missing", "no anchor pair: AmendmentAnchorCoverageError before the verifier", BIND,
      repo=edit_plan(published(b("bound")), lambda t: t.replace("<!-- CP1 -->", "").replace("<!-- /CP1 -->", "")))
    r = published(b("bound"))
    put(r, REGISTRY, json.dumps({k: v for k, v in json.loads(working(r, REGISTRY)).items()
                                 if k != "checkpoints"}) + "\n")
    c("bind-registry-malformed", "a registry with no 'checkpoints' key: AmendmentPostRegistryMalformedError "
      "before the verifier", BIND, repo=r)
    c("bind-sweep", "a governing-version enumeration: PlanGoverningVersionSweepError", BIND,
      repo=plan_append(published(b("bound")), '\nplan review: governing_workflow_version in ("1", "2.1", "2.2")\n'))
    c("bind-declaration", "an unclassified Files path: PlanArtifactDeclarationCoverageError", BIND,
      repo=edit_plan(published(b("bound")), lambda t: t.replace(
          "<!-- /CP2 -->", "**Files:** `newtree/module.py`\n<!-- /CP2 -->")))


def main(argv):
    cases, scratch = Path(argv[0]), Path(argv[1])
    scratch.mkdir(parents=True, exist_ok=True)
    g = Gen(cases, scratch)
    g.base = lambda name: A.base(name, cases) if name not in BASES else copy.deepcopy(
        json.loads((cases / BASES[name] / "case.json").read_text("utf-8"))["repo"])
    for fn in (argv_cases, entry_cases, route_cases, gap_cases, sync_cases, publish_cases, bind_cases):
        fn(g)
    print(f"{len(g.made)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
