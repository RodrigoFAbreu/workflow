#!/usr/bin/env python3
"""Write the `protocol-p5c-*` cases of slice P5c (`case.json`; the fixture is a `repo` spec) into
OUTDIR, the full set before the trim; `parity.py record OUTDIR` writes `expected/`. Deterministic.
WT is the checkout whose frozen `scripts/` the cases are built against. Each case's decision is
checked here against the frozen Python before it is written (`EXPECT`), so a rule that stops
reaching its row fails the generation.

The fixtures (`fixture.py`) are the items of `plan_item_at` (all-human policy) and `at_approval`
(the default policy) at the three ready plan phases, both two-stage versions, and their mutations.
Families, through the P5a wrappers and shim ops:
- `decide`: every pair rows 10-16 cover (`pair-*`); each row's match and pass at every pair it
  covers (rows 10, 11, 11a, 13, 14a/14b, 15/16 by their conditions: drift, a current BLOCK, a moved
  HEAD or another worktree, an unrecorded manual verdict, the automatic gate satisfiable or not,
  each unreachable cause); each condition function's branches (`fb`'s absent, other-item and
  unparsable files, `content_current`'s fresh id, `unrecorded_manual_verdict`'s role, status and
  ledger, the policy object's lowering); malformed and type-confused fields (the ledger, the
  feedback's fields, `base_commit`); the condition calls that refuse or raise (`condition_refused`
  for an undeclared Workflow class, the exception frame for a builtin);
- `evaluate`: `evaluate_catalogue` with the `(row, function)` calls reached, one per call sequence;
- `op-next-action` and `e2e-*`: the state read from the fixture, and `next-action` through the
  script and the binary;
- `*-divergence` (`decide` and `e2e`): the registered divergences of the files rows 14a to 16 are
  the first of `next-action` to read (`GATE_POLICY.json` in the working tree and in the history,
  the committed state blobs of an adoption): a float, deep nesting, a lone surrogate. Each names
  its `defects.toml` entry; `parity.py record-rust` writes its `expected-rust/`.

A case's `expect` is what the frozen Python answers, a divergence case's included; `check` holds a
case to a property of that answer the row alone does not show.

Usage: gen_cases.py WT OUTDIR"""
import argparse
import copy
import json
import pathlib
import re
import sys

