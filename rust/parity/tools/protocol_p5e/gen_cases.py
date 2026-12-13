#!/usr/bin/env python3
"""Write the `protocol-p5e-*` cases of slice P5e (`case.json`; the fixture is a `repo` spec, plus an
`input/` tree where a case needs a symbolic link) into OUTDIR, the full set before the trim;
`parity.py record OUTDIR` writes `expected/`. Deterministic. WT is the checkout whose frozen
`scripts/` the cases are built against. Each case's outcome is checked here against the frozen
Python before it is written (`EXPECT`), so a rule that stops reaching its row fails the generation.

The fixtures (`fixture.py`) are the items of `TestImplementingRows` (`IMPLEMENTING` and
`SELF_REVIEWING_IMPLEMENTATION` at `"2.1"` and `"2.2"`, the plan approved) and of
`implementation_item_at`, `implementation_at_manual` and `implementation_at_external_2_2` (all-human)
and `at_approval(repo, "implementation")` (the default policy), and their mutations. Families,
through the P5a wrappers and shim ops:
- `decide`: every pair rows 22-30 cover (`pair-*`); each row's match and pass at every pair it
  covers (row 22's three causes, row 23's checkpoint and its terminal and registry-less passes, rows
  25, 25a, 25b, 27, 28a/28b and 29/30 by their conditions); each condition function's branches (`fb`,
  `content_current`, `I()`, `unrecorded_manual_verdict`'s role, status and ledger, the generation
  check, the bundle check's faults, the technical gate's causes, the policy object's lowering, the
  unmet remedy's two forms); malformed and type-confused fields (the approval record, the
  checkpoints, the registry, the ledger, `base_commit`, `work_item_type`, the revision); the
  declared and undeclared exception classes (`condition_refused`, the exception frame for a builtin);
  the snapshot's `registry_complete` and `next_checkpoint_id` (the P5e checklist);
- `evaluate`: `evaluate_catalogue` with the `(row, function)` calls reached, one per call sequence;
- `op-next-action` and `e2e-*`: the state read from the fixture, and `next-action` through the
  script and the binary;
- `*-divergence` (`decide` and `e2e`): the registered divergences of the files rows 22 to 30 are the
  first of `next-action` to read (the working-tree registry, the committed plan-stage files, the
  artifact declarations, the state file on disk, `GATE_POLICY.json`): a float, deep nesting, a lone
  surrogate. Each names its `defects.toml` entry; `parity.py record-rust` writes its `expected-rust/`.

A case's `expect` is what the frozen Python answers, a divergence case's included; `check` holds a
case to a property of that answer the row alone does not show.

Usage: gen_cases.py WT OUTDIR"""
import argparse
import copy
import json
import pathlib
import re
import shutil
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
IMPL_P, SELF_P = "IMPLEMENTING", "SELF_REVIEWING_IMPLEMENTATION"
LOCAL_P, MANUAL_P, EXT_P = F.LOCAL_PHASE, F.MANUAL_PHASE, F.EXTERNAL_PHASE
WI, STATE, FB, CUR = F.WI, F.STATE, F.FB, F.CUR
cases, seen, WRONG, SEEN_OUT = [], set(), [], {}
PLAN_DOC = "docs/ai-workflow/WORKFLOW_V2_PLAN.md"
DECL = "docs/ai-workflow/registry/%s-artifacts.json" % WI
TMP_NORM = [{"name": "tmp-paths", "where": "stdout:$.reason.text"}]


def slug(text):
    return text.lower().replace("_", "-").replace(".", "")


def short(phase, gv):
    name = {IMPL_P: "implementing", SELF_P: "self-reviewing", LOCAL_P: "local", MANUAL_P: "manual",
            EXT_P: "external"}[phase]
    return "%s-%s" % (name, slug(gv))


def outcome(fn, spec, state, args_tail, chmod=None, inp=None):
    """What the frozen Python answers (the row, `refused:<row>`, or the exception's class), and the
    decision (None for an exception)."""
    def call():
        if fn == "decide":
            wid, expect = (list(args_tail) + [None, None])[:2]
            return p.decide(pathlib.Path("."), state, wid, expect_state_identity=expect)
        if fn == "evaluate":
            return p.evaluate_catalogue(pathlib.Path("."), state, WI)[0]
        return p.op_next_action(pathlib.Path("."), argparse.Namespace(work_item=None, expect_state_identity=None))
    try:
        d = F.run_in(spec, call, chmod, inp)
    except p.ProtocolError as exc:
        return "protocol:" + exc.code, None
    except Exception as exc:  # noqa: BLE001
        return "raise:" + type(exc).__name__, None
    if d["reason"]["code"] == "condition_refused":
        return "refused:" + d["row"], d
    return d["row"] + ":" + str(d["reason"]["code"]), d


def checked(cid, fn, built, expect, args_tail=(), chmod=None, inp=None, check=None):
    """Hold a case to the frozen Python: `expect` is `<row>` or `<row>:<code>` (or `refused:<row>`,
    `raise:<Class>`); with `check`, a property of its decision the row alone does not show."""
    spec, state, _ids = built
    assert cid not in seen, cid
    seen.add(cid)
    got, decision = outcome(fn, spec, state, args_tail, chmod, inp)
    SEEN_OUT[cid] = got
    if expect is not None and got != expect and (":" in expect or got.split(":")[0] != expect):
        WRONG.append((cid, got, expect))
    elif check is not None and (decision is None or not check(decision)):
        WRONG.append((cid, "%s, without the property the case is for" % got, expect))


def add(fn, name, built, expect, args_tail=(), chmod=None, normalize=None, inp=None, check=None, defect=None):
    """A case (`defect`: the register entry of a divergence case, which `record-rust` pins)."""
    spec, state, _ids = built
    cid = "protocol-p5e-%s-%s" % (fn, name)
    checked(cid, fn, built, expect, args_tail, chmod, inp, check)
    args = ([".", state] + list(args_tail) if fn == "decide" else [".", state, WI] if fn == "evaluate"
            else [".", None, None])
    cases.append((cid, fn, args, spec, name, chmod, normalize or [], inp, defect))


def item(phase, gv="2.2", policy="human", **kw):
    return F.item(phase, gv, policy=policy, **kw)


def write(rel, text):
    def m(root, state, ids):
        F.write(root, rel, text(ids) if callable(text) else text)
    return m


def chain(*ms):
    def m(root, state, ids):
        changed = None
        for one in ms:
            new = one(root, state if changed is None else changed, ids)
            if new is not None:
                changed = new
                F.write(root, STATE, F.dumps(new))
        return changed
    return m


def feedback(status, **kw):
    """A REVIEW_FEEDBACK.md writer; `rcid`/`bundle`/`base` given as `"I"`, `"B"`, `"base"` name the
    fixture's own ids."""
    def text(ids):
        args = {k: (ids[v] if v in ("I", "B", "base") else v) for k, v in kw.items()}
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


def remove(rel):
    def m(root, state, ids):
        path = root / rel
        if path.is_dir():
            shutil.rmtree(path)
        else:
            path.unlink()
    return m


