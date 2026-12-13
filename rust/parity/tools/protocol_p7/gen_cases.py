#!/usr/bin/env python3
"""Write the `protocol-p7-*` cases of slice P7 (`record-external-result` of `workflow_protocol.py`)
into CASESDIR: `case.json`; `parity.py record` writes `expected/`. Deterministic: the same inputs
give byte-identical cases. Reads `fixtures.json` (build_fixtures.py) next to this file, and imports
the Python tests' `verdict()` and payload builders from WT/scripts.

Families:
- `protocol-p7-rer-*`: `record_external_result` function cases on the git fixtures: every verdict
  kind at each two-stage fixture (2.2 and 2.1 plan, 2.2 implementation) and each feedback-only one
  (1 plan, 1 and 2.1 implementation), the ingest's refusals (`refused`), its
  `_NOT_APPLICABLE_INGEST_REFUSALS` (`not_applicable`), the evidence kinds on the acceptance
  fixture (successes under three policies, `EvidenceRefusedError`, the forge errors, the run_ref
  merge), the kind check, the work item lookup, the governing-version check and the state read;
- `protocol-p7-rev-*`: `_record_evidence` itself (its kind branch, the input's JSON object, the
  run_ref merge);
- `protocol-p7-op-*`: `op_record_external_result`: the input file (relative paths, the path's
  `str()` in the message, missing, a directory, unreadable, not UTF-8, a NUL, universal newlines,
  a BOM) and the kind check before the read;
- `protocol-p7-cli-*`: the thin end-to-end layer (`kind: cli`) of each outcome class and exit
  status, the envelope as P8 writes it.

Function cases fix `now` (the wrappers patch `_utc_now` only), so they need no normalizer, except
`tmp-paths` in the two crash-window cases (the `PermissionError` names the absolute state path) and the
manifest `worktree_root:` refusal (it names the run's worktree). A CLI
case's clock is the real one: its written stamps are `utc-now` at their file locations, and a
written state's `basis.state_identity` (a digest over those stamps) is replaced by `<identity>` in
the envelope by the case's `sh -c` wrapper on both sides (no normalizer covers a digest).

Labels name the class of the value fed to one decision, as in slices 5p and R1: `ok-<what>` a
success, `member`/`nonmember`, `near-<how>`, `falsy-<value>`, `wrong-<type>`, `absent-<what>`,
`order-<what>` (which of two faults is answered first), `hit`/`miss`, `edge-<what>`; a
`-divergence` case is pinned in `defects.toml` (DIV-FLOAT, DIV-NESTING, DIV-LONE-SURROGATE). Every case
is kept (no trim).
Usage: gen_cases.py WT CASESDIR"""
import base64
import copy
import hashlib
import json
import pathlib
import shutil
import sys

