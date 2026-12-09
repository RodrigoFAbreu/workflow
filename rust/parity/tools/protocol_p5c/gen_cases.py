#!/usr/bin/env python3
"""Write the `protocol-p5c-*` cases of slice P5c (`case.json`; the fixture is a `repo` spec) into
OUTDIR, the full set before the trim; `parity.py record OUTDIR` writes `expected/`. Deterministic.
WT is the checkout whose installed `scripts/` the cases are built against. Each case's decision is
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
  script and the binary.

Usage: gen_cases.py WT OUTDIR"""
import copy
import json
import pathlib
import sys

WT = pathlib.Path(sys.argv[1]).resolve()
OUT = pathlib.Path(sys.argv[2])
HERE = pathlib.Path(__file__).resolve().parent
sys.path[:0] = [str(WT / "scripts"), str(WT / "rust/parity"), str(WT / "rust/parity/adapters"), str(HERE)]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_state as ws  # noqa: E402
import fixture as F  # noqa: E402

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
    """What the frozen Python answers (the row, or the exception's class)."""
    def call():
        if fn == "decide":
            return p.decide(pathlib.Path("."), state, *args_tail)
        if fn == "evaluate":
            return p.evaluate_catalogue(pathlib.Path("."), state, WI)[0]
        return p.op_next_action(pathlib.Path("."), __import__("argparse").Namespace(work_item=None,
                                                                                  expect_state_identity=None))
    try:
        d = F.run_in(spec, call, chmod)
    except p.ProtocolError as exc:
        return "protocol:" + exc.code
    except Exception as exc:  # noqa: BLE001
        return "raise:" + type(exc).__name__
    if d["reason"]["code"] == "condition_refused":
        return "refused:" + d["row"]
    return d["row"]


def add(fn, name, spec, state, expect, args_tail=(), chmod=None, normalize=None):
    cid = "protocol-p5c-%s-%s" % (fn, name)
    assert cid not in seen, cid
    seen.add(cid)
    got = outcome(fn, spec, state, args_tail, chmod)
    if got != expect:
        WRONG.append((cid, got, expect))
    args = [".", state] + list(args_tail) if fn == "decide" else [".", state, WI] if fn == "evaluate" else [".", None, None]
    cases.append((cid, fn, args, spec, name, chmod, normalize or []))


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
add(D, "row-11a-local-ledger-not-read", spec, st, "12")

# ---------------------------------------------------------------- rows 14a/14b: the automatic plan gate
def unaudited(root, state, ids):
    state = copy.deepcopy(state)
    for audit_key in ("verdict_sha256", "run_ref", "reviewer_model"):
        state["work_items"][WI]["plan_review_stages"][F.MANUAL].pop(audit_key, None)
    return state


def one_family(root, state, ids):
    state = copy.deepcopy(state)
    stages = state["work_items"][WI]["plan_review_stages"]
    stages[F.MANUAL]["reviewer_model"] = stages[F.LOCAL]["reviewer_model"]
    return state


POLICY = F.POLICY
for gv in VERSIONS:
    spec, st, _ = item(APPROVAL, gv, "default", mutate=unaudited)
    add(D, "row-14b-unaudited-%s" % tag(APPROVAL, gv), spec, st, "14b")
for name, mut, expect in (
        ("one-family", one_family, "14b"),
        ("both-unmet", chain(one_family, unaudited), "14b"),
        ("bundle-not-named", feedback("APPROVE", rcid="P", role=F.MANUAL, bundle="c" * 64, model=F.OPENAI), "14b"),
        ("plan-human", write(POLICY, json.dumps({"schema_version": 1, "gates": {"plan_approval": {"human": True}}})),
         "15"),
        ("all-human", write(POLICY, json.dumps(F.ALL_HUMAN)), "15"),
        ("other-gates-human", write(POLICY, json.dumps({"schema_version": 1, "gates": {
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
    the plan gate (`gate_lowering` on the decision)."""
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
add(D, "row-14a-gate-lowering-adopted", spec, st, "14a")
spec, st, _ = item(APPROVAL, "2.1", "default", pre=adopt_lowering([]), manual_model=None)
add(D, "row-14a-gate-lowering-no-manual-model", spec, st, "14a")
spec, st, _ = item(APPROVAL, "2.2", "default", pre=adopt_lowering(["distinct_reviewer_models"]), mutate=unaudited)
add(D, "row-14b-gate-lowering-unaudited", spec, st, "14b")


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
spec, st, _ = item(MANUAL, "2.2", mutate=write(FB, "x\n"))
add(D, "raise-feedback-unreadable", spec, st, "raise:PermissionError", chmod={FB: "0o000"})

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
for name, args in (("local-2-1", (LOCAL, "2.1", "human", None)), ("manual-unrecorded",
                   (MANUAL, "2.2", "human", feedback("APPROVE", rcid="P", role=F.MANUAL))),
                   ("approval-14a", (APPROVAL, "2.2", "default", None)),
                   ("approval-14b", (APPROVAL, "2.2", "default", unaudited)),
                   ("approval-16", (APPROVAL, "2.1", "human", move_head))):
    spec, st, _ = item(*args[:3], mutate=args[3])
    CLI.append(("protocol-p5c-e2e-" + name, spec))


def write_cases(out):
    for cid, fn, args, spec, desc, chmod, norm in cases:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        py, rs = FUNCS[fn]
        case = {"id": cid, "kind": "function", "description": desc,
                "function": {"python": py, "rust_op": rs, "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"]},
                "args": args, "kwargs": {}, "env": {}, "normalize": norm, "cwd_tree": False,
                "repo": copy.deepcopy(spec)}
        if chmod:
            case["chmod"] = chmod
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    for cid, spec in CLI:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        argv = ["next-action"]
        case = {"id": cid, "kind": "cli", "description": cid[len("protocol-p5c-e2e-"):],
                "argv": {"python": ["{PYTHON}", "{WF}/scripts/workflow_protocol.py"] + argv,
                         "rust": ["{RUST_TARGET}/workflow-core-protocol-cli"] + argv},
                "cwd_tree": False, "env": {}, "repo": copy.deepcopy(spec),
                "normalize": [{"name": "workflow-release", "where": "stdout:$.workflow_release"}]}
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