def move_head(root, state, ids):
    """`workflow_protocol_test.move_head`: a state-only commit past the bundle's generation_head."""
    state = copy.deepcopy(state)
    state["work_items"][WI]["last_transition"] = "unrelated state-only commit"
    F.write(root, STATE, F.dumps(state))
    F.commit(root, ids, "unrelated state-only commit", STATE)
    return state


def commit_file(rel, text, message="edit"):
    def m(root, state, ids):
        F.write(root, rel, text)
        F.commit(root, ids, message, rel)
    return m


def append_commit(rel, text):
    def m(root, state, ids):
        F.write(root, rel, (root / rel).read_text() + text)
        F.commit(root, ids, "edit the approved plan", rel)
    return m


def detach_at_base(root, state, ids):
    """`git checkout --detach <base>`, the state written back (row 22's unreachable approval)."""
    F.git(root, "checkout", "-q", "--detach", ids["base"])
    ids["checkout"] = "base"
    return state


def manifest_edit(old, new):
    """Edit MANIFEST.md, then restate its own bundle_id."""
    def m(root, state, ids):
        path = root / CUR / "MANIFEST.md"
        text = path.read_text().replace(old(ids) if callable(old) else old, new(ids) if callable(new) else new)
        path.write_text(text)
        bid = F.fp.compute_bundle_id(root / CUR)[0]
        path.write_text(re.sub(r"^bundle_id: [0-9a-f]{64}$", "bundle_id: " + bid, text, flags=re.M))
    return m


D = "decide"
V2 = ("2.1", "2.2")
CK = F.CHECKPOINTS

# ================================================================== every pair rows 22-30 cover
for gv in V2:
    add(D, "pair-%s" % short(IMPL_P, gv), item(IMPL_P, gv, checkpoints=CK), "23:checkpoint_outstanding")
    add(D, "pair-%s-no-checkpoints" % short(IMPL_P, gv), item(IMPL_P, gv), "24:self_review_due")
    add(D, "pair-%s" % short(SELF_P, gv), item(SELF_P, gv, checkpoints=CK), "24:self_review_due")
for phase, expect in ((LOCAL_P, "26"), (MANUAL_P, "28"), (EXT_P, "29")):
    add(D, "pair-%s" % short(phase, "2.2"), item(phase), expect)
for phase, expect in ((LOCAL_P, "26"), (MANUAL_P, "28"), (EXT_P, "28a")):
    add(D, "pair-%s-default-policy" % short(phase, "2.2"), item(phase, policy="default"), expect)

# ================================================================== row 22: the IMPLEMENTING entry condition
def stale(root, state, ids):
    return edit_item(plan_approval=lambda w, ids: dict(w["plan_approval"], status="STALE"))(root, state, ids)


for phase in (IMPL_P, SELF_P):
    for gv in V2:
        t = short(phase, gv)
        add(D, "row-22-no-approval-%s" % t, item(phase, gv, approve=False), "22:plan_approval_not_current")
        add(D, "row-22-stale-%s" % t, item(phase, gv, mutate=stale), "22:plan_approval_not_current")
        add(D, "row-22-drifted-%s" % t, item(phase, gv, mutate=append_commit(PLAN_DOC, "edited after approval\n")),
            "22:plan_content_drifted")
        add(D, "row-22-unreachable-%s" % t, item(phase, gv, mutate=detach_at_base), "22:plan_approval_commit_unreachable")
# the row's pass after later commits, and value-level near misses of the record
add(D, "row-22-refused-plan-title", item(IMPL_P, mutate=commit_file(PLAN_DOC, "# Plan\n\nedited\n")), "refused:22")
add(D, "row-22-refused-unclassified-commit", item(IMPL_P, mutate=commit_file(F.IMPL, "checkpoint 1\n", "checkpoint C1")),
    "refused:22")
add(D, "row-22-pass-excluded-commit", item(IMPL_P, checkpoints=CK, mutate=commit_file(
    "docs/ai-workflow/requirements/notes.json", "{}\n", "a registry note")), None)
add(D, "row-22-pass-plan-edited-uncommitted", item(IMPL_P, mutate=write(PLAN_DOC, "uncommitted\n")), None)
for name, value, expect in (
        ("status-lower", lambda w, ids: dict(w["plan_approval"], status="current"), "22:plan_approval_not_current"),
        ("status-space", lambda w, ids: dict(w["plan_approval"], status="CURRENT "), "22:plan_approval_not_current"),
        ("status-newline", lambda w, ids: dict(w["plan_approval"], status="CURRENT\n"), "22:plan_approval_not_current"),
        ("status-null", lambda w, ids: dict(w["plan_approval"], status=None), "22:plan_approval_not_current"),
        ("status-int", lambda w, ids: dict(w["plan_approval"], status=1), "22:plan_approval_not_current"),
        ("status-absent", lambda w, ids: {k: v for k, v in w["plan_approval"].items() if k != "status"},
         "22:plan_approval_not_current"),
        ("record-null", None, "22:plan_approval_not_current"),
        ("record-empty", {}, "22:plan_approval_not_current"),
        ("record-list", [], "raise:AttributeError"),
        ("record-str", "CURRENT", "raise:AttributeError"),
        ("record-zero", 0, "raise:AttributeError"),
        ("content-id-other", lambda w, ids: dict(w["plan_approval"], approved_review_content_id="d" * 64),
         "22:plan_approval_commit_unreachable"),
        ("content-id-upper", lambda w, ids: dict(w["plan_approval"],
                                                  approved_review_content_id=w["plan_approval"]["approved_review_content_id"].upper()),
         "22:plan_approval_commit_unreachable"),
        ("content-id-absent", lambda w, ids: {k: v for k, v in w["plan_approval"].items()
                                              if k != "approved_review_content_id"}, "raise:KeyError"),
        ("content-id-null", lambda w, ids: dict(w["plan_approval"], approved_review_content_id=None),
         "22:plan_approval_commit_unreachable")):
    add(D, "row-22-approval-%s" % name, item(IMPL_P, checkpoints=CK, mutate=edit_item(plan_approval=value)), expect)
for name, field, value, expect in (
        ("base-absent", "base_commit", "ABSENT", "raise:KeyError"),
        ("base-null", "base_commit", None, None),
        ("base-int", "base_commit", 7, None),
        ("base-head", "base_commit", lambda w, ids: ids["head"], None),
        ("base-zeros", "base_commit", "0" * 40, None),
        ("item-id-absent", "work_item_id", "ABSENT", "raise:KeyError"),
        ("item-id-other", "work_item_id", "other", "22:plan_approval_commit_unreachable")):
    add(D, "row-22-%s" % name, item(IMPL_P, checkpoints=CK, mutate=edit_item(**{field: value})), expect)
add(D, "row-22-approval-commit-wrong-item", item(IMPL_P, checkpoints=CK, mutate=chain(
    detach_at_base, commit_file("x.txt", "x\n", "approve\n\nWorkflow-Plan-Approval: %s\nWorkflow-Work-Item: other" % ("d" * 64)))),
    "22:plan_approval_commit_unreachable")

# ================================================================== row 23: the next checkpoint
REG = "reg.json"


def registry(body):
    return chain(write(REG, body if isinstance(body, str) else json.dumps(body) + "\n"),
                 edit_item(registry_path=REG))


def checkpoints(**entries):
    return edit_item(checkpoints=entries)