WT = pathlib.Path(sys.argv[1]).resolve()
sys.path.append(str(WT / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
OUT = pathlib.Path(sys.argv[2])
HERE = pathlib.Path(__file__).resolve().parent
sys.path[:0] = [str(frozen_scripts()), str(WT / "rust/parity"), str(WT / "rust/parity/adapters"), str(HERE),
                str(HERE.parent / "protocol_p8")]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_state as ws  # noqa: E402
import fixture as F  # noqa: E402
import finalize as P8  # noqa: E402  (the internal-error runner and its note)

W = "parity_wrappers."
FUNCS = {
    "decide": (W + "p5a_decide", "protocol.decide"),
    "op-next-action": (W + "p5a_op_next_action", "protocol.op_next_action"),
    "evaluate": (W + "p5a_evaluate_catalogue", "protocol.evaluate_catalogue"),
}
LOCAL, MANUAL, APPROVAL = "AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL"
READY = (LOCAL, MANUAL, APPROVAL)
REVIEW = (LOCAL, MANUAL)
VERSIONS = ("2.1", "2.2")
WI = F.WI
STATE = F.STATE
cases, seen, WRONG = [], set(), []


def slug(text):
    return text.lower().replace("_", "-").replace(".", "")


def tag(phase, gv):
    short = {LOCAL: "local", MANUAL: "manual", APPROVAL: "approval"}[phase]
    return "%s-%s" % (short, slug(gv))


def outcome(fn, spec, state, args_tail, chmod=None):
    """What the frozen Python answers: `(the row, or the exception's class; the decision or None)`."""
    def call():
        if fn == "decide":
            return p.decide(pathlib.Path("."), state, *args_tail)
        if fn == "evaluate":
            return p.evaluate_catalogue(pathlib.Path("."), state, WI)[0]
        return p.op_next_action(pathlib.Path("."), argparse.Namespace(work_item=None, expect_state_identity=None))
    try:
        d = F.run_in(spec, call, chmod)
    except p.ProtocolError as exc:
        return "protocol:" + exc.code, None
    except Exception as exc:  # noqa: BLE001
        return "raise:" + type(exc).__name__, None
    if d["reason"]["code"] == "condition_refused":
        return "refused:" + d["row"], d
    return d["row"], d


def checked(cid, fn, spec, state, expect, args_tail=(), chmod=None, check=None):
    """Hold a case to the frozen Python: its row (`expect`) and, with `check`, a property of its
    decision."""
    assert cid not in seen, cid
    seen.add(cid)
    got, decision = outcome(fn, spec, state, args_tail, chmod)
    if got != expect:
        WRONG.append((cid, got, expect))
    elif check is not None and not check(decision):
        WRONG.append((cid, "%s, without the property the case is for" % got, expect))


def add(fn, name, spec, state, expect, args_tail=(), chmod=None, normalize=None, defect=None, check=None):
    cid = "protocol-p5c-%s-%s" % (fn, name)
    checked(cid, fn, spec, state, expect, args_tail, chmod, check)
    args = [".", state] + list(args_tail) if fn == "decide" else [".", state, WI] if fn == "evaluate" else [".", None, None]
    cases.append((cid, fn, args, spec, name, chmod, normalize or [], defect))


def item(phase, gv="2.2", policy="human", **kw):
    return F.plan_item(phase, gv, policy=policy, **kw)


def write(rel, text):
    def m(root, state, ids):
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(text, bytes):
            path.write_bytes(text)
        else:
            path.write_text(text(ids) if callable(text) else text)
    return m


def chain(*ms):
    def m(root, state, ids):
        changed = None
        for one in ms:
            new = one(root, state if changed is None else changed, ids)
            if new is not None:
                changed = new
                (root / STATE).write_text(F.dumps(new))
        return changed
    return m


FB = ".ai-review/%s/feedback/REVIEW_FEEDBACK.md" % WI
PLAN_DOC = "docs/ai-workflow/WORKFLOW_V2_PLAN.md"


def feedback(status, **kw):
    """A REVIEW_FEEDBACK.md writer; `rcid`/`bundle`/`base` given as `"P"`, `"B"`, `"base"` name the
    fixture's own ids."""
    def text(ids):
        args = {k: (ids[v] if v in ("P", "B", "base") else v) for k, v in kw.items()}
        return F.verdict(status, **args)
    return write(FB, text)


def edit_item(**fields):
    def m(root, state, ids):
        state = copy.deepcopy(state)
        for k, v in fields.items():
            if v == "ABSENT":
                state["work_items"][WI].pop(k, None)
            else:
                state["work_items"][WI][k] = v(state["work_items"][WI], ids) if callable(v) else v
        return state
    return m


def drift(root, state, ids):
    path = root / PLAN_DOC
    path.write_text(path.read_text() + "drift\n")


def git(*args):
    import subprocess
    def m(root, state, ids):
        subprocess.run(["git", *args], cwd=root, check=True, capture_output=True)
    return m


def move_head(root, state, ids):
    """`workflow_protocol_test.move_head`: a state-only commit past the bundle's generation_head."""
    state = copy.deepcopy(state)
    state["work_items"][WI]["last_transition"] = "unrelated state-only commit"
    (root / STATE).write_text(F.dumps(state))
    git("add", "--", STATE)(root, state, ids)
    git("commit", "-q", "-m", "unrelated state-only commit")(root, state, ids)
    return state


def remove(rel):
    def m(root, state, ids):
        (root / rel).unlink()
    return m


D = "decide"

# ---------------------------------------------------------------- every pair rows 10-16 cover
for gv in VERSIONS:
    for phase, expect in ((LOCAL, "12"), (MANUAL, "14"), (APPROVAL, "15")):
        spec, st, _ = item(phase, gv)
        add(D, "pair-%s" % tag(phase, gv), spec, st, expect)
    for phase, expect in ((LOCAL, "12"), (MANUAL, "14"), (APPROVAL, "14a")):
        spec, st, _ = item(phase, gv, "default")
        add(D, "pair-%s-default-policy" % tag(phase, gv), spec, st, expect)

# ---------------------------------------------------------------- row 10: each blocking status
for gv in VERSIONS:
    for phase in READY:
        spec, st, _ = item(phase, gv, mutate=drift)
        add(D, "row-10-drift-%s" % tag(phase, gv), spec, st, "10")
for phase in READY:
    spec, st, _ = item(phase, "2.2", mutate=write(".ai-review/%s/current/TEST_RESULTS.md" % WI, "tampered\n"))
    add(D, "row-10-bundle-unverified-%s" % tag(phase, "2.2"), spec, st, "10")
spec, st, _ = item(LOCAL, "2.1", mutate=remove(".ai-review/%s/review-bundle.tar.gz" % WI))
add(D, "row-10-bundle-unverified-archive-missing", spec, st, "10")
spec, st, _ = item(MANUAL, "2.2", mutate=edit_item(plan_review_binding="ABSENT"))
add(D, "row-10-legacy-verifies-no-record", spec, st, "14")
spec, st, _ = item(APPROVAL, "2.1", mutate=chain(edit_item(plan_review_binding="ABSENT"),
                                                remove(".ai-review/%s/current/MANIFEST.md" % WI)))
add(D, "row-10-legacy-unverified-no-manifest", spec, st, "10")
spec, st, _ = item(LOCAL, "2.2", mutate=chain(edit_item(plan_review_binding="ABSENT"), drift))
add(D, "row-10-legacy-drift", spec, st, "10")

# ---------------------------------------------------------------- row 11: a current BLOCK
for gv in VERSIONS:
    for phase in REVIEW:
        spec, st, _ = item(phase, gv, mutate=feedback("BLOCK", rcid="P", bundle="B", base="base", role=F.LOCAL))
        add(D, "row-11-block-%s" % tag(phase, gv), spec, st, "11")
spec, st, _ = item(MANUAL, "2.2", mutate=feedback("BLOCK", rcid="P", role=F.MANUAL, work_item=None))
add(D, "row-11-block-no-work-item", spec, st, "11")
spec, st, _ = item(LOCAL, "2.2", mutate=feedback("BLOCK", rcid="P"))
add(D, "row-11-block-no-role", spec, st, "11")
# the row's pass: not current, or not BLOCK
for name, fbm, expect in (
        ("other-rcid", feedback("BLOCK", rcid="e" * 64, role=F.LOCAL), "12"),
        ("no-rcid", feedback("BLOCK", bundle="B", base="base", role=F.LOCAL), "12"),
        ("other-item", feedback("BLOCK", rcid="P", work_item="other"), "12"),
        ("item-upper", feedback("BLOCK", rcid="P", work_item="WI"), "12"),
        ("item-prefix", feedback("BLOCK", rcid="P", work_item=WI[:1]), "12"),
        ("item-extends", feedback("BLOCK", rcid="P", work_item=WI + "2"), "12"),
        ("approve", feedback("APPROVE", rcid="P", role=F.LOCAL), "12"),
        ("revise", feedback("REVISE", rcid="P", role=F.LOCAL), "12"),
        ("status-lower", write(FB, lambda ids: F.verdict("block", rcid=ids["P"])), "12"),
        ("status-absent", write(FB, lambda ids: F.verdict(None, rcid=ids["P"])), "12"),
        ("rcid-upper", write(FB, lambda ids: F.verdict("BLOCK", rcid=ids["P"].upper())), "11"),
        ("rcid-short", write(FB, lambda ids: F.verdict("BLOCK", rcid=ids["P"][:-1])), "12"),
        ("empty-file", write(FB, ""), "12"),
        ("crlf", write(FB, lambda ids: F.verdict("BLOCK", rcid=ids["P"]).replace("\n", "\r\n")), "11"),
        ("multibyte", write(FB, lambda ids: "é " + F.verdict("BLOCK", rcid=ids["P"])), "11"),
        ("flat-layout-file", write(".ai-review/feedback/REVIEW_FEEDBACK.md",
                                   lambda ids: F.verdict("BLOCK", rcid=ids["P"])), "12")):
    spec, st, _ = item(LOCAL, "2.2", mutate=fbm)
    add(D, "row-11-pass-%s" % name, spec, st, expect)
spec, st, _ = item(MANUAL, "2.1", mutate=chain(feedback("BLOCK", rcid="P", role=F.MANUAL), drift))
add(D, "row-11-block-but-drifted", spec, st, "10")
spec, st, _ = item(MANUAL, "2.2", mutate=chain(feedback("BLOCK", rcid="P", role=F.MANUAL),
                                              edit_item(plan_review_binding="ABSENT")))
add(D, "row-11-block-legacy-no-fresh-id", spec, st, "11")

# ---------------------------------------------------------------- row 11a: the generation check
for gv in VERSIONS:
    spec, st, _ = item(LOCAL, gv, mutate=move_head)
    add(D, "row-11a-head-moved-%s" % tag(LOCAL, gv), spec, st, "11a")
    spec, st, _ = item(MANUAL, gv, mutate=move_head)
    add(D, "row-11a-head-moved-no-fb-%s" % tag(MANUAL, gv), spec, st, "14")
    spec, st, _ = item(MANUAL, gv, mutate=chain(move_head, feedback("APPROVE", rcid="P", role=F.MANUAL)))
    add(D, "row-11a-head-moved-unrecorded-%s" % tag(MANUAL, gv), spec, st, "11a")
for name, fbm, expect in (
        ("local-role", feedback("APPROVE", rcid="P", role=F.LOCAL), "14"),
        ("block-current", feedback("BLOCK", rcid="P", role=F.MANUAL), "11"),
        ("revise", feedback("REVISE", rcid="P", role=F.MANUAL), "11a"),
        ("other-rcid", feedback("APPROVE", rcid="e" * 64, role=F.MANUAL), "14")):
    spec, st, _ = item(MANUAL, "2.2", mutate=chain(move_head, fbm))
    add(D, "row-11a-head-moved-manual-%s" % name, spec, st, expect)
spec, st, _ = item(LOCAL, "2.2", mutate=chain(move_head, git("reset", "-q", "--soft", "HEAD~1")))
add(D, "row-11a-head-moved-back", spec, st, "12")
# another worktree root: the manifest records a root the run's is not (a regenerated bundle)
def other_root(root, state, ids):
    F._bundle(root, ids["P"], ids["head"], manifest_extra="worktree_root: /nonexistent-p5c\n")


spec, st, _ = item(LOCAL, "2.2", mutate=other_root)
add(D, "row-11a-other-worktree-root", spec, st, "11a",
    normalize=[{"name": "tmp-paths", "where": "stdout:$.reason.text"}])
spec, st, _ = item(LOCAL, "2.2", mutate=write(".ai-review/%s/current/MANIFEST.md" % WI, lambda ids: (
    "# Review bundle manifest\n\nstage: plan\nwork_item_id: wi\nplan_revision: 1\n")))
add(D, "row-11a-manifest-without-ids", spec, st, "10")
# a wrapper-only regeneration (the same content, a new bundle_id: the binding holds, advisory)
def regenerate(root, state, ids):
    F._bundle(root, ids["P"], ids["head"], extra="wrapper-only rerun\n")


for name, phase, fbm, expect in (
        ("local", LOCAL, None, "12"), ("local-block", LOCAL, feedback("BLOCK", rcid="P", bundle="B", base="base"), "11"),
        ("manual", MANUAL, None, "14"),
        ("manual-revise", MANUAL, feedback("REVISE", rcid="P", bundle="B", role=F.MANUAL), "13"),
        ("manual-block", MANUAL, feedback("BLOCK", rcid="P", bundle="B", role=F.MANUAL), "11"),
        ("approval", APPROVAL, None, "15")):
    spec, st, _ = item(phase, "2.2", mutate=chain(regenerate, *([fbm] if fbm else [])))
    add(D, "wrapper-only-regeneration-%s" % name, spec, st, expect)


# ---------------------------------------------------------------- row 13: an unrecorded manual verdict
for gv in VERSIONS:
    for status in ("APPROVE", "REVISE"):
        spec, st, _ = item(MANUAL, gv, mutate=feedback(status, rcid="P", role=F.MANUAL, work_item=None))
        add(D, "row-13-%s-%s" % (slug(status), tag(MANUAL, gv)), spec, st, "13")
for name, fbm, mut, expect in (
        ("role-lowercase", feedback("APPROVE", rcid="P", role="manual_external_plan_review"), None, "13"),
        ("role-local", feedback("APPROVE", rcid="P", role=F.LOCAL), None, "14"),
        ("role-local-lowercase", feedback("APPROVE", rcid="P", role="local_model_plan_review"), None, "14"),
        ("role-absent", feedback("APPROVE", rcid="P"), None, "14"),
        ("role-upper-space", feedback("APPROVE", rcid="P", role="MANUAL_EXTERNAL_PLAN_REVIEW "), None, "13"),
        ("role-mixed-case", feedback("APPROVE", rcid="P", role="Manual_External_Plan_Review"), None, "14"),
        ("status-block", feedback("BLOCK", rcid="P", role=F.MANUAL), None, "11"),
        ("status-lower", write(FB, lambda ids: F.verdict("approve", rcid=ids["P"], role=F.MANUAL)), None, "14"),
        ("other-rcid", feedback("APPROVE", rcid="f" * 64, role=F.MANUAL), None, "14"),
        ("other-item", feedback("APPROVE", rcid="P", role=F.MANUAL, work_item="other"), None, "14"),
        ("recorded", feedback("APPROVE", rcid="P", role=F.MANUAL),
         edit_item(plan_review_stages=lambda w, ids: dict(w["plan_review_stages"], **{F.MANUAL: {"verdict": "APPROVE"}})),
         "14"),
        ("recorded-null", feedback("APPROVE", rcid="P", role=F.MANUAL),
         edit_item(plan_review_stages=lambda w, ids: dict(w["plan_review_stages"], **{F.MANUAL: None})), "13"),
        ("recorded-lowercase-key-conflicts", feedback("APPROVE", rcid="P", role=F.MANUAL),
         edit_item(plan_review_stages=lambda w, ids: dict(w["plan_review_stages"], manual_external_plan_review={"v": 1})),
         "raise:AmbiguousPlanReviewStageKeyError"),
        ("recorded-lowercase-key", feedback("APPROVE", rcid="P", role=F.MANUAL),
         edit_item(plan_review_stages=lambda w, ids: dict({k: v for k, v in w["plan_review_stages"].items()
                                                           if k != F.MANUAL}, manual_external_plan_review={"v": 1})),
         "14"),
        ("recorded-other-content", feedback("APPROVE", rcid="P", role=F.MANUAL),
         edit_item(plan_review_stages=lambda w, ids: dict(w["plan_review_stages"], review_content_id="d" * 64,
                                                          **{F.MANUAL: {"v": 1}})), "13"),
        ("stages-ambiguous", feedback("APPROVE", rcid="P", role=F.MANUAL),
         edit_item(plan_review_stages=lambda w, ids: dict(w["plan_review_stages"], local_model_plan_review={"x": 2})),
         "raise:AmbiguousPlanReviewStageKeyError"),
        ("stages-duplicate-equal", feedback("APPROVE", rcid="P", role=F.MANUAL),
         edit_item(plan_review_stages=lambda w, ids: dict(w["plan_review_stages"],
                                                          local_model_plan_review=w["plan_review_stages"][F.LOCAL])),
         "13"),
        ("stages-empty", feedback("APPROVE", rcid="P", role=F.MANUAL), edit_item(plan_review_stages={}), "13"),
        ("stages-null", feedback("APPROVE", rcid="P", role=F.MANUAL), edit_item(plan_review_stages=None), "13"),
        ("stages-list", feedback("APPROVE", rcid="P", role=F.MANUAL), edit_item(plan_review_stages=[1]),
         "raise:AttributeError"),
        ("stages-empty-list", feedback("APPROVE", rcid="P", role=F.MANUAL), edit_item(plan_review_stages=[]), "13"),
        ("stages-str", feedback("APPROVE", rcid="P", role=F.MANUAL), edit_item(plan_review_stages="x"),
         "raise:AttributeError"),
        ("stages-zero", feedback("APPROVE", rcid="P", role=F.MANUAL), edit_item(plan_review_stages=0), "13"),
        ("stages-rcid-int", feedback("APPROVE", rcid="P", role=F.MANUAL),
         edit_item(plan_review_stages=lambda w, ids: dict(w["plan_review_stages"], review_content_id=5,
                                                          **{F.MANUAL: {"v": 1}})), "13"),
        ("no-feedback-stages-list", None, edit_item(plan_review_stages=[1]), "raise:AttributeError")):
    mut = chain(*(m for m in (fbm, mut) if m is not None))
    spec, st, _ = item(MANUAL, "2.2", mutate=mut)
    add(D, "row-13-%s" % name, spec, st, expect)
# at the local phase row 11a does not ask, so a malformed ledger is not read
spec, st, _ = item(LOCAL, "2.2", mutate=edit_item(plan_review_stages=[1]))
add(D, "row-11a-local-ledger-list-not-read", spec, st, "12")

# ---------------------------------------------------------------- rows 14a/14b: the automatic plan gate
def unaudited(root, state, ids):
    state = copy.deepcopy(state)
    for audit_key in ("verdict_sha256", "run_ref", "reviewer_model"):
        state["work_items"][WI]["plan_review_stages"][F.MANUAL].pop(audit_key, None)
    return state


def without_verdict_digest(root, state, ids):
    """The manual stage without `verdict_sha256` only: its `reviewer_model` stays, so
    `review_evidence_audited` is the one requirement unmet."""
    state = copy.deepcopy(state)
    del state["work_items"][WI]["plan_review_stages"][F.MANUAL]["verdict_sha256"]
    return state


def unmet_ids(*ids):
    """The decision's text names exactly these unmet requirements, in this order."""
    def check(d):
        unmet = d["reason"]["text"].split("not satisfiable: ", 1)[1]
        return re.findall(r"(?:^|; )(gate_reachable|verdict_approve_bound|distinct_reviewer_models|"
                          r"review_evidence_audited): ", unmet) == list(ids)
    return check


def lowering(present):
    """The decision's `policy` is the adopted one and carries `gate_lowering`, or does not."""
    return lambda d: d["policy"]["source"] == "adopted" and ("gate_lowering" in d["policy"]) == present


def one_family(root, state, ids):
    state = copy.deepcopy(state)
    stages = state["work_items"][WI]["plan_review_stages"]
    stages[F.MANUAL]["reviewer_model"] = stages[F.LOCAL]["reviewer_model"]
    return state


POLICY = F.POLICY
for gv in VERSIONS:
    spec, st, _ = item(APPROVAL, gv, "default", mutate=unaudited)
    add(D, "row-14b-unaudited-%s" % tag(APPROVAL, gv), spec, st, "14b",
        check=unmet_ids("distinct_reviewer_models", "review_evidence_audited"))
spec, st, _ = item(APPROVAL, "2.2", "default", mutate=without_verdict_digest)
add(D, "row-14-gate-audit-digest-absent", spec, st, "14b", check=unmet_ids("review_evidence_audited"))
for name, mut, expect in (
        ("one-family", one_family, "14b"),
        ("both-unmet", chain(one_family, unaudited), "14b"),
        ("bundle-not-named", feedback("APPROVE", rcid="P", role=F.MANUAL, bundle="c" * 64, model=F.OPENAI), "14b"),
        ("plan-human", write(POLICY, json.dumps({"schema_version": 1, "gates": {"plan_approval": {"human": True}}})),
         "15"),
        ("all-human", write(POLICY, json.dumps(F.ALL_HUMAN)), "15"),
        ("other-gates-human-plan-absent", write(POLICY, json.dumps({"schema_version": 1, "gates": {
            "technical_approval": {"human": True}, "acceptance": {"human": True}}})), "14a"),
        ("require-empty-unadopted", chain(one_family, write(POLICY, json.dumps(
            {"schema_version": 1, "gates": {"plan_approval": {"require": []}}}))), "14b"),
        ("policy-corrupt", write(POLICY, "{bad"), "14a"),
        ("policy-list", write(POLICY, "[]"), "14a"),
        ("unreachable-head-moved", move_head, "16"),
        ("unreachable-no-feedback", remove(FB), "16"),
        ("unreachable-ledger-stale", edit_item(plan_review_stages=lambda w, ids: dict(
            w["plan_review_stages"], review_content_id="d" * 64)), "16"),
        ("unreachable-block", feedback("BLOCK", rcid="P", role=F.MANUAL), "16"),
        ("verdict-revise", feedback("REVISE", rcid="P", bundle="B", role=F.MANUAL, model=F.OPENAI), "14b"),
        ("unaudited-stage-missing", edit_item(plan_review_stages=lambda w, ids: {
            k: v for k, v in w["plan_review_stages"].items() if k != F.MANUAL}), "16")):
    spec, st, _ = item(APPROVAL, "2.2", "default", mutate=mut)
    add(D, "row-14-gate-%s" % name, spec, st, expect)


def adopt_lowering(require):
    """An adopted policy (committed, then adopted) before the bundle is made: `require: []` lowers
    the plan gate (`gate_lowering` on the decision); `require: ["distinct_reviewer_models"]` is the
    default's own requirement and lowers nothing."""
    def pre(root, state):
        import workflow_gate_policy_test as gpt
        policy = {"schema_version": 1, "gates": {"plan_approval": {"require": require}}}
        (root / POLICY).write_text(json.dumps(policy))
        (root / STATE).write_text(F.dumps(state))
        git("add", "--", POLICY, STATE)(root, state, None)
        F.fixed_commit(root, 3, "policy file")
        with F.dated(4):
            ws.adopt_gate_policy(root, confirmation=gpt.confirmation_for(policy), now="2026-10-03T12:00:00Z")
        return json.loads((root / STATE).read_text())
    return pre


def adopt_after(root, state, ids):
    """An adoption at 14b: its commit moves HEAD past the open bundle (`TestTriggerAndRemedyRuns`)."""
    pre = adopt_lowering(["distinct_reviewer_models"])
    with F.dated(3):
        return pre(root, state)


spec, st, _ = item(APPROVAL, "2.2", "default", mutate=chain(one_family, adopt_after))
add(D, "row-14b-adoption-stales-the-bundle", spec, st, "16")
spec, st, _ = item(APPROVAL, "2.2", "default", pre=adopt_lowering([]))
add(D, "row-14a-gate-lowering-adopted", spec, st, "14a", check=lowering(True))
spec, st, _ = item(APPROVAL, "2.1", "default", pre=adopt_lowering([]), manual_model=None)
add(D, "row-14a-gate-lowering-no-manual-model", spec, st, "14a", check=lowering(True))
spec, st, _ = item(APPROVAL, "2.2", "default", pre=adopt_lowering(["distinct_reviewer_models"]), mutate=unaudited)
add(D, "row-14b-adopted-default-require-unaudited", spec, st, "14b", check=lowering(False))
# the lowering on a decision that is not satisfiable: `require: []` adopted, then the audit keys gone
spec, st, _ = item(APPROVAL, "2.2", "default", pre=adopt_lowering([]), mutate=unaudited)
add(D, "row-14b-gate-lowering-unaudited", spec, st, "14b",
    check=lambda d: lowering(True)(d) and unmet_ids("review_evidence_audited")(d))


# ---------------------------------------------------------------- rows 15 and 16: the human plan gate
for gv in VERSIONS:
    for name, mut in (("no-review-round", remove(FB)), ("review-blocked", feedback("BLOCK", rcid="P")),
                      ("ledger-stale", edit_item(plan_review_stages=lambda w, ids: dict(
                          w["plan_review_stages"], review_content_id="d" * 64))),
                      ("generation-mismatch", move_head)):
        spec, st, _ = item(APPROVAL, gv, mutate=mut)
        add(D, "row-16-%s-%s" % (name, tag(APPROVAL, gv)), spec, st, "16")
for name, mut, expect in (
        ("revise", feedback("REVISE", rcid="P", bundle="B", role=F.MANUAL), "15"),
        ("status-absent", write(FB, lambda ids: F.verdict(None, rcid=ids["P"])), "16"),
        ("feedback-other-item", feedback("APPROVE", rcid="P", work_item="other"), "15"),
        ("ledger-local-missing", edit_item(plan_review_stages=lambda w, ids: {
            k: v for k, v in w["plan_review_stages"].items() if k != F.LOCAL}), "16"),
        ("ledger-manual-revise", edit_item(plan_review_stages=lambda w, ids: dict(
            w["plan_review_stages"], **{F.MANUAL: dict(w["plan_review_stages"][F.MANUAL], verdict="REVISE")})), "16"),
        ("ledger-lowercase-keys", edit_item(plan_review_stages=lambda w, ids: {
            "review_content_id": w["plan_review_stages"]["review_content_id"],
            "local_model_plan_review": w["plan_review_stages"][F.LOCAL],
            "manual_external_plan_review": w["plan_review_stages"][F.MANUAL]}), "15"),
        ("ledger-null", edit_item(plan_review_stages=None), "16")):
    spec, st, _ = item(APPROVAL, "2.2", mutate=mut)
    add(D, "row-15-%s" % name, spec, st, expect)

# ---------------------------------------------------------------- the calls that refuse or raise
def disk_layout(value):
    """The state FILE (which `resolve_feedback_dir` reads) names another feedback layout; the state
    `decide` is given does not."""
    def m(root, state, ids):
        disk = copy.deepcopy(state)
        if value is None:
            del disk["work_items"][WI]["feedback_layout"]
        else:
            disk["work_items"][WI]["feedback_layout"] = value
        (root / STATE).write_text(F.dumps(disk))
    return m


for phase, expect in ((LOCAL, "refused:11"), (MANUAL, "refused:11"), (APPROVAL, "refused:15")):
    spec, st, _ = item(phase, "2.2", mutate=disk_layout("bogus"))
    add(D, "refused-feedback-layout-unknown-%s" % tag(phase, "2.2"), spec, st, expect)
spec, st, _ = item(APPROVAL, "2.2", "default", mutate=disk_layout("bogus"))
add(D, "refused-feedback-layout-unknown-approval-default-policy", spec, st, "refused:14a")
spec, st, _ = item(MANUAL, "2.1", mutate=disk_layout(7))
add(D, "refused-feedback-layout-int", spec, st, "refused:11")
spec, st, _ = item(LOCAL, "2.2", mutate=disk_layout("legacy-flat"))
add(D, "refused-feedback-layout-legacy-name", spec, st, "refused:11")
spec, st, _ = item(LOCAL, "2.2", mutate=disk_layout(None))
add(D, "feedback-layout-flat-on-disk", spec, st, "12")
spec, st, _ = item(LOCAL, "2.2", mutate=chain(disk_layout(None), write(".ai-review/feedback/REVIEW_FEEDBACK.md",
                                                                               lambda ids: F.verdict("BLOCK", rcid=ids["P"]))))
add(D, "feedback-layout-flat-on-disk-block", spec, st, "11")
for phase, expect in ((LOCAL, "raise:IsADirectoryError"), (APPROVAL, "raise:IsADirectoryError")):
    spec, st, _ = item(phase, "2.2", mutate=chain(remove(FB) if phase == APPROVAL else (lambda *a: None),
                                                  write(FB + "/x", "")))
    add(D, "raise-feedback-directory-%s" % tag(phase, "2.2"), spec, st, expect)
spec, st, _ = item(LOCAL, "2.2", mutate=write(FB, b"\xff\xfe"))
add(D, "raise-feedback-not-utf8", spec, st, "raise:UnicodeDecodeError")
# the feedback directory is a regular file: `NotADirectoryError`, which is not "no file"
spec, st, _ = item(LOCAL, "2.2", mutate=write(pathlib.PurePosixPath(FB).parent.as_posix(), "x\n"))
add(D, "raise-feedback-dir-is-a-file", spec, st, "raise:NotADirectoryError")
spec, st, _ = item(MANUAL, "2.2", mutate=write(FB, "x\n"))
add(D, "raise-feedback-unreadable", spec, st, "raise:PermissionError", chmod={FB: "0o000"})

# ---------------------------------------------------------------- the registered divergences of the policy reads
# At `AWAITING_PLAN_APPROVAL` row 14a's `gate_mode` is the first call of `next-action` that reads
# `GATE_POLICY.json` (`effective_policy`: the working-tree file, the committed versions of it, and
# the committed state blobs the provenance check reads). Python decodes them with `json.loads`
# and hashes a decoded object or list that is not a valid policy
# (`policy_digest`); the Rust reader and canonical writer refuse what `defects.toml` registers
# (DIV-FLOAT, DIV-NESTING, DIV-LONE-SURROGATE). `expect` is Python's answer.
def lists(n):
    return "[" * n + "]" * n


def commits_before_bundle(first, *steps):
    """`pre`: after `first` (an adoption's two commits, or None), one commit per `(rel, text)` step,
    made with the harness's dates for its index; `text` None removes the file, a callable is given
    the state's text."""
    def pre(root, state):
        n = 3
        if first is not None:
            state = first(root, state)
            n = 5
        current = F.dumps(state)
        (root / STATE).write_text(current)
        for rel, text in steps:
            if text is None:
                git("rm", "-q", "--", rel)(root, state, None)
            else:
                (root / rel).write_text(text(current) if callable(text) else text)
                git("add", "--", rel)(root, state, None)
            F.fixed_commit(root, n, "commit %d" % n)
            n += 1
        return state
    return pre


FLOAT, NESTING, SURROGATE = "DIV-FLOAT", "DIV-NESTING", "DIV-LONE-SURROGATE"
POLICY_PINS = (
    # (label, the fixture's policy, the working-tree file, Python's answer, the register entry)
    ("float", "default", '{"schema_version": 1.0}', "14a", FLOAT),
    ("nan", "default", '{"schema_version": 1, "x": NaN}', "14a", FLOAT),
    ("float-all-human", "human", '{"schema_version": 1, "human_approval": true, "x": 1e3}', "15", FLOAT),
    # the canonical writer's limit (D-008): the object and 126 lists are 127 levels, which both hash
    ("nesting-127-levels", "default", '{"schema_version": 1, "x": %s}' % lists(126), "14a", None),
    ("nesting-128-levels", "default", '{"schema_version": 1, "x": %s}' % lists(127), "14a", NESTING),
    # the reader's limit (D-011)
    ("nesting-1001-levels", "default", '{"schema_version": 1, "x": %s}' % lists(1000), "14a", NESTING),
    # inside an object Python's digest cannot encode it; a top-level string is hashed as bytes
    ("lone-surrogate", "default", '{"schema_version": 1, "x": "\\ud800"}', "raise:UnicodeEncodeError", SURROGATE),
    ("lone-surrogate-top-level-string", "default", '"\\ud800"', "14a", SURROGATE),
)


def pin_name(label, defect):
    return "policy-%s%s" % (label, "-divergence" if defect else "")


for label, pol, text, expect, defect in POLICY_PINS:
    spec, st, _ = item(APPROVAL, "2.2", pol, mutate=write(POLICY, text))
    add(D, pin_name(label, defect), spec, st, expect, defect=defect)
# a committed version of the file (read from the history: the working tree holds none)
spec, st, _ = item(APPROVAL, "2.2", "default", pre=commits_before_bundle(
    None, (POLICY, '{"schema_version": 1.0}'), (POLICY, None)))
add(D, "policy-committed-version-float-divergence", spec, st, "14a", defect=FLOAT,
    check=lambda d: d["policy"]["source"] == "default")
# a committed state blob of an adoption's history (the state in the working tree holds no float)
spec, st, _ = item(APPROVAL, "2.2", "default", pre=commits_before_bundle(
    adopt_lowering([]), (STATE, lambda text: text.replace("{\n", '{\n  "x": 1.5,\n', 1)), (STATE, lambda text: text)))
add(D, "policy-history-state-float-divergence", spec, st, "14a", defect=FLOAT, check=lowering(True))

# ================================================================== evaluate_catalogue: the calls reached
E = "evaluate"
for name, args in (("local", (LOCAL, "2.2", "human", None)), ("manual", (MANUAL, "2.2", "human", None)),
                   ("approval", (APPROVAL, "2.2", "human", None)),
                   ("approval-default", (APPROVAL, "2.1", "default", None)),
                   ("approval-14b", (APPROVAL, "2.2", "default", unaudited)),
                   ("approval-16", (APPROVAL, "2.2", "default", move_head)),
                   ("block", (LOCAL, "2.2", "human", feedback("BLOCK", rcid="P"))),
                   ("manual-unrecorded", (MANUAL, "2.2", "human", feedback("APPROVE", rcid="P", role=F.MANUAL))),
                   ("manual-local-fb", (MANUAL, "2.2", "human", feedback("APPROVE", rcid="P", role=F.LOCAL))),
                   ("manual-11a", (MANUAL, "2.2", "human", chain(move_head, feedback("APPROVE", rcid="P",
                                                                                     role=F.MANUAL)))),
                   ("drift", (APPROVAL, "2.2", "human", drift))):
    phase, gv, pol, mut = args
    spec, st, _ = item(phase, gv, pol, mutate=mut)
    want = {"local": "12", "manual": "14", "approval": "15", "approval-default": "14a", "approval-14b": "14b",
            "approval-16": "16", "block": "11", "manual-unrecorded": "13", "manual-local-fb": "14",
            "manual-11a": "11a", "drift": "10"}[name]
    add(E, name, spec, st, want)

# ================================================================== op_next_action (the state file read)
O = "op-next-action"
for name, args, expect in (("local", (LOCAL, "2.2", "human", None), "12"),
                           ("approval-default", (APPROVAL, "2.2", "default", None), "14a")):
    spec, st, _ = item(*args[:3], mutate=args[3])
    add(O, name, spec, st, expect)

# ================================================================== CLI end to end
CLI = []
for name, args, expect in (("local-2-1", (LOCAL, "2.1", "human", None), "12"),
                           ("manual-unrecorded", (MANUAL, "2.2", "human", feedback("APPROVE", rcid="P", role=F.MANUAL)),
                            "13"),
                           ("approval-14a", (APPROVAL, "2.2", "default", None), "14a"),
                           ("approval-14b", (APPROVAL, "2.2", "default", unaudited), "14b"),
                           ("approval-16", (APPROVAL, "2.1", "human", move_head), "16")):
    spec, st, _ = item(*args[:3], mutate=args[3])
    checked("protocol-p5c-e2e-" + name, O, spec, st, expect)
    CLI.append(("protocol-p5c-e2e-" + name, spec, None, False))
E2E_PINS = ("float", "float-all-human", "nesting-128-levels", "nesting-1001-levels", "lone-surrogate")
for label, pol, text, expect, defect in POLICY_PINS:
    if label in E2E_PINS:
        spec, st, _ = item(APPROVAL, "2.2", pol, mutate=write(POLICY, text))
        checked("protocol-p5c-e2e-" + pin_name(label, defect), O, spec, st, expect)
        # an exception that leaves Python's evaluation is an internal_error with a traceback
        CLI.append(("protocol-p5c-e2e-" + pin_name(label, defect), spec, defect, expect.startswith("raise:")))


def write_cases(out):
    for cid, fn, args, spec, desc, chmod, norm, defect in cases:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        py, rs = FUNCS[fn]
        case = {"id": cid, "kind": "function", "description": desc,
                "function": {"python": py, "rust_op": rs, "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"]},
                "args": args, "kwargs": {}, "env": {}, "normalize": norm, "cwd_tree": False,
                "repo": copy.deepcopy(spec)}
        if chmod:
            case["chmod"] = chmod
        if defect:
            case["defect"] = defect
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    script = "{WF}/scripts/workflow_protocol.py"
    for cid, spec, defect, internal in CLI:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        argv = ["next-action"]
        python = ["{PYTHON}", "-c", P8.RUNNER, script] if internal else ["{PYTHON}", script]
        case = {"id": cid, "kind": "cli", "description": cid[len("protocol-p5c-e2e-"):],
                "argv": {"python": python + argv,
                         "rust": ["{RUST_TARGET}/workflow-core-protocol-cli"] + argv},
                "cwd_tree": False, "env": {}, "repo": copy.deepcopy(spec),
                "normalize": [{"name": "workflow-release", "where": "stdout:$.workflow_release"}]}
        if internal:
            # the traceback's frames name machine paths (P8's runner and note, as in slice P5a)
            case["normalize"].append({"name": "py-runtime-exception", "where": "stderr"})
            case["runtime_exception_note"] = P8.NOTE
        if defect:
            case["defect"] = defect
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    if WRONG:
        sys.exit("\n".join("%s: got %s, expected %s" % w for w in WRONG))
    write_cases(OUT)
    by = {}
    for c in cases:
        by[c[1]] = by.get(c[1], 0) + 1
    by["e2e"] = len(CLI)
    print(len(cases) + len(CLI), by)