HERE = pathlib.Path(__file__).resolve().parent
WT = pathlib.Path(sys.argv[1]).resolve()
sys.path.append(str(WT / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
OUT = pathlib.Path(sys.argv[2])
sys.path[:0] = [str(frozen_scripts())]
sys.dont_write_bytecode = True
import workflow_gate_policy_test as gpt  # noqa: E402
import workflow_protocol_test as t  # noqa: E402
import workflow_test_harness as h  # noqa: E402

FX = json.loads((HERE / "fixtures.json").read_text())
SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
PY = ["{PYTHON}", "{WF}/scripts/workflow_protocol.py"]
RS = ["{RUST_TARGET}/workflow-core-protocol-cli"]
NOW = "2026-05-06T07:08:09Z"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
FEEDBACK = ".ai-review/wi/feedback/REVIEW_FEEDBACK.md"
REJECTED = ".ai-review/wi/REJECTED"
POLICY = gpt.POLICY_REL
ORIGIN = [{"git": ["remote", "add", "origin", "https://github.com/o/r.git"]}]
INPUT = ".ai-review/p7-input/v.md"
KINDS = {"plan_review_verdict": ("MANUAL_EXTERNAL_PLAN_REVIEW", "P", "plan_review_stages"),
         "implementation_review_verdict": ("MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW", "I",
                                           "implementation_review_stages")}
CASES = {}


def fixture(name, files=None, drop=()):
    """A fixture's repo object with `files` written over it (a tracked path's worktree text goes in
    `unstaged`, any other in `untracked`) and `drop` removed from the uncommitted files."""
    repo = copy.deepcopy(FX[name]["repo"])
    for path in drop:
        repo.get("untracked", {}).pop(path, None)
        repo.get("unstaged", {}).pop(path, None)
    for path, text in (files or {}).items():
        tracked = any(path in c["files"] for c in repo["commits"]) or path in repo.get("unstaged", {})
        repo.setdefault("unstaged" if tracked else "untracked", {})[path] = text
    return repo


def state_of(name):
    repo = FX[name]["repo"]
    if STATE in repo.get("unstaged", {}):
        return json.loads(repo["unstaged"][STATE])
    for c in reversed(repo["commits"]):
        if STATE in c["files"]:
            return json.loads(c["files"][STATE])
    raise KeyError(name)


def state_text(state):
    return json.dumps(state, indent=2, sort_keys=True) + "\n"


def edit_item(name, **fields):
    state = state_of(name)
    item = state["work_items"]["wi"]
    for k, v in fields.items():
        if v is ABSENT:
            item.pop(k, None)
        else:
            item[k] = v
    return {STATE: state_text(state)}


ABSENT = object()


def check_label(cid):
    assert cid not in CASES, cid
    assert all(c.isalnum() and c.isascii() and (c.islower() or c.isdigit()) or c == "-" for c in cid), cid


def fn_case(family, label, fn, args, repo, *, run_ref=None, setup=None, chmod=None, defect=None, normalize=()):
    cid = "protocol-p7-%s-%s" % (family, label)
    check_label(cid)
    kwargs = {"now": NOW}
    if setup:
        kwargs["setup"] = setup
    args = list(args) + ([run_ref] if run_ref is not None else [])
    case = {"id": cid, "kind": "function", "description": label,
            "function": {"python": "parity_wrappers.protocol_" + fn, "rust_op": "protocol." + fn,
                         "rust_shim": SHIM},
            "args": args, "kwargs": kwargs, "env": {}, "normalize": list(normalize), "cwd_tree": False, "repo": repo}
    if chmod:
        case["chmod"] = chmod
    if defect:
        case["defect"] = defect
    CASES[cid] = case
    return cid


def rer(label, kind, text, repo, wid="wi", **kw):
    return fn_case("rer", label, "record_external_result", [".", wid, kind, text], repo, **kw)


def verdict(status, **kw):
    return t.verdict(status, **kw)


# ============================================================================ the verdict kinds
# -- two-stage rows: each fixture, each status (test_each_verdict_records_the_command_paths_state)
TWO_STAGE = [("plan-2.2", "plan_review_verdict"), ("plan-2.1", "plan_review_verdict"),
             ("impl-2.2", "implementation_review_verdict")]
for fx, kind in TWO_STAGE:
    role, key, ledger = KINDS[kind]
    ids = FX[fx]["ids"]
    tag = fx.replace(".", "")
    ok = dict(rcid=ids[key], bundle=ids["B"], base=ids["base"], role=role)
    for status in ("APPROVE", "REVISE", "BLOCK"):
        rer("%s-ok-member-status-%s" % (tag, status.lower()), kind, verdict(status, **ok), fixture(fx))
    if fx == "plan-2.1":
        continue
    # round stated and no bundle id: the advisory (test_the_command_path_and_the_protocol_path_...)
    rer(tag + "-ok-edge-round-stated-bundle-absent", kind, verdict("APPROVE", rcid=ids[key], role=role).replace(
        "Status: APPROVE\n", "Status: APPROVE\nRound: 4\n"), fixture(fx))
    rer(tag + "-ok-edge-bundle-other", kind, verdict("REVISE", **dict(ok, bundle="f" * 64)), fixture(fx))
    rer(tag + "-ok-edge-run-ref", kind, verdict("APPROVE", **ok), fixture(fx), run_ref="run-77")
    rer(tag + "-ok-edge-run-ref-empty", kind, verdict("REVISE", **ok), fixture(fx), run_ref="")
    rer(tag + "-refused-edge-crlf-text", kind, verdict("APPROVE", **ok).replace("\n", "\r\n"), fixture(fx))
    # test_refusals: each through the ingest, refused, nothing written
    rer(tag + "-refused-absent-rcid", kind, verdict("APPROVE", **dict(ok, rcid=None)), fixture(fx))
    rer(tag + "-refused-nonmember-work-item", kind, verdict("APPROVE", **ok, work_item="other-item"), fixture(fx))
    rer(tag + "-ok-edge-absent-work-item-line", kind, verdict("APPROVE", **ok, work_item=None), fixture(fx))
    rer(tag + "-refused-nonmember-role", kind, verdict("APPROVE", **dict(ok, role="LOCAL_MODEL_PLAN_REVIEW")),
        fixture(fx))
    rer(tag + "-refused-nonmember-rcid-stale", kind, verdict("APPROVE", **dict(ok, rcid="e" * 64)), fixture(fx))
    rer(tag + "-refused-absent-status", kind, verdict(None, **ok), fixture(fx))
    rer(tag + "-refused-near-status-lower", kind, verdict("approve", **ok), fixture(fx))
    rer(tag + "-refused-falsy-empty-text", kind, "", fixture(fx))
    rer(tag + "-refused-malformed-revise-none", kind,
        verdict("REVISE", **ok).replace("- a finding that must change", "None."), fixture(fx))
    for name, scope in (("changes", "changes"), ("changes-dot", "changes."), ("changes-only", "changes only")):
        rer(tag + "-refused-near-scope-" + name, kind, verdict("APPROVE", **ok).replace(
            "Status: APPROVE\n", "Status: APPROVE\nReview scope: %s\n" % scope), fixture(fx))
    rer(tag + "-refused-order-scope-twice", kind, verdict("APPROVE", **ok).replace(
        "Status: APPROVE\n", "Status: APPROVE\nReview scope: full\nReview scope: changes\n"), fixture(fx))
    for name, rest in (("none-comma", "- None,\n\n## Important findings\n\nNone.\n\n## Optional findings\n\n- a suggestion"),
                       ("none-dash", "- None —\n\n## Important findings\n\nNone…\n\n## Optional findings\n\n- a suggestion"),
                       ("dash-dot", "- -.\n\n## Important findings\n\n- —\n\n## Optional findings\n\n- a suggestion")):
        rer(tag + "-refused-near-findings-" + name, kind,
            verdict("REVISE", **ok).replace("- a finding that must change", rest), fixture(fx))
    rer(tag + "-refused-hit-bundle-rejected", kind, verdict("APPROVE", **ok),
        fixture(fx, {REJECTED: "rejected by the test\n"}))
    # test_a_duplicate_is_not_applicable: the stage already holds a record for the content
    state = state_of(fx)
    stages = state["work_items"]["wi"][ledger]
    local = next(k for k in stages if k.startswith("LOCAL_MODEL"))
    stages[role] = dict(stages[local])
    rer(tag + "-notapplicable-hit-duplicate", kind, verdict("APPROVE", **ok), fixture(fx, {STATE: state_text(state)}))
    # test_the_wrong_phase_is_not_applicable at a real item
    rer(tag + "-notapplicable-nonmember-phase", kind, verdict("APPROVE", **ok),
        fixture(fx, edit_item(fx, phase="IMPLEMENTING")))
    # the other verdict kind at this item's phase
    other = next(k for k in KINDS if k != kind)
    rer(tag + "-notapplicable-nonmember-kind-other-stage", other, verdict("APPROVE", **ok), fixture(fx))
    # the stage baseline: a REVISE records it, a blocked baseline directory is the ingest's own path
    rer(tag + "-ok-edge-revise-baseline-existing", kind, verdict("REVISE", **ok), fixture(fx, {
        ".ai-review/wi/review-baselines/%s/VERDICT.md" % role: "old\n"}))
    # test_the_crash_window_is_retried_once_through_either_path: the state cannot be published (its
    # directory read-only) after the feedback file is stored; then the retry, with that file present
    rer(tag + "-crash-window-state-dir-read-only", kind, verdict("REVISE", **ok), fixture(fx),
        chmod={"docs/ai-workflow": "0o555"},
        normalize=[{"name": "tmp-paths", "where": "stdout:re:^PermissionError: "}])
    rer(tag + "-ok-hit-retry-after-crash-window", kind, verdict("REVISE", **ok),
        fixture(fx, {FEEDBACK: verdict("REVISE", **ok)}))
    # a baseline that cannot be written: the ingest's warning on stderr, the verdict still recorded
    rer(tag + "-ok-edge-baseline-blocked-warning", kind, verdict("REVISE", **ok), fixture(fx, {
        ".ai-review/wi/review-baselines": "a file where the directory goes\n"}))

# -- the generation metadata of the bundle manifest (`assert_local_generation_matches`, the plan row's
# first guard after the work item check, so before the bundle id matters): every fixture keeps its
# `generation_head:` line (compared, and equal); a `worktree_root:` line naming another directory and a
# `generation_head:` naming another commit are each refused. The equal `worktree_root:` cannot be a
# committed case: it is the run's own temp directory (see docs/protocol/p7.md).
MANIFEST = ".ai-review/wi/current/MANIFEST.md"
_P22 = FX["plan-2.2"]["ids"]
_ok22 = dict(rcid=_P22["P"], bundle=_P22["B"], base=_P22["base"], role="MANUAL_EXTERNAL_PLAN_REVIEW")
_manifest = FX["plan-2.2"]["repo"]["untracked"][MANIFEST]
assert "\ngeneration_head: " in _manifest and "worktree_root:" not in _manifest
rer("plan-22-refused-nonmember-manifest-worktree-root", "plan_review_verdict", verdict("APPROVE", **_ok22),
    fixture("plan-2.2", {MANIFEST: _manifest.replace("\ngeneration_head: ", "\nworktree_root: /elsewhere\ngeneration_head: ")}),
    normalize=[{"name": "tmp-paths", "where": "stdout:re:MANIFEST.md was generated in worktree "}])
_head = _manifest.split("\ngeneration_head: ")[1][:40]
rer("plan-22-refused-nonmember-manifest-generation-head", "plan_review_verdict", verdict("APPROVE", **_ok22),
    fixture("plan-2.2", {MANIFEST: _manifest.replace("generation_head: " + _head, "generation_head: " + "e" * 40)}))

# -- automatic gates (no GATE_POLICY.json): an APPROVE's ledger entry carries its audit, `run_ref`
# included (`D-GP-Trust`), and needs a `Reviewer model:` line (DistinctReviewerModelsRequiredError)
for fx, kind in (("plan-2.2-auto", "plan_review_verdict"), ("impl-2.2-auto", "implementation_review_verdict")):
    role, key, ledger = KINDS[kind]
    ids = FX[fx]["ids"]
    tag = fx.replace(".", "")
    ok = dict(rcid=ids[key], bundle=ids["B"], base=ids["base"], role=role)
    model = verdict("APPROVE", **ok).replace("Status: APPROVE\n", "Status: APPROVE\nReviewer model: openai/gpt-5\n")
    rer(tag + "-ok-hit-run-ref-recorded", kind, model, fixture(fx), run_ref="run-77")
    rer(tag + "-ok-absent-run-ref-recorded-null", kind, model, fixture(fx))
    rer(tag + "-ok-edge-run-ref-empty", kind, model, fixture(fx), run_ref="")
    rer(tag + "-ok-edge-run-ref-padded", kind, model, fixture(fx), run_ref=" run-77\n")
    rer(tag + "-ok-member-revise-no-audit", kind, verdict("REVISE", **ok), fixture(fx), run_ref="run-77")
    rer(tag + "-refused-absent-reviewer-model", kind, verdict("APPROVE", **ok), fixture(fx), run_ref="run-77")

# -- feedback-only rows (TestRecordExternalResultFeedbackOnly)
FEEDBACK_ONLY = [("fo-plan-1", "plan_review_verdict"), ("fo-impl-1", "implementation_review_verdict"),
                 ("fo-impl-21", "implementation_review_verdict")]
for tag, kind in FEEDBACK_ONLY:
    fx = {"fo-impl-21": "fo-impl-2.1"}.get(tag, tag)
    ids = FX[fx]["ids"]
    B, base = ids["B"], ids["base"]
    rer(tag + "-ok-member-revise-label", kind, verdict("REVISE", rcid="c" * 64, bundle=B, base=base), fixture(fx))
    rer(tag + "-ok-member-revise-no-label", kind, verdict("REVISE", bundle=B, base=base), fixture(fx))
    rer(tag + "-ok-member-approve", kind, verdict("APPROVE", bundle=B, base=base), fixture(fx))
    rer(tag + "-ok-edge-leading-whitespace", kind, " \n" + verdict("APPROVE", bundle=B, base=base), fixture(fx))
    rer(tag + "-ok-member-block", kind, verdict("BLOCK", bundle=B, base=base), fixture(fx), run_ref="run-5")
    rer(tag + "-refused-nonmember-work-item", kind, verdict("APPROVE", bundle=B, base=base, work_item="other-item"),
        fixture(fx))
    rer(tag + "-refused-nonmember-bundle", kind, verdict("APPROVE", bundle="f" * 64, base=base), fixture(fx))
    rer(tag + "-refused-absent-bundle", kind, verdict("APPROVE", base=base), fixture(fx))
    rer(tag + "-refused-hit-bundle-rejected", kind, verdict("APPROVE", bundle=B, base=base),
        fixture(fx, {REJECTED: "rejected by the test\n"}))
    first = verdict("APPROVE", bundle=B, base=base)
    rer(tag + "-refused-hit-current-verdict-differs", kind, verdict("REVISE", bundle=B, base=base),
        fixture(fx, {FEEDBACK: first}))
    rer(tag + "-ok-hit-current-verdict-same", kind, first, fixture(fx, {FEEDBACK: first}))
    rer(tag + "-ok-miss-earlier-round-replaced", kind, first,
        fixture(fx, {FEEDBACK: verdict("APPROVE", bundle="f" * 64, base=base)}))
# a feedback-only kind at a two-stage item's feedback-only phase is not (2.2, external phase)
rer("fo-plan-22-notapplicable-nonmember-version-phase", "plan_review_verdict",
    verdict("APPROVE", bundle=FX["fo-plan-1"]["ids"]["B"], base=FX["fo-plan-1"]["ids"]["base"]),
    fixture("fo-plan-1", edit_item("fo-plan-1", governing_workflow_version="2.2")))

# ============================================================================ applicability
# The kind check (before the state is read: the state is absent here) and the work item lookup.
APPROVE_P = verdict("APPROVE", rcid=FX["plan-2.2"]["ids"]["P"], bundle=FX["plan-2.2"]["ids"]["B"],
                    base=FX["plan-2.2"]["ids"]["base"], role="MANUAL_EXTERNAL_PLAN_REVIEW")
NO_STATE = fixture("plan-2.2", drop=[STATE])
NO_STATE["deleted"] = [STATE]
for name, kind in (("unknown", "no_such_kind"), ("empty", ""), ("upper", "Plan_review_verdict"),
                   ("padded", " plan_review_verdict"), ("reserved-looking", "functional_evidence_v2"),
                   ("stage-name", "plan")):
    rer("kind-invalid-nonmember-" + name, kind, "anything", NO_STATE)
for name, kind in (("int", 5), ("none", None), ("true", True), ("list", ["plan_review_verdict"]),
                   ("dict", {"plan_review_verdict": 1})):
    rer("kind-invalid-wrong-" + name, kind, "anything", NO_STATE)
rer("kind-order-kind-before-state", "no_such_kind", "x", NO_STATE)
rer("state-absent", "plan_review_verdict", APPROVE_P, NO_STATE)
rer("state-not-json", "plan_review_verdict", APPROVE_P, fixture("plan-2.2", {STATE: "{"}))
rer("state-invalid", "functional_evidence", "{}", fixture("plan-2.2", {STATE: "{}\n"}))
rer("state-wrong-list", "plan_review_verdict", APPROVE_P, fixture("plan-2.2", {STATE: "[]\n"}))
# DIV-FLOAT (D-007): a float in the state file (`"schema_version": 1.0`) is read by Python and refused
# by the Rust reader (`state_unreadable`), as in slice P3
rer("state-schema-version-float-divergence", "plan_review_verdict", APPROVE_P,
    fixture("plan-2.2", {STATE: state_text(dict(state_of("plan-2.2"), schema_version=1.0))}), defect="DIV-FLOAT")
for name, wid in (("unknown", "nope"), ("empty", ""), ("near-upper", "WI"), ("int", 5), ("none", None)):
    rer("work-item-miss-" + name, "plan_review_verdict", APPROVE_P, fixture("plan-2.2"), wid=wid)
rer("work-item-wrong-list", "plan_review_verdict", APPROVE_P, fixture("plan-2.2"), wid=["wi"])
# The governing version, at a minimal item (`load_valid_state` admits any value there): `not_applicable`
# before the kind's path.
def minimal(gv):
    item = h.base_work_item(phase="IMPLEMENTING", governing_workflow_version=gv, base_commit="0" * 40)
    if gv is ABSENT:
        del item["governing_workflow_version"]
    return {STATE: state_text(h.base_state(wi=item))}


for name, gv in (("3", "3"), ("2-0", "2.0"), ("padded", " 1"), ("trailing", "1 "), ("none", None),
                 ("absent", ABSENT), ("int", 1), ("true", True), ("empty", ""), ("list", ["1"]), ("dict", {})):
    for kind, text in (("plan_review_verdict", APPROVE_P), ("functional_evidence", "not json")):
        short = "plan" if kind == "plan_review_verdict" else "functional"
        rule = "notapplicable-wrong" if isinstance(gv, (list, dict, bool, int)) or gv is None else "notapplicable-nonmember"
        rer("gv-%s-%s-%s" % (rule, name, short), kind, text, fixture("plan-2.2", minimal(gv)))
# with a plan-review ledger, the validator hashes the version first: an unhashable one is its TypeError
for name, gv in (("list", ["2.2"]), ("dict", {})):
    rer("gv-order-validator-wrong-%s-ledger" % name, "plan_review_verdict", APPROVE_P,
        fixture("plan-2.2", edit_item("plan-2.2", governing_workflow_version=gv)))
for gv in ("1", "2.1", "2.2"):
    rer("gv-member-%s-wrong-phase" % gv.replace(".", ""), "plan_review_verdict", APPROVE_P, fixture("plan-2.2", minimal(gv)))

# ============================================================================ the evidence kinds
ANCHOR = FX["acceptance"]["ids"]["anchor"]


def acc(files=None):
    return fixture("acceptance", files)


def frec(head=None, **over):
    return json.dumps(gpt.functional_record(head or ANCHOR, **over))


def prpay(records=None, **kw):
    return gpt.reported_payload([gpt.pr_record(ANCHOR)] if records is None else records, ANCHOR, **kw)


def ev(label, kind, text, repo=None, setup=ORIGIN, **kw):
    return rer("ev-" + label, kind, text, acc() if repo is None else repo, setup=setup, **kw)


ev("functional-ok-policy-default", "functional_evidence", frec())
ev("functional-ok-policy-all-human", "functional_evidence", frec(), acc({POLICY: json.dumps(h.ALL_HUMAN_GATE_POLICY)}))
ev("functional-ok-policy-acceptance-human", "functional_evidence", frec(),
   acc({POLICY: json.dumps(gpt.ACCEPTANCE_HUMAN)}))
ev("functional-ok-member-status-failed", "functional_evidence", frec(status="failed"))
ev("functional-ok-edge-run-ref-flag-ignored", "functional_evidence", frec(), run_ref="run-42")
ev("functional-ok-edge-key-order", "functional_evidence",
   json.dumps(dict(reversed(list(gpt.functional_record(ANCHOR).items())))))
bad = gpt.functional_record(ANCHOR)
del bad["summary"]
ev("functional-refused-absent-summary", "functional_evidence", json.dumps(bad))
ev("functional-refused-nonmember-head", "functional_evidence", frec(head="e" * 40))
ev("functional-refused-nonmember-flow-id", "functional_evidence", frec(flow_id="Bad Flow"))
ev("functional-refused-nonmember-status", "functional_evidence", frec(status="ok"))
for name, text in (("not-json", "not json"), ("empty", ""), ("list", "[1, 2]"), ("str", '"s"'), ("int", "1"),
                   ("null", "null"), ("true", "true"), ("truncated", '{"flow_id": '),
                   ("bom", "﻿{}"), ("trailing-data", "{} {}")):
    ev("functional-invalid-input-" + name, "functional_evidence", text)
    ev("pr-invalid-input-" + name, "pr_review_result", text)
ev("functional-refused-falsy-empty-object", "functional_evidence", "{}")
# DIV-FLOAT (D-007): a float in an input is read by Python and refused by the Rust reader
rer("ev-functional-summary-float-divergence", "functional_evidence",
    json.dumps(gpt.functional_record(ANCHOR, summary={"ratio": 0.5})), acc(), setup=ORIGIN, defect="DIV-FLOAT")
# DIV-NESTING (D-008): a deep value in an input, stored in the state. At 120 lists inside the input
# object both sides record it; at 121 Python records it and Rust refuses it (the state it would
# write nests past 127 levels). One pair per evidence kind, at the boundary.
def nested(depth):
    value = 0
    for _ in range(depth):
        value = [value]
    return value


for depth, label in ((120, "ok-edge-summary-nesting-120"), (121, "summary-nesting-121-divergence")):
    rer("ev-functional-" + label, "functional_evidence",
        json.dumps(gpt.functional_record(ANCHOR, summary={"deep": nested(depth)})), acc(), setup=ORIGIN,
        defect="DIV-NESTING" if depth == 121 else None)
for depth, label in ((120, "ok-edge-fetched-by-nesting-120"), (121, "fetched-by-nesting-121-divergence")):
    payload = prpay()
    payload["forge"]["fetched_by"] = {"name": "orch", "version": "1", "deep": nested(depth)}
    rer("ev-pr-" + label, "pr_review_result", json.dumps(payload), acc(), setup=ORIGIN,
        defect="DIV-NESTING" if depth == 121 else None)
rer("ev-pr-number-float-divergence", "pr_review_result", json.dumps(dict(prpay(), extra=1.5)), acc(), setup=ORIGIN,
    defect="DIV-FLOAT")
# pr_review_result
ev("pr-ok-hit-reported", "pr_review_result", json.dumps(prpay()))
ev("pr-ok-edge-key-order", "pr_review_result", json.dumps(dict(reversed(list(prpay().items())))))
for name, value, flag in (("absent-flag", ABSENT, "run-42"), ("null-flag", None, "run-42"),
                          ("given-flag", "run-9", "run-42"), ("empty-flag", "", "run-42"),
                          ("absent-no-flag", ABSENT, None), ("null-no-flag", None, None),
                          ("absent-flag-empty", ABSENT, "")):
    payload = prpay()
    if value is ABSENT:
        del payload["run_ref"]
    else:
        payload["run_ref"] = value
    ev("pr-ok-run-ref-" + name, "pr_review_result", json.dumps(payload), run_ref=flag)
payload = prpay()
payload = {"run_ref": None, **payload}
ev("pr-ok-run-ref-null-first-flag", "pr_review_result", json.dumps(payload), run_ref="run-42")
# only an absent or `null` run_ref takes the flag: the other falsy values are kept
for name, value in (("false", False), ("zero", 0), ("list", []), ("dict", {})):
    payload = prpay()
    payload["run_ref"] = value
    ev("pr-ok-run-ref-falsy-%s-flag" % name, "pr_review_result", json.dumps(payload), run_ref="run-42")
# the flag is never merged into a functional record: without its own `run_ref` it is refused (the
# record's keys), and its `null` is recorded as `null`
record = gpt.functional_record(ANCHOR)
del record["run_ref"]
ev("functional-refused-absent-run-ref-flag", "functional_evidence", json.dumps(record), run_ref="run-42")
ev("functional-ok-edge-run-ref-null-flag-ignored", "functional_evidence", frec(run_ref=None), run_ref="run-42")
# DIV-LONE-SURROGATE (D-007): a lone surrogate escape in an evidence input is read by Python and
# refused by the Rust reader (`invalid_request`, as in slice P2). Python goes on: in the `reporter`
# its state write raises `UnicodeEncodeError` (`internal_error`), in the `flow_id` the pattern refuses
# it (`refused`).
for field in ("reporter", "flow_id"):
    rer("ev-functional-%s-lone-surrogate-divergence" % field.replace("_", "-"), "functional_evidence",
        json.dumps(gpt.functional_record(ANCHOR, **{field: "\ud800"})), acc(), setup=ORIGIN,
        defect="DIV-LONE-SURROGATE")
# DIV-FLOAT (D-007) inside the forge block's `raw`: Python records the fact; the Rust forge reader
# raises its float refusal as it is (slice FG), which this operation does not map
rer("ev-pr-raw-float-divergence", "pr_review_result",
    json.dumps(prpay([dict(gpt.pr_record(ANCHOR), extra=1.5)])), acc(), setup=ORIGIN, defect="DIV-FLOAT")
# DIV-NESTING (D-011), the reader's limit: 1,001 levels in a key the record may not hold; Python
# reads it and refuses the record's keys (`refused`), the Rust reader refuses the input
# (`invalid_request`, as in slice P2)
rer("ev-functional-extra-key-nesting-1001-divergence", "functional_evidence",
    json.dumps(dict(gpt.functional_record(ANCHOR), extra=nested(1000))), acc(), setup=ORIGIN,
    defect="DIV-NESTING")
ev("pr-refused-absent-forge", "pr_review_result", json.dumps({"run_ref": "r"}))
ev("pr-refused-absent-forge-flag", "pr_review_result", "{}", run_ref="run-1")
ev("pr-refused-nonmember-repository", "pr_review_result", json.dumps(prpay(repository="o/other")))
payload = prpay()
payload["forge"]["raw_sha256"] = "0" * 64
ev("pr-refused-nonmember-digest", "pr_review_result", json.dumps(payload))
raw = "not json"
payload = prpay()
payload["forge"].update(raw=raw, raw_sha256=hashlib.sha256(raw.encode()).hexdigest())
ev("pr-refused-nonmember-raw", "pr_review_result", json.dumps(payload))
payload = prpay()
payload["forge"] = "github"
ev("pr-refused-wrong-forge-str", "pr_review_result", json.dumps(payload))
ev("pr-refused-absent-origin", "pr_review_result", json.dumps(prpay()), setup=None)
ev("pr-refused-nonmember-origin", "pr_review_result", json.dumps(prpay()),
   setup=[{"git": ["remote", "add", "origin", "https://example.com/o/r.git"]}])
payload = prpay()
payload["forge"]["queried_commit"] = "e" * 40
ev("pr-ok-edge-queried-commit-unknown", "pr_review_result", json.dumps(payload))

# ============================================================================ _record_evidence
for label, kind, text, flag in (
        ("functional-ok", "functional_evidence", frec(), None),
        ("pr-ok", "pr_review_result", json.dumps(prpay()), None),
        ("pr-ok-run-ref-merged", "pr_review_result", json.dumps({k: v for k, v in prpay().items() if k != "run_ref"}),
         "run-42"),
        ("other-kind-is-pr-branch", "other", json.dumps({"run_ref": "r"}), None),
        ("other-kind-invalid-input", "other", "[]", None),
        ("functional-invalid-input", "functional_evidence", "1", None)):
    fn_case("rev", label, "_record_evidence", [".", "wi", kind, text], acc(), run_ref=flag, setup=ORIGIN)
fn_case("rev", "work-item-miss", "_record_evidence", [".", "nope", "functional_evidence", frec()], acc(),
        setup=ORIGIN)

# ============================================================================ op_record_external_result
FO_V = verdict("APPROVE", bundle=FX["fo-plan-1"]["ids"]["B"], base=FX["fo-plan-1"]["ids"]["base"])


def op(label, kind, path, files, base="fo-plan-1", run_ref=None, chmod=None, setup=None, wid="wi"):
    return fn_case("op", label, "op_record_external_result", [".", wid, kind, path], fixture(base, files),
                   run_ref=run_ref, chmod=chmod, setup=setup)


op("ok-relative", "plan_review_verdict", INPUT, {INPUT: FO_V})
op("ok-dot-slash-doubled", "plan_review_verdict", "./.ai-review//p7-input/v.md", {INPUT: FO_V})
op("ok-dotdot", "plan_review_verdict", ".ai-review/p7-input/../p7-input/v.md", {INPUT: FO_V})
op("ok-edge-crlf-normalised", "plan_review_verdict", INPUT, {INPUT: FO_V.replace("\n", "\r\n")})
op("ok-edge-lone-cr-normalised", "plan_review_verdict", INPUT, {INPUT: FO_V.replace("\n", "\r")})
op("edge-bom-kept", "plan_review_verdict", INPUT, {INPUT: "﻿" + FO_V})
op("ok-edge-no-final-newline", "plan_review_verdict", INPUT, {INPUT: FO_V.rstrip("\n")})
op("ok-edge-final-newlines-three", "plan_review_verdict", INPUT, {INPUT: FO_V + "\n\n"})
op("ok-edge-leading-blank-lines", "plan_review_verdict", INPUT, {INPUT: "\n \t\n" + FO_V})
op("ok-edge-utf8-text", "plan_review_verdict", INPUT, {INPUT: FO_V + "café — \U0001f600\n"})
op("miss-absent", "plan_review_verdict", INPUT, {})
op("miss-absent-trailing-slash", "plan_review_verdict", "missing/", {})
op("miss-absent-dot-slash", "plan_review_verdict", "./missing//x", {})
op("miss-empty-path-is-dot", "plan_review_verdict", "", {})
op("miss-directory", "plan_review_verdict", ".ai-review/p7-input", {INPUT: FO_V})
op("miss-not-a-directory", "plan_review_verdict", INPUT + "/x", {INPUT: FO_V})
op("miss-unreadable", "plan_review_verdict", INPUT, {INPUT: FO_V}, chmod={INPUT: "0o000"})
op("miss-not-utf8", "plan_review_verdict", INPUT, {INPUT: {"base64": base64.b64encode(b"Status: \xff\n").decode()}})
op("miss-not-utf8-truncated", "plan_review_verdict", INPUT,
   {INPUT: {"base64": base64.b64encode(FO_V.encode() + b"\xe2\x82").decode()}})
op("miss-not-utf8-surrogate", "plan_review_verdict", INPUT,
   {INPUT: {"base64": base64.b64encode(b"ok \xed\xa0\x80\n").decode()}})
op("miss-nul-in-path", "plan_review_verdict", "a\0b", {})
op("miss-unicode-path", "plan_review_verdict", "café.md", {})
op("order-kind-before-read", "no_such_kind", "missing", {})
op("order-kind-wrong-before-read", None, "missing", {})
op("order-read-before-state", "plan_review_verdict", "missing", {STATE: "{"})
op("order-read-before-work-item", "plan_review_verdict", "missing", {}, wid="nope")
op("functional-ok", "functional_evidence", INPUT, {INPUT: frec()}, base="acceptance", setup=ORIGIN)
op("pr-ok-run-ref", "pr_review_result", INPUT,
   {INPUT: json.dumps({k: v for k, v in prpay().items() if k != "run_ref"})}, base="acceptance",
   run_ref="run-42", setup=ORIGIN)
op("pr-invalid-input-crlf", "pr_review_result", INPUT, {INPUT: "[\r\n]"}, base="acceptance", setup=ORIGIN)

# ============================================================================ CLI
# The envelope's `basis.state_identity` hashes the item, whose stamps are the run's clock: the
# wrapper replaces it on both sides (exit status kept). Only the cases that write a stamp use it.
# The `x` after the output keeps its final newlines through `$(...)`, so a missing or doubled final
# newline is compared too (GNU sed keeps a last line without one).
SCRUB = ('out=$("$@"; code=$?; printf x; exit $code); code=$?; printf "%s" "${out%x}" | '
         'sed -E \'s/"state_identity": "[0-9a-f]{64}"/"state_identity": "<identity>"/\'; exit $code')
CLI = {}


def cli(label, argv, base, files=None, scrub=False, setup_git=False, chmod=None, cd=None):
    cid = "protocol-p7-cli-" + label
    check_label(cid)
    py, rs = PY + argv, RS + argv
    if cd:
        wrap = "cd %s && exec \"$@\"" % cd
        py, rs = ["sh", "-c", wrap, "sh", *py], ["sh", "-c", wrap, "sh", *rs]
    elif setup_git:
        # the origin of the acceptance fixture, added before the command on both sides
        pre = "git remote add origin https://github.com/o/r.git && "
        wrap = pre + ('exec "$@"' if not scrub else SCRUB)
        py, rs = ["sh", "-c", wrap, "sh", *py], ["sh", "-c", wrap, "sh", *rs]
    elif scrub:
        py, rs = ["sh", "-c", SCRUB, "sh", *py], ["sh", "-c", SCRUB, "sh", *rs]
    case = {"id": cid, "kind": "cli", "description": label, "argv": {"python": py, "rust": rs},
            "cwd_tree": False, "env": {}, "normalize": [{"name": "workflow-release", "where": "stdout:$.workflow_release"}],
            "repo": fixture(base, files)}
    if chmod:
        case["chmod"] = chmod
    CASES[cid] = case
    CLI[cid] = case


def rec(kind, path=INPUT, *extra):
    return ["record-external-result", "--work-item", "wi", "--kind", kind, "--input", path, *extra]


P22 = FX["plan-2.2"]["ids"]
V22 = verdict("APPROVE", rcid=P22["P"], bundle=P22["B"], base=P22["base"], role="MANUAL_EXTERNAL_PLAN_REVIEW")
I22 = FX["impl-2.2"]["ids"]
VI22 = verdict("REVISE", rcid=I22["I"], bundle=I22["B"], base=I22["base"], role="MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW")
cli("fo-ok", rec("plan_review_verdict"), "fo-plan-1", {INPUT: FO_V})
cli("fo-ok-repo-root-flag", ["--repo-root", "."] + rec("plan_review_verdict") + ["--run-ref", "r-1"], "fo-plan-1",
    {INPUT: FO_V})
cli("fo-ok-equals-and-abbrev", ["record-external-result", "--work=wi", "--kind=plan_review_verdict",
                                "--in=" + INPUT], "fo-plan-1", {INPUT: FO_V})
cli("fo-refused-conflict", rec("plan_review_verdict"), "fo-plan-1",
    {INPUT: verdict("REVISE", bundle=FX["fo-plan-1"]["ids"]["B"], base=FX["fo-plan-1"]["ids"]["base"]),
     FEEDBACK: FO_V})
cli("fo-refused-foreign", rec("plan_review_verdict"), "fo-plan-1",
    {INPUT: verdict("APPROVE", bundle=FX["fo-plan-1"]["ids"]["B"], base=FX["fo-plan-1"]["ids"]["base"],
                    work_item="other")})
cli("plan22-ok-approve", rec("plan_review_verdict"), "plan-2.2", {INPUT: V22}, scrub=True)
cli("impl22-ok-baseline-blocked-warning", rec("implementation_review_verdict"), "impl-2.2",
    {INPUT: VI22, ".ai-review/wi/review-baselines": "a file where the directory goes\n"}, scrub=True)
PA = FX["plan-2.2-auto"]["ids"]
VA = verdict("APPROVE", rcid=PA["P"], bundle=PA["B"], base=PA["base"], role="MANUAL_EXTERNAL_PLAN_REVIEW").replace(
    "Status: APPROVE\n", "Status: APPROVE\nReviewer model: openai/gpt-5\n")
cli("plan22-auto-ok-run-ref", rec("plan_review_verdict", INPUT, "--run-ref", "run-7"), "plan-2.2-auto",
    {INPUT: VA}, scrub=True)
# --input is the process's working directory's, --repo-root another directory
cli("cwd-subdir-input-relative-to-cwd", ["--repo-root", ".."] + rec("plan_review_verdict", "../" + INPUT),
    "fo-plan-1", {INPUT: FO_V}, cd="docs")
cli("cwd-subdir-input-relative-to-repo-root-misses", ["--repo-root", ".."] + rec("plan_review_verdict"),
    "fo-plan-1", {INPUT: FO_V}, cd="docs")
cli("impl22-ok-revise-run-ref", rec("implementation_review_verdict", INPUT, "--run-ref", "run-7"), "impl-2.2",
    {INPUT: VI22}, scrub=True)
cli("plan22-refused-stale", rec("plan_review_verdict"), "plan-2.2",
    {INPUT: verdict("APPROVE", rcid="e" * 64, bundle=P22["B"], role="MANUAL_EXTERNAL_PLAN_REVIEW")})
cli("plan22-notapplicable-phase", rec("plan_review_verdict"), "plan-2.2",
    {INPUT: V22, **edit_item("plan-2.2", phase="IMPLEMENTING")})
cli("plan22-notapplicable-other-kind", rec("implementation_review_verdict"), "plan-2.2", {INPUT: V22})
cli("gv-notapplicable", rec("plan_review_verdict"), "plan-2.2", {INPUT: V22, **minimal("3")})
cli("unknown-work-item", ["record-external-result", "--work-item", "nope", "--kind", "plan_review_verdict",
                          "--input", INPUT], "plan-2.2", {INPUT: V22})
cli("invalid-kind", rec("no_such_kind", "missing"), "plan-2.2")
cli("invalid-input-missing", rec("plan_review_verdict", "missing.md"), "plan-2.2")
cli("invalid-input-directory", rec("plan_review_verdict", "docs"), "plan-2.2")
cli("invalid-input-not-utf8", rec("plan_review_verdict"), "plan-2.2",
    {INPUT: {"base64": base64.b64encode(b"\xff\xfe").decode()}})
cli("invalid-input-unreadable", rec("plan_review_verdict"), "plan-2.2", {INPUT: V22}, chmod={INPUT: "0o000"})
cli("state-invalid", rec("plan_review_verdict"), "plan-2.2", {INPUT: V22, STATE: "{}\n"})
cli("state-unreadable", rec("plan_review_verdict"), "plan-2.2", {INPUT: V22, STATE: "{"})
cli("functional-ok", rec("functional_evidence"), "acceptance", {INPUT: frec()}, scrub=True, setup_git=True)
cli("functional-refused-evidence", rec("functional_evidence"), "acceptance", {INPUT: frec(head="e" * 40)},
    setup_git=True)
cli("functional-invalid-input", rec("functional_evidence"), "acceptance", {INPUT: "[]"}, setup_git=True)
cli("pr-ok-run-ref-merged", rec("pr_review_result", INPUT, "--run-ref", "run-42"), "acceptance",
    {INPUT: json.dumps({k: v for k, v in prpay().items() if k != "run_ref"})}, scrub=True, setup_git=True)
# the CLI passes the values as given: `--run-ref ""` is recorded as "" (not absent), the kind's case,
# a padded work item and a padded input path are not normalised
cli("plan22-auto-ok-run-ref-empty", rec("plan_review_verdict", INPUT, "--run-ref", ""), "plan-2.2-auto",
    {INPUT: VA}, scrub=True)
cli("invalid-kind-near-upper", rec("Plan_review_verdict"), "fo-plan-1", {INPUT: FO_V})
cli("unknown-work-item-near-padded", ["record-external-result", "--work-item", " wi", "--kind",
                                      "plan_review_verdict", "--input", INPUT], "fo-plan-1", {INPUT: FO_V})
cli("invalid-input-near-padded", rec("plan_review_verdict", " " + INPUT), "fo-plan-1", {INPUT: FO_V})
cli("pr-refused-forge", rec("pr_review_result"), "acceptance", {INPUT: json.dumps({"run_ref": "r"})},
    setup_git=True)

if OUT.exists():
    for d in OUT.glob("protocol-p7-*"):
        shutil.rmtree(d)
OUT.mkdir(parents=True, exist_ok=True)
for cid, case in sorted(CASES.items()):
    d = OUT / cid
    d.mkdir()
    (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n")
fams = {}
for cid in CASES:
    fam = cid.split("-")[2]
    fams[fam] = fams.get(fam, 0) + 1
print(len(CASES), fams)