for gv in V2:
    t = short(IMPL_P, gv)
    add(D, "row-23-c1-%s" % t, item(IMPL_P, gv, checkpoints=CK), "23:checkpoint_outstanding")
    add(D, "row-23-c2-%s" % t, item(IMPL_P, gv, checkpoints=CK, mutate=checkpoints(C1={"status": "COMPLETE"})),
        "23:checkpoint_outstanding")
    add(D, "row-23-complete-%s" % t, item(IMPL_P, gv, checkpoints=CK, mutate=checkpoints(
        C1={"status": "COMPLETE"}, C2={"status": "COMPLETE"})), "24")
    add(D, "row-23-registry-less-%s" % t, item(IMPL_P, gv, checkpoints=CK, mutate=edit_item(registry_path=None)), "24")
    add(D, "row-23-self-reviewing-outstanding-%s" % t, item(SELF_P, gv, checkpoints=CK), "24")
for name, mut, expect in (
        ("in-progress-current", chain(checkpoints(C1={"status": "COMPLETE"}, C2={"status": "IN_PROGRESS"}),
                                      edit_item(current_checkpoint_id="C2")), "23"),
        ("in-progress-not-first", chain(checkpoints(C2={"status": "IN_PROGRESS"}), edit_item(current_checkpoint_id="C2")),
         "23"),
        ("current-not-in-progress", edit_item(current_checkpoint_id="C2"), "23"),
        ("current-int", edit_item(current_checkpoint_id=5), "23"),
        ("current-list", edit_item(current_checkpoint_id=["C1"]), "raise:TypeError"),
        ("status-lower", checkpoints(C1={"status": "complete"}), "23"),
        ("checkpoints-list", edit_item(checkpoints=[]), None),
        ("checkpoints-null", edit_item(checkpoints=None), None),
        ("entry-not-dict", checkpoints(C1="COMPLETE"), None),
        ("cycle", registry({"plan_revision": 1, "checkpoints": [{"id": "C1", "depends_on": ["C2"]},
                                                                {"id": "C2", "depends_on": ["C1"]}]}), "refused:23"),
        ("depends-missing", registry({"plan_revision": 1, "checkpoints": [{"id": "C1", "depends_on": ["Z"]}]}),
         "refused:23"),
        ("id-int", registry({"plan_revision": 1, "checkpoints": [{"id": 5, "depends_on": []}]}), "23"),
        ("id-multibyte", registry({"plan_revision": 1, "checkpoints": [{"id": "Cé ", "depends_on": []}]}), "23"),
        ("id-null", registry({"plan_revision": 1, "checkpoints": [{"id": None, "depends_on": []}]}), "24"),
        ("id-list", registry({"plan_revision": 1, "checkpoints": [{"id": ["C1"], "depends_on": []}]}), None),
        ("id-absent", registry({"plan_revision": 1, "checkpoints": [{"depends_on": []}]}), None),
        ("empty", registry({"plan_revision": 1, "checkpoints": []}), "24"),
        ("checkpoints-absent", registry({"plan_revision": 1}), None),
        ("checkpoints-dict", registry({"plan_revision": 1, "checkpoints": {}}), None),
        ("missing", edit_item(registry_path="missing.json"), "refused:23"),
        ("corrupt", registry("{bad"), "refused:23"),
        ("list", registry("[]\n"), "refused:23"),
        ("null", registry("null\n"), "refused:23"),
        ("path-int", edit_item(registry_path=3), "raise:TypeError"),
        ("path-list", edit_item(registry_path=["reg.json"]), "raise:TypeError"),
        ("not-utf8", chain(write(REG, b"\xff{}"), edit_item(registry_path=REG)), None),
        ("directory", chain(write(REG + "/x", ""), edit_item(registry_path=REG)), None)):
    add(D, "row-23-%s" % name, item(IMPL_P, checkpoints=CK, mutate=mut), expect)
add(D, "row-23-unreadable", item(IMPL_P, checkpoints=CK, mutate=registry({"plan_revision": 1, "checkpoints": []})), None,
    chmod={REG: "0o000"})

# ================================================================== row 25: a current BLOCK
for phase in (LOCAL_P, MANUAL_P):
    t = short(phase, "2.2")
    add(D, "row-25-block-%s" % t, item(phase, mutate=feedback("BLOCK", rcid="I", bundle="B", base="base", role=F.LOCAL)),
        "25:review_blocked")
    add(D, "row-25-block-no-work-item-%s" % t, item(phase, mutate=feedback("BLOCK", rcid="I", role=F.MANUAL, work_item=None)),
        "25:review_blocked")
    add(D, "row-25-block-default-policy-%s" % t, item(phase, policy="default", mutate=feedback("BLOCK", rcid="I")),
        "25:review_blocked")
for name, mut, expect in (
        ("other-rcid", feedback("BLOCK", rcid="e" * 64), "26"),
        ("no-rcid", feedback("BLOCK", bundle="B", base="base"), "26"),
        ("other-item", feedback("BLOCK", rcid="I", work_item="other"), "26"),
        ("item-upper", feedback("BLOCK", rcid="I", work_item="WI"), "26"),
        ("item-prefix", feedback("BLOCK", rcid="I", work_item="w"), "26"),
        ("item-extends", feedback("BLOCK", rcid="I", work_item="wi2"), "26"),
        ("approve", feedback("APPROVE", rcid="I"), "26"),
        ("revise", feedback("REVISE", rcid="I"), "26"),
        ("status-lower", write(FB, lambda ids: F.verdict("block", rcid=ids["I"])), "26"),
        ("status-absent", write(FB, lambda ids: F.verdict(None, rcid=ids["I"])), "26"),
        ("rcid-upper", write(FB, lambda ids: F.verdict("BLOCK", rcid=ids["I"].upper())), None),
        ("rcid-short", write(FB, lambda ids: F.verdict("BLOCK", rcid=ids["I"][:-1])), "26"),
        ("empty-file", write(FB, ""), "26"),
        ("crlf", write(FB, lambda ids: F.verdict("BLOCK", rcid=ids["I"]).replace("\n", "\r\n")), None),
        ("multibyte", write(FB, lambda ids: "é " + F.verdict("BLOCK", rcid=ids["I"])), None),
        ("flat-layout-file", write(".ai-review/feedback/REVIEW_FEEDBACK.md", lambda ids: F.verdict("BLOCK", rcid=ids["I"])),
         "26"),
        ("content-moved", chain(feedback("BLOCK", rcid="I"), commit_file(F.IMPL, "more\n", "more")), None),
        ("plan-rcid", feedback("BLOCK", rcid="0" * 64), "26")):
    add(D, "row-25-pass-%s" % name, item(LOCAL_P, mutate=mut), expect)
# I(): its inputs subscripted inside the call
for name, mut, expect in (
        ("base-absent", edit_item(base_commit="ABSENT"), "raise:KeyError"),
        ("type-absent", edit_item(work_item_type="ABSENT"), "raise:KeyError"),
        ("type-feature", edit_item(work_item_type="feature"), None),
        ("type-null", edit_item(work_item_type=None), None),
        ("type-int", edit_item(work_item_type=3), None),
        ("base-null", edit_item(base_commit=None), None),
        ("base-int", edit_item(base_commit=7), None),
        ("base-unknown", edit_item(base_commit="d" * 40), None),
        ("declarations-missing", remove(DECL), None),
        ("declarations-corrupt", write(DECL, "{bad"), None),
        ("declarations-list", write(DECL, "[]\n"), None)):
    for phase in (LOCAL_P, MANUAL_P):
        add(D, "row-25-current-i-%s-%s" % (name, short(phase, "2.2")), item(phase, mutate=mut), expect)

# ================================================================== row 25a: the generation check
add(D, "row-25a-head-moved-local", item(LOCAL_P, mutate=move_head), "25a:bundle_generation_mismatch")
add(D, "row-25a-head-moved-local-default-policy", item(LOCAL_P, policy="default", mutate=move_head),
    "25a:bundle_generation_mismatch")
add(D, "row-25a-head-moved-manual-no-fb", item(MANUAL_P, mutate=move_head), "28")
add(D, "row-25a-head-moved-manual-default-local-fb", item(MANUAL_P, policy="default", mutate=move_head), "28")
for name, fbm, expect in (
        ("approve", feedback("APPROVE", rcid="I", role=F.MANUAL), "25a"),
        ("revise", feedback("REVISE", rcid="I", role=F.MANUAL), "25a"),
        ("local-role", feedback("APPROVE", rcid="I", role=F.LOCAL), "28"),
        ("block", feedback("BLOCK", rcid="I", role=F.MANUAL), "25"),
        ("other-rcid", feedback("APPROVE", rcid="e" * 64, role=F.MANUAL), "28"),
        ("recorded", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(
            implementation_review_stages=lambda w, ids: dict(w["implementation_review_stages"], **{F.MANUAL: {"v": 1}}))),
         "28")):
    add(D, "row-25a-head-moved-manual-%s" % name, item(MANUAL_P, mutate=chain(move_head, fbm)), expect)
add(D, "row-25a-head-moved-back", item(LOCAL_P, mutate=chain(move_head, lambda r, s, i: (F.git(r, "reset", "-q", "--soft", "HEAD~1"), None)[1])),
    "26")


def other_root(root, state, ids):
    F.bundle(root, ids["I"], ids["head"], manifest_extra="worktree_root: /nonexistent-p5e\n")


add(D, "row-25a-other-worktree-root", item(LOCAL_P, mutate=other_root), "25a", normalize=TMP_NORM)
add(D, "row-25a-manifest-no-generation-head", item(LOCAL_P, mutate=chain(move_head, manifest_edit(
    lambda ids: "generation_head: %s\n" % ids["head"], ""))), None)
add(D, "row-25a-manifest-head-malformed", item(LOCAL_P, mutate=manifest_edit(
    lambda ids: "generation_head: %s\n" % ids["head"], "generation_head: HEAD\n")), None)
add(D, "row-25a-manifest-missing-head-moved", item(LOCAL_P, mutate=chain(move_head, remove(CUR + "/MANIFEST.md"))), None)
add(D, "row-25a-bundle-missing-head-moved", item(LOCAL_P, mutate=chain(move_head, remove(CUR))), None)

# ================================================================== row 25b: the bundle check
FAULTS = (
    ("missing-directory", remove(CUR)),
    ("manifest-removed", remove(CUR + "/MANIFEST.md")),
    ("extra-file", write(CUR + "/DIFF.patch", "x\n")),
    ("file-edited", write(CUR + "/IMPLEMENTATION_SUMMARY.md", "edited\n")),
    ("manifest-stage-plan", manifest_edit("stage: implementation", "stage: plan")),
    ("manifest-rcid-other", manifest_edit(lambda ids: "review_content_id: " + ids["I"], "review_content_id: " + "d" * 64)),
    ("manifest-rcid-absent", manifest_edit(lambda ids: "review_content_id: %s\n" % ids["I"], "")),
    ("manifest-bundle-id-absent", lambda r, s, i: (r / CUR / "MANIFEST.md").write_text(
        "\n".join(x for x in (r / CUR / "MANIFEST.md").read_text().split("\n") if not x.startswith("bundle_id:")))),
    ("manifest-directory", chain(remove(CUR + "/MANIFEST.md"), write(CUR + "/MANIFEST.md/x", ""))),
    ("reclassified", lambda r, s, i: F.write(r, DECL, json.dumps(_reclassified(r)) + "\n")),
)


def _reclassified(root):
    """`TestImplementationReviewRows2_2.reclassify`: the implementation content excluded."""
    decl = json.loads((root / DECL).read_text())
    stage = decl["implementation_stage"]
    del stage["protected_paths"][F.IMPL]
    stage["excluded_paths"][F.IMPL] = "reclassified by the test"
    return decl


for name, fault in FAULTS:
    add(D, "row-25b-%s-local" % name, item(LOCAL_P, mutate=fault), None)
    add(D, "row-25b-%s-manual" % name, item(MANUAL_P, mutate=chain(feedback("APPROVE", rcid="I", role=F.MANUAL), fault)), None)


def flat(root, state, ids):
    """The bundle on the flat compatibility path (`.ai-review/current/`), the item's own directory
    absent: the implementation stage resolves the flat path, the plan stage the scoped one."""
    shutil.move(str(root / CUR), str(root / ".ai-review/current"))
    shutil.rmtree(root / ".ai-review" / WI)


add(D, "flat-layout-local", item(LOCAL_P, mutate=flat), "26")
add(D, "flat-layout-local-head-moved", item(LOCAL_P, mutate=chain(flat, move_head)), "25a")
add(D, "flat-layout-local-tampered", item(LOCAL_P, mutate=chain(flat, write(".ai-review/current/DIFF.patch", "x\n"))),
    "25b")
add(D, "row-25b-manual-no-fb-bundle-missing", item(MANUAL_P, mutate=remove(CUR)), "25b")
for name, rev in (("2", 2), ("1", 1), ("3", 3), ("true", True), ("str-2", "2"), ("null", None), ("big", 10 ** 30)):
    add(D, "row-25b-revision-%s" % name, item(LOCAL_P, mutate=chain(remove(CUR), edit_item(implementation_revision=rev))), "25b")
add(D, "row-25b-base-absent-bundle-missing", item(LOCAL_P, mutate=chain(remove(CUR), edit_item(base_commit="ABSENT"))), None)
add(D, "row-25b-symlink-in-bundle", item(LOCAL_P), None, inp={CUR + "/link": ("symlink", "REVIEW_REQUEST.md")})
add(D, "row-25b-manifest-symlink", item(LOCAL_P, mutate=remove(CUR + "/MANIFEST.md")), None,
    inp={CUR + "/MANIFEST.md": ("symlink", "REVIEW_REQUEST.md")})
add(D, "row-25b-unreadable-file", item(LOCAL_P), None, chmod={CUR + "/IMPLEMENTATION_SUMMARY.md": "0o000"})

# ================================================================== rows 27 and 28: the manual review
for policy in ("human", "default"):
    for status in ("APPROVE", "REVISE"):
        add(D, "row-27-%s-%s" % (slug(status), policy), item(MANUAL_P, policy=policy, mutate=feedback(
            status, rcid="I", role=F.MANUAL, work_item=None)), "27:manual_verdict_unrecorded")
MI = "implementation_review_stages"
for name, mut, expect in (
        ("role-lowercase", feedback("APPROVE", rcid="I", role="manual_external_implementation_review"), "28"),
        ("role-local", feedback("APPROVE", rcid="I", role=F.LOCAL), "28"),
        ("role-plan", feedback("APPROVE", rcid="I", role="MANUAL_EXTERNAL_PLAN_REVIEW"), "28"),
        ("role-absent", feedback("APPROVE", rcid="I"), "28"),
        ("role-space", feedback("APPROVE", rcid="I", role=F.MANUAL + " "), None),
        ("role-mixed-case", feedback("APPROVE", rcid="I", role="Manual_External_Implementation_Review"), "28"),
        ("status-block", feedback("BLOCK", rcid="I", role=F.MANUAL), "25"),
        ("status-lower", write(FB, lambda ids: F.verdict("approve", rcid=ids["I"], role=F.MANUAL)), "28"),
        ("status-absent", write(FB, lambda ids: F.verdict(None, rcid=ids["I"], role=F.MANUAL)), "28"),
        ("status-other", write(FB, lambda ids: F.verdict("APPROVED", rcid=ids["I"], role=F.MANUAL)), "28"),
        ("other-rcid", feedback("APPROVE", rcid="f" * 64, role=F.MANUAL), "28"),
        ("no-rcid", feedback("APPROVE", bundle="B", role=F.MANUAL), "28"),
        ("other-item", feedback("APPROVE", rcid="I", role=F.MANUAL, work_item="other"), "28"),
        ("recorded", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(
            **{MI: lambda w, ids: dict(w[MI], **{F.MANUAL: {"verdict": "APPROVE"}})})), "28"),
        ("recorded-null", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(
            **{MI: lambda w, ids: dict(w[MI], **{F.MANUAL: None})})), "27"),
        ("recorded-false", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(
            **{MI: lambda w, ids: dict(w[MI], **{F.MANUAL: False})})), "28"),
        ("recorded-other-content", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(
            **{MI: lambda w, ids: dict(w[MI], review_content_id="d" * 64, **{F.MANUAL: {"v": 1}})})), "27"),
        ("recorded-rcid-upper", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(
            **{MI: lambda w, ids: dict(w[MI], review_content_id=ids["I"].upper(), **{F.MANUAL: {"v": 1}})})), "27"),
        ("recorded-rcid-short", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(
            **{MI: lambda w, ids: dict(w[MI], review_content_id=ids["I"][:-1], **{F.MANUAL: {"v": 1}})})), "27"),
        ("recorded-rcid-space", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(
            **{MI: lambda w, ids: dict(w[MI], review_content_id=ids["I"] + " ", **{F.MANUAL: {"v": 1}})})), "27"),
        ("recorded-rcid-absent", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(
            **{MI: lambda w, ids: {F.MANUAL: {"v": 1}}})), "27"),
        ("recorded-lowercase-key", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(
            **{MI: lambda w, ids: dict(w[MI], manual_external_implementation_review={"v": 1})})), "27"),
        ("stages-empty", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(**{MI: {}})), "27"),
        ("stages-null", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(**{MI: None})), "27"),
        ("stages-absent", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(**{MI: "ABSENT"})), "27"),
        ("stages-zero", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(**{MI: 0})), "27"),
        ("stages-false", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(**{MI: False})), "27"),
        ("stages-empty-list", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(**{MI: []})), "27"),
        ("stages-list", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(**{MI: [1]})), "raise:AttributeError"),
        ("stages-str", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(**{MI: "x"})), "raise:AttributeError"),
        ("stages-int", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(**{MI: 3})), "raise:AttributeError"),
        ("stages-rcid-int", chain(feedback("APPROVE", rcid="I", role=F.MANUAL), edit_item(
            **{MI: lambda w, ids: dict(w[MI], review_content_id=5, **{F.MANUAL: {"v": 1}})})), "27"),
        ("no-feedback-stages-list", edit_item(**{MI: [1]}), "raise:AttributeError"),
        ("feedback-other-item-stages-list", chain(feedback("APPROVE", rcid="I", work_item="other"), edit_item(**{MI: [1]})),
         "raise:AttributeError")):
    add(D, "row-27-%s" % name, item(MANUAL_P, mutate=mut), expect)
# at the local phase rows 25a and 27 do not read the ledger
add(D, "row-27-local-ledger-not-read", item(LOCAL_P, mutate=edit_item(**{MI: [1]})), "26")


# ================================================================== rows 28a/28b: the automatic technical gate
def unaudited(root, state, ids):
    state = copy.deepcopy(state)
    for audit_key in ("verdict_sha256", "run_ref", "reviewer_model"):
        state["work_items"][WI][MI][F.MANUAL].pop(audit_key, None)
    return state


def without_verdict_digest(root, state, ids):
    """The manual stage without `verdict_sha256` only: its `reviewer_model` stays, so
    `review_evidence_audited` is the one requirement unmet."""
    state = copy.deepcopy(state)
    del state["work_items"][WI][MI][F.MANUAL]["verdict_sha256"]
    return state


def unmet_ids(*names):
    """The decision's text names exactly these unmet requirements, in this order."""
    def check(d):
        unmet = d["reason"]["text"].split("not satisfiable: ", 1)[1]
        return re.findall(r"(?:^|; )(gate_reachable|verdict_approve_bound|distinct_reviewer_models|"
                          r"review_evidence_audited): ", unmet) == list(names)
    return check


def withdrawal(present):
    """The 28b remedy offers the withdrawal (an unmet requirement recorded at ingest), or does not."""
    return lambda d: ("withdraw with /apply-implementation-review %s" % WI in d["reason"]["remedy"]) == present


def lowering(present):
    """The decision's `policy` is the adopted one and carries `gate_lowering`, or does not."""
    return lambda d: d["policy"]["source"] == "adopted" and ("gate_lowering" in d["policy"]) == present


def one_family(root, state, ids):
    state = copy.deepcopy(state)
    stages = state["work_items"][WI][MI]
    stages[F.MANUAL]["reviewer_model"] = stages[F.LOCAL]["reviewer_model"]
    return state


def policy_file(body):
    return write(F.POLICY, body if isinstance(body, str) else json.dumps(body))


add(D, "row-28b-unaudited", item(EXT_P, policy="default", mutate=unaudited), "28b:gate_evidence_unmet",
    check=unmet_ids("distinct_reviewer_models", "review_evidence_audited"))
add(D, "row-28-gate-audit-digest-absent", item(EXT_P, policy="default", mutate=without_verdict_digest), "28b",
    check=lambda d: unmet_ids("review_evidence_audited")(d) and withdrawal(True)(d))
for name, mut, expect in (
        ("one-family", one_family, "28b"),
        ("both-unmet", chain(one_family, unaudited), "28b"),
        ("bundle-not-named", feedback("APPROVE", rcid="I", role=F.MANUAL, bundle="c" * 64, model=F.OPENAI), "28b"),
        ("bundle-not-named-one-family", chain(one_family, feedback("APPROVE", rcid="I", role=F.MANUAL, bundle="c" * 64)),
         "28b"),
        ("verdict-revise", feedback("REVISE", rcid="I", bundle="B", role=F.MANUAL, model=F.OPENAI), None),
        ("technical-human", policy_file({"schema_version": 1, "gates": {"technical_approval": {"human": True}}}), "29"),
        ("all-human", policy_file(F.ALL_HUMAN), "29"),
        ("plan-human", policy_file({"schema_version": 1, "gates": {"plan_approval": {"human": True}}}), "28a"),
        ("other-gates-human", policy_file({"schema_version": 1, "gates": {
            "plan_approval": {"human": True}, "acceptance": {"human": True}}}), "28a"),
        ("require-empty-unadopted", chain(one_family, policy_file(
            {"schema_version": 1, "gates": {"technical_approval": {"require": []}}})), "28b"),
        ("policy-corrupt", policy_file("{bad"), None),
        ("policy-list", policy_file("[]"), None),
        ("unreachable-head-moved", move_head, "30:bundle_generation_mismatch"),
        ("unreachable-no-feedback", remove(FB), "30:no_review_round"),
        ("unreachable-ledger-stale", edit_item(**{MI: lambda w, ids: dict(w[MI], review_content_id="d" * 64)}),
         "30:review_ledger_stale"),
        ("unreachable-block", feedback("BLOCK", rcid="I", role=F.MANUAL), "30:review_blocked"),
        ("unreachable-dirty", write(F.IMPL, "dirty\n"), "30:protected_path_dirty"),
        ("unreachable-bundle-missing", remove(CUR), "30:bundle_unverified"),
        ("unaudited-stage-missing", edit_item(**{MI: lambda w, ids: {k: v for k, v in w[MI].items() if k != F.MANUAL}}),
         None)):
    add(D, "row-28-gate-%s" % name, item(EXT_P, policy="default", mutate=mut), expect)


def adopt(require):
    """An adopted policy (committed, then adopted) before the implementation commit: `require: []`
    lowers the technical gate (`gate_lowering` on the decision)."""
    def pre(root, state, ids):
        import workflow_gate_policy_test as gpt
        policy = {"schema_version": 1, "gates": {"technical_approval": {"require": require}}}
        F.write(root, F.POLICY, json.dumps(policy))
        F.commit(root, ids, "policy file", F.POLICY)
        with F.dated(ids["n"]):
            ws.adopt_gate_policy(root, confirmation=gpt.confirmation_for(policy), now="2026-10-03T12:00:00Z")
        ids["n"] += 1
        return F.read_state(root)
    return pre


add(D, "row-28a-gate-lowering-adopted", item(EXT_P, policy="default", pre=adopt([])), "28a", check=lowering(True))
add(D, "row-28a-gate-lowering-no-manual-model", item(EXT_P, policy="default", pre=adopt([]), manual_model=None), "28a",
    check=lowering(True))
# `require: ["distinct_reviewer_models"]` is the default's own requirement and lowers nothing
add(D, "row-28b-adopted-default-require-unaudited", item(EXT_P, policy="default", pre=adopt(["distinct_reviewer_models"]),
                                                         mutate=unaudited), "28b", check=lowering(False))
# the lowering on a decision that is not satisfiable: `require: []` adopted, then the audit keys gone
add(D, "row-28b-gate-lowering-unaudited", item(EXT_P, policy="default", pre=adopt([]), mutate=unaudited), "28b",
    check=lambda d: lowering(True)(d) and unmet_ids("review_evidence_audited")(d))

# ================================================================== rows 29 and 30: the human technical gate
def pin(root, state, ids):
    return ws.record_technical_review_block_pin(copy.deepcopy(state), WI, bundle_id=ids["B"], review_content_id=ids["I"],
                                                now="t-pin")


CAUSES = (
    ("no-review-round", remove(FB), "30:no_review_round"),
    ("review-blocked", feedback("BLOCK", rcid="I"), "30:review_blocked"),
    ("review-block-pinned", pin, "30:review_block_pinned"),
    ("protected-path-dirty", write(F.IMPL, "dirty\n"), "30:protected_path_dirty"),
    ("provenance-stale", edit_item(reviewed_implementation_head=lambda w, ids: ids["base"]),
     "30:implementation_provenance_stale"),
    ("ledger-stale", edit_item(**{MI: lambda w, ids: dict(w[MI], review_content_id="d" * 64)}), "30:review_ledger_stale"),
    ("generation-mismatch", move_head, "30:bundle_generation_mismatch"),
    ("bundle-unverified", remove(CUR), "30:bundle_unverified"),
    ("bundle-unverified-post-fix", chain(remove(CUR), edit_item(implementation_revision=2)), "30:bundle_unverified"),
    ("bundle-manifest-missing", remove(CUR + "/MANIFEST.md"), "30:bundle_unverified"),
)
for name, mut, expect in CAUSES:
    add(D, "row-30-%s" % name, item(EXT_P, mutate=mut), expect)
# the remedy names the state's key, not the item's `work_item_id` field
add(D, "row-30-review-blocked-item-field-other", item(EXT_P, mutate=chain(feedback("BLOCK", rcid="I"),
                                                                          edit_item(work_item_id="other"))),
    "30:review_blocked", check=lambda d: d["reason"]["remedy"] == "the late-fix re-entry: /apply-implementation-review wi")
for name, mut, expect in (
        ("revise", feedback("REVISE", rcid="I", bundle="B", role=F.MANUAL), None),
        ("status-absent", write(FB, lambda ids: F.verdict(None, rcid=ids["I"])), None),
        ("feedback-other-item", feedback("APPROVE", rcid="I", work_item="other"), None),
        ("ledger-local-missing", edit_item(**{MI: lambda w, ids: {k: v for k, v in w[MI].items() if k != F.LOCAL}}), None),
        ("ledger-manual-revise", edit_item(**{MI: lambda w, ids: dict(w[MI], **{F.MANUAL: dict(w[MI][F.MANUAL],
                                                                                            verdict="REVISE")})}), None),
        ("ledger-null", edit_item(**{MI: None}), None),
        ("pinned-and-blocked", chain(pin, feedback("BLOCK", rcid="I")), "30:review_block_pinned"),
        ("dirty-and-blocked", chain(write(F.IMPL, "dirty\n"), feedback("BLOCK", rcid="I")), "30:review_blocked"),
        ("excluded-commit", commit_file("notes.txt", "n\n", "an unclassified commit"), None)):
    add(D, "row-29-%s" % name, item(EXT_P, mutate=mut), expect)

# ================================================================== the calls that refuse or raise
def disk_layout(value):
    """The state FILE (which `resolve_feedback_dir` reads) names another feedback layout; the state
    `decide` is given does not."""
    def m(root, state, ids):
        disk = copy.deepcopy(state)
        if value is None:
            del disk["work_items"][WI]["feedback_layout"]
        else:
            disk["work_items"][WI]["feedback_layout"] = value
        F.write(root, STATE, F.dumps(disk))
    return m


for phase, pol, expect in ((LOCAL_P, "human", "refused:25"), (MANUAL_P, "human", "refused:25"),
                           (EXT_P, "human", "refused:29"), (EXT_P, "default", "refused:28a")):
    add(D, "refused-feedback-layout-unknown-%s-%s" % (short(phase, "2.2"), pol), item(phase, policy=pol,
                                                                                    mutate=disk_layout("bogus")), expect)
add(D, "refused-feedback-layout-int", item(MANUAL_P, mutate=disk_layout(7)), None)
add(D, "feedback-layout-flat-on-disk", item(LOCAL_P, mutate=disk_layout(None)), None)
add(D, "feedback-layout-flat-on-disk-block", item(LOCAL_P, mutate=chain(disk_layout(None), write(
    ".ai-review/feedback/REVIEW_FEEDBACK.md", lambda ids: F.verdict("BLOCK", rcid=ids["I"])))), None)
for phase in (LOCAL_P, EXT_P):
    add(D, "raise-feedback-directory-%s" % short(phase, "2.2"), item(phase, mutate=chain(
        remove(FB) if phase == EXT_P else (lambda *a: None), write(FB + "/x", ""))), None)
add(D, "raise-feedback-not-utf8", item(LOCAL_P, mutate=write(FB, b"\xff\xfe")), "raise:UnicodeDecodeError")
# the feedback directory is a regular file: `NotADirectoryError`, which is not "no file"
add(D, "raise-feedback-dir-is-a-file", item(LOCAL_P, mutate=write(pathlib.PurePosixPath(FB).parent.as_posix(), "x\n")),
    "raise:NotADirectoryError")
add(D, "raise-feedback-unreadable", item(MANUAL_P, mutate=write(FB, "x\n")), "raise:PermissionError", chmod={FB: "0o000"})
add(D, "raise-feedback-not-utf8-external", item(EXT_P, mutate=write(FB, b"\xff\xfe")), None)
add(D, "refused-state-file-missing-local", item(LOCAL_P, mutate=remove(STATE)), None)
add(D, "refused-state-file-missing-implementing", item(IMPL_P, checkpoints=CK, mutate=remove(STATE)), None)

# ================================================================== the snapshot (P5e checklist)
for name, mut, expect in (
        ("outstanding", None, "23"),
        ("terminal", checkpoints(C1={"status": "COMPLETE"}, C2={"status": "COMPLETE"}), "24"),
        ("registry-less", edit_item(registry_path=None), "24"),
        ("not-ready", registry({"plan_revision": 1, "checkpoints": [{"id": "C1", "depends_on": ["Z"]}]}), "refused:23"),
        ("registry-refused", edit_item(registry_path="missing.json"), "refused:23"),
        ("revisions", edit_item(implementation_revision=3, plan_revision=2, current_checkpoint_id="C1"), "23")):
    add(D, "snapshot-%s" % name, item(IMPL_P, checkpoints=CK, mutate=mut), expect)
add(D, "snapshot-self-reviewing", item(SELF_P, checkpoints=CK), "24")
built = item(IMPL_P, checkpoints=CK)
add(D, "snapshot-identity-current", built, "23", args_tail=("wi", p.state_identity(WI, built[1])))
add(D, "snapshot-identity-stale", built, "protocol:stale_decision", args_tail=("wi", "0" * 64))

# ================================================================== the registered divergences of the files read
# Rows 22 to 30 are the first of `next-action` to read the item's registry (row 23, the working
# tree), the committed plan-stage files (row 22: `implementing_entry_status` at HEAD), the artifact
# declarations (**I**, rows 25 and 30) and the gate policy (rows 28a to 30). Python decodes each with
# `json.loads`; the Rust reader and canonical writer refuse what `defects.toml` registers (DIV-FLOAT,
# DIV-NESTING, DIV-LONE-SURROGATE). `expect` is Python's answer; `record-rust` writes the Rust one.
FLOAT, NESTING, SURROGATE = "DIV-FLOAT", "DIV-NESTING", "DIV-LONE-SURROGATE"
REG_FILE = "docs/ai-workflow/registry/%s-registry.json" % WI
MAP_FILE = "docs/ai-workflow/requirements/%s-mapping.json" % WI


def lists(n):
    return "[" * n + "]" * n


def with_key(text, lit):
    """The JSON object `text` with one more key, `"x"`, holding the literal `lit`."""
    return json.dumps(json.loads(text))[:-1] + ', "x": ' + lit + "}\n"


def add_key(rel, lit):
    """The working-tree file `rel` with the key `"x": lit` added (an unstaged edit)."""
    def m(root, state, ids):
        F.write(root, rel, with_key((root / rel).read_text(), lit))
    return m


def seed_key(rel, lit):
    """The base commit's `rel` with the key `"x": lit`: the approved plan-stage content holds it."""
    def edit(files):
        files[rel] = with_key(files[rel], lit)
        return files
    return edit


def pin_name(label, defect):
    return label + ("-divergence" if defect else "")


REG_PINS = (
    # (label, the literal, the register entry): the working-tree registry at row 23
    ("registry-float", "1.5", FLOAT),
    ("registry-nesting-1001-levels", lists(1000), NESTING),
    ("registry-lone-surrogate", '"\\ud800"', SURROGATE),
    # the canonical writer's limit does not apply to the registry: 128 levels are read by both
    ("registry-nesting-128-levels", lists(127), None),
)
for label, lit, defect in REG_PINS:
    add(D, pin_name(label, defect), item(IMPL_P, checkpoints=CK, mutate=add_key(REG_FILE, lit)), "23:checkpoint_outstanding",
        defect=defect)
add(D, "registry-lone-surrogate-top-level-string-divergence", item(IMPL_P, checkpoints=CK, mutate=write(
    REG_FILE, '"\\ud800"\n')), "refused:23", defect=SURROGATE)
# a committed plan-stage file (row 22 reads HEAD's): Python answers row 23
COMMITTED = (("committed-registry-float", REG_FILE), ("committed-mapping-float", MAP_FILE),
             ("committed-artifacts-float", DECL))
for label, rel in COMMITTED:
    add(D, pin_name(label, FLOAT), item(IMPL_P, checkpoints=CK, seed_edit=seed_key(rel, "1.5")), "23:checkpoint_outstanding",
        defect=FLOAT)
# the working-tree artifact declarations (**I** at row 25; the gate's dirty-path check at row 30)
# and the state file on disk (`resolve_feedback_dir`'s layout read at row 25; the argument is clean)
add(D, pin_name("local-artifacts-float", FLOAT), item(LOCAL_P, mutate=add_key(DECL, "1.5")), "26", defect=FLOAT)
add(D, pin_name("local-state-file-float", FLOAT), item(LOCAL_P, mutate=add_key(STATE, "1.5")), "26", defect=FLOAT)
add(D, pin_name("external-artifacts-float", FLOAT), item(EXT_P, policy="default", mutate=add_key(DECL, "1.5")),
    "30:protected_path_dirty", defect=FLOAT)
POLICY_PINS = (
    # (label, the fixture's policy, the working-tree file, Python's answer, the register entry)
    ("policy-float", "default", '{"schema_version": 1.0}', "28a", FLOAT),
    ("policy-float-all-human", "human", '{"schema_version": 1, "human_approval": true, "x": 1e3}', "29", FLOAT),
    # the canonical writer's limit (D-008): the object and 126 lists are 127 levels, which both hash
    ("policy-nesting-127-levels", "default", '{"schema_version": 1, "x": %s}' % lists(126), "28a", None),
    ("policy-nesting-128-levels", "default", '{"schema_version": 1, "x": %s}' % lists(127), "28a", NESTING),
    # the reader's limit (D-011)
    ("policy-nesting-1001-levels", "default", '{"schema_version": 1, "x": %s}' % lists(1000), "28a", NESTING),
    # inside an object Python's digest cannot encode it; a top-level string is hashed as bytes
    ("policy-lone-surrogate", "default", '{"schema_version": 1, "x": "\\ud800"}', "raise:UnicodeEncodeError", SURROGATE),
    ("policy-lone-surrogate-top-level-string", "default", '"\\ud800"', "28a", SURROGATE),
)
for label, pol, text, expect, defect in POLICY_PINS:
    add(D, pin_name(label, defect), item(EXT_P, policy=pol, mutate=write(F.POLICY, text)), expect, defect=defect)

# ================================================================== evaluate_catalogue: the calls reached
E = "evaluate"
for name, args, expect in (
        ("implementing-23", (IMPL_P, "2.2", "human", dict(checkpoints=CK)), "23"),
        ("implementing-22", (IMPL_P, "2.1", "human", dict(approve=False)), "22"),
        ("implementing-24", (IMPL_P, "2.2", "human", dict(checkpoints=CK, mutate=checkpoints(
            C1={"status": "COMPLETE"}, C2={"status": "COMPLETE"}))), "24"),
        ("implementing-refused-23", (IMPL_P, "2.2", "human", dict(checkpoints=CK, mutate=registry(
            {"plan_revision": 1, "checkpoints": [{"id": "C1", "depends_on": ["Z"]}]}))), "refused:23"),
        ("self-reviewing", (SELF_P, "2.2", "human", dict(checkpoints=CK)), "24"),
        ("local", (LOCAL_P, "2.2", "human", {}), "26"),
        ("local-25", (LOCAL_P, "2.2", "human", dict(mutate=feedback("BLOCK", rcid="I"))), "25"),
        ("local-25a", (LOCAL_P, "2.2", "human", dict(mutate=move_head)), "25a"),
        ("local-25b", (LOCAL_P, "2.2", "human", dict(mutate=remove(CUR))), "25b"),
        ("manual", (MANUAL_P, "2.2", "human", {}), "28"),
        ("manual-27", (MANUAL_P, "2.2", "human", dict(mutate=feedback("APPROVE", rcid="I", role=F.MANUAL))), "27"),
        ("manual-local-fb", (MANUAL_P, "2.2", "default", {}), "28"),
        ("manual-25a", (MANUAL_P, "2.2", "human", dict(mutate=chain(move_head, feedback("APPROVE", rcid="I",
                                                                                         role=F.MANUAL)))), "25a"),
        ("external-28a", (EXT_P, "2.2", "default", {}), "28a"),
        ("external-28b", (EXT_P, "2.2", "default", dict(mutate=unaudited)), "28b"),
        ("external-30-default", (EXT_P, "2.2", "default", dict(mutate=move_head)), "30"),
        ("external-29", (EXT_P, "2.2", "human", {}), "29"),
        ("external-30", (EXT_P, "2.2", "human", dict(mutate=remove(CUR))), "30")):
    phase, gv, pol, kw = args
    add(E, name, item(phase, gv, pol, **kw), expect)

# ================================================================== op_next_action (the state file read)
O = "op-next-action"
for name, args, expect in (("implementing", (IMPL_P, "2.2", "human", dict(checkpoints=CK)), "23"),
                           ("local", (LOCAL_P, "2.2", "human", {}), "26"),
                           ("external-default", (EXT_P, "2.2", "default", {}), "28a")):
    add(O, name, item(*args[:3], **args[3]), expect)

# ================================================================== CLI end to end
CLI = []
for name, args in (("implementing-2-1", (IMPL_P, "2.1", "human", dict(checkpoints=CK))),
                   ("implementing-22", (IMPL_P, "2.2", "human", dict(approve=False))),
                   ("manual-unrecorded", (MANUAL_P, "2.2", "human", dict(mutate=feedback("APPROVE", rcid="I", role=F.MANUAL)))),
                   ("external-28a", (EXT_P, "2.2", "default", {})),
                   ("external-28b", (EXT_P, "2.2", "default", dict(mutate=unaudited))),
                   ("external-30", (EXT_P, "2.2", "human", dict(mutate=move_head)))):
    spec, _st, _ = item(*args[:3], **args[3])
    CLI.append(("protocol-p5e-e2e-" + name, spec, None, False))

# the divergence pins at the CLI: Python's answer (`internal_error` with a traceback where an
# exception leaves its evaluation) and the Rust one (`record-rust`). The working-tree registry's are
# `op-next-action` cases (the operation the CLI runs, on the state file, with the root `.`): the
# Rust answer at the CLI names the absolute path of the registry, which differs per run, and Python's
# names no path, so no normalizer location matches on both sides.
for label, lit, defect in REG_PINS:
    if defect:
        add(O, pin_name(label, defect), item(IMPL_P, checkpoints=CK, mutate=add_key(REG_FILE, lit)), "23",
            defect=defect)
E2E_PINS = [(label, dict(checkpoints=CK, seed_edit=seed_key(rel, "1.5")), IMPL_P, "human", "23", FLOAT)
            for label, rel in COMMITTED]
E2E_PINS += [("local-artifacts-float", dict(mutate=add_key(DECL, "1.5")), LOCAL_P, "human", "26", FLOAT)]
E2E_PINS += [(label, dict(mutate=write(F.POLICY, text)), EXT_P, pol, expect, defect)
             for label, pol, text, expect, defect in POLICY_PINS
             if label in ("policy-float", "policy-float-all-human", "policy-nesting-128-levels",
                          "policy-nesting-1001-levels", "policy-lone-surrogate")]
for label, kw, phase, pol, expect, defect in E2E_PINS:
    built = item(phase, policy=pol, **kw)
    cid = "protocol-p5e-e2e-" + pin_name(label, defect)
    checked(cid, O, built, expect)
    CLI.append((cid, built[0], defect, expect.startswith("raise:")))


def write_cases(out):
    for cid, fn, args, spec, desc, chmod, norm, inp, defect in cases:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        py, rs = FUNCS[fn]
        case = {"id": cid, "kind": "function", "description": desc,
                "function": {"python": py, "rust_op": rs, "rust_shim": ["{RUST_TARGET}/workflow-core-parity-shim"]},
                "args": args, "kwargs": {}, "env": {}, "normalize": norm, "cwd_tree": bool(inp),
                "repo": copy.deepcopy(spec)}
        if chmod:
            case["chmod"] = chmod
        if defect:
            case["defect"] = defect
        for rel, content in (inp or {}).items():
            F.put(d / "input", rel, content)
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    script = "{WF}/scripts/workflow_protocol.py"
    for cid, spec, defect, internal in CLI:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        argv = ["next-action"]
        python = ["{PYTHON}", "-c", P8.RUNNER, script] if internal else ["{PYTHON}", script]
        case = {"id": cid, "kind": "cli", "description": cid[len("protocol-p5e-e2e-"):],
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
    for cid, got in sorted(SEEN_OUT.items()):
        print("%-90s %s" % (cid, got), file=sys.stderr)
    if WRONG:
        sys.exit("\n".join("%s: got %s, expected %s" % w for w in WRONG))
    write_cases(OUT)
    by = {}
    for c in cases:
        by[c[1]] = by.get(c[1], 0) + 1
    by["e2e"] = len(CLI)
    print(len(cases) + len(CLI), by)
