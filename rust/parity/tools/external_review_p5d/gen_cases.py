#!/usr/bin/env python3
"""Write the `p5d-*` cases of step 6's slice P5d into OUTDIR (`case.json` and `input/`); `parity.py
record OUTDIR` writes `expected/`. The slice: rows 16a, 17, 18, 19, 20, 20a, 21 (`"1"`,
`AWAITING_EXTERNAL_PLAN_REVIEW`), 30a, 31, 31a, 32 (`"1"`/`"2.1"`,
`AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW`), 35a, 36 (`APPLYING_REVIEW_FEEDBACK`, every `gv`),
`_Context.B`, `_Context.bundle_binding_accepts` and the `_v1_*` helpers. Deterministic: the only
values computed from the checkout are the fixture commit's SHA (the harness's own `build_repo`,
fixed dates) and the `compute_bundle_id` of each synthetic bundle.

Families (function cases through `py_call`, `repo_root` ".", no clock is read):
- `decide`: `decide(".", state, "wi")` through `p5d_decide` (the state as the argument and as the
  state file the layout resolvers and the plan gate read), at every `(phase, gv)` pair the rows
  cover. A scenario where Python decides at row 33, 34 or 35 (slice P5e's `technical_gate`) is not
  written as a `decide` case (`DROP_ROWS`): its rows run in `steps`;
- `steps`: one `_Context` over `B`, `bundle_binding_accepts`, the `_v1_*` helpers and each row's
  predicate in turn (`p5d_row_steps`), past the first match, with `reached` and the memo;
- `memo`: `steps` in orders the catalogue never runs (a later row first, an undeclared call, the
  two stages' keys), for the memo and the declared classes;
- `evaluate`: `evaluate_catalogue` with the `(row, function)` calls reached;
- `e2e-*`: CLI cases (`next-action` through the script and the Rust binary).

Labels keep value tokens (`member`, `nonmember`, `near`, `falsy`, `wrong`, `edge`, `absent`,
`order`) for the trim; `grid-*` families are kept whole.

Usage: gen_cases.py WT OUTDIR; after `parity.py record OUTDIR`, gen_cases.py WT OUTDIR --drop-boundary
(the `DROP_ROWS` cases)."""
import copy
import json
import os
import pathlib
import shutil
import sys
import tempfile
import types

WT = pathlib.Path(sys.argv[1]).resolve()
OUT = pathlib.Path(sys.argv[2])
sys.path[:0] = [str(WT / "scripts"), str(WT / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_fingerprint as fp  # noqa: E402
import workflow_state as ws  # noqa: E402
import workflow_test_harness as h  # noqa: E402
import parity  # noqa: E402

sys.path.insert(0, str(WT / "rust/parity/tools/protocol_p8"))
import finalize as P8  # noqa: E402  (the internal-error runner and its note)

SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
W = "parity_wrappers."
FUNCS = {
    "decide": (W + "p5d_decide", "protocol.p5d_decide"),
    "steps": (W + "p5d_row_steps", "protocol.p5d_row_steps"),
    "memo": (W + "p5d_row_steps", "protocol.p5d_row_steps"),
    "evaluate": (W + "p5d_evaluate_catalogue", "protocol.p5d_evaluate_catalogue"),
}
STATE_PATH = ws.DEFAULT_STATE_PATH.as_posix()
WID = "wi"
C64, F64 = "c" * 64, "f" * 64
OTHER_BASE = "e" * 40
PLAN_PHASE = "AWAITING_EXTERNAL_PLAN_REVIEW"
IMPL_PHASE = "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"
APPLY_PHASE = "APPLYING_REVIEW_FEEDBACK"
DROP_ROWS = ("33", "34", "35")
cases = []
CLI = []
seen = set()


def dumps(v):
    return json.dumps(v, indent=2) + "\n"


def put(base, rel, content):
    path = pathlib.Path(base) / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, dict) and "symlink" in content:
        os.symlink(content["symlink"], path)
    elif isinstance(content, dict) and "dir" in content:
        path.mkdir(exist_ok=True)
        (path / ".keep").write_text("")  # git tracks no empty directory
    elif isinstance(content, bytes):
        path.write_bytes(content)
    else:
        with open(path, "w", encoding="utf-8", newline="") as handle:
            handle.write(content)


LIGHT_REPO = {"commits": [{"id": "base", "message": "commit\n", "files": {"f-base": "base\n"}}]}


def build(repo, files=None):
    """The case's cwd as the harness builds it (input/ first, then the fixture): (dir, head)."""
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5d-gen-"))
    home, cwd = tmp / "home", tmp / "cwd"
    home.mkdir()
    cwd.mkdir()
    (home / "empty-gitconfig").write_bytes(b"")
    for rel, content in (files or {}).items():
        put(cwd, rel, content)
    env = parity.hermetic_env(types.SimpleNamespace(env={}), home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
    built = parity.build_repo("gen", parity.parse_repo("gen", repo), cwd, env)
    return tmp, cwd, built["head"]


_tmp, _cwd, BASE = build(LIGHT_REPO)
shutil.rmtree(_tmp, ignore_errors=True)
HEAD = BASE  # the fixture's one commit: the generation check's current HEAD


# ------------------------------------------------------------------ items and states
def item(phase, gv, base=BASE, layout="scoped", **extra):
    it = h.base_work_item(phase=phase, governing_workflow_version=gv, state_revision=1, base_commit=base,
                          work_item_id=WID)
    if base == "@absent":
        it.pop("base_commit")
    if layout is not None:
        it["feedback_layout"] = layout
    for k, v in extra.items():
        if v == "@absent":
            it.pop(k, None)
        else:
            it[k] = v
    return it


def state_of(it, wid=WID):
    return {"schema_version": h.SCHEMA_VERSION, "active_work_item_id": wid, "work_items": {wid: it}}


# ------------------------------------------------------------------ feedback and bundles
def verdict(status="REVISE", wi=WID, rcid=None, rbid=None, rbase=None, extra=""):
    lines = ["# Review Decision", ""]
    if status is not None:
        lines += ["Status: " + status, ""]
    if rbid is not None:
        lines.append("Reviewed bundle ID: " + rbid)
    if rbase is not None:
        lines.append("Reviewed base commit: " + rbase)
    if wi is not None:
        lines.append("Work item: " + wi)
    if rcid is not None:
        lines.append(fp.FEEDBACK_REVIEW_CONTENT_ID_LABEL + " " + rcid)
    lines += ["", "## Blocking findings", "", "- a finding", ""]
    return "\n".join(lines) + extra


SCOPED_FB = ".ai-review/%s/feedback/REVIEW_FEEDBACK.md" % WID
FLAT_FB = ".ai-review/feedback/REVIEW_FEEDBACK.md"
SCOPED_BUNDLE = ".ai-review/%s/current" % WID
FLAT_BUNDLE = ".ai-review/current"
PLACEHOLDER = "0" * 64


def manifest(stage="plan", wid=WID, base=BASE, rcid=C64, bid="@auto", gen_head=None):
    lines = ["# Review bundle manifest", ""]
    if stage is not None:
        lines.append("stage: " + stage)
    if wid is not None:
        lines.append("work_item_id: " + wid)
    if base is not None:
        lines.append("base_commit: " + base)
    if bid is not None:
        lines.append("bundle_id: " + (PLACEHOLDER if bid == "@auto" else bid))
    if rcid is not None:
        lines.append("review_content_id: " + rcid)
    if gen_head is not None:
        lines.append("generation_head: " + gen_head)
    return "\n".join(lines) + "\n"


def bundle_id_of(files):
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5d-bid-"))
    try:
        for rel, content in files.items():
            put(tmp, rel, content)
        return fp.compute_bundle_id(tmp)[0]
    except Exception:  # noqa: BLE001
        return None
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def bundle(man="@default", others=None, where=SCOPED_BUNDLE, stage="plan", **mkw):
    """({repo-relative path: content}, bundle_id): a bundle directory whose manifest (when it states the
    placeholder) states the directory's own id."""
    if man == "@default":
        man = manifest(stage=stage, **mkw)
    inner = dict(others if others is not None else {"REVIEW_REQUEST.md": "# Review request\n"})
    if man is not None:
        inner["MANIFEST.md"] = man
    bid = bundle_id_of(inner)
    if bid is not None and isinstance(man, str) and ("bundle_id: " + PLACEHOLDER) in man:
        inner["MANIFEST.md"] = man.replace("bundle_id: " + PLACEHOLDER, "bundle_id: " + bid)
        assert bundle_id_of(inner) == bid
    return {where + "/" + rel: v for rel, v in inner.items()}, bid


PLAN_BUNDLE, PB = bundle()
PLAN_BUNDLE_STALE_GEN, PBG = bundle(gen_head="0" * 40)
IMPL_BUNDLE, IB = bundle(stage="implementation")
NO_MANIFEST = {SCOPED_BUNDLE + "/REVIEW_REQUEST.md": "# Review request\n"}
SYMLINK_BUNDLE = dict(PLAN_BUNDLE, **{SCOPED_BUNDLE + "/link.md": {"symlink": "REVIEW_REQUEST.md"}})
FOREIGN_ID_BUNDLE = dict(PLAN_BUNDLE, **{SCOPED_BUNDLE + "/NOTES.md": "bundle_id: " + C64 + "\n"})


# ------------------------------------------------------------------ the case writers
def add(fam, label, args, files, repo=LIGHT_REPO, chmod=None, kwargs=None):
    cid = "p5d-%s-%s" % (fam, label)
    assert cid not in seen, cid
    seen.add(cid)
    cases.append((cid, fam, args, dict(kwargs or {}), label, files, repo, chmod))


class S:
    """One scenario: the work item, the feedback (at `fb_at`), the bundle files, more tree, chmod."""

    def __init__(self, it, fb=None, fb_at=SCOPED_FB, bundle_files=None, tree=None, chmod=None, wid=WID,
                 state_file=True):
        self.it, self.chmod, self.wid = it, chmod, wid
        files = dict(bundle_files or {})
        if fb is not None:
            files[fb_at] = fb
        files.update(tree or {})
        self.state = state_of(it, wid)
        if state_file:
            files.setdefault(STATE_PATH, dumps(self.state))
        self.files = files


def dec(label, s):
    add("decide", label, [".", s.state, s.wid], s.files, chmod=s.chmod)


def steps(label, s, st, fam="steps"):
    add(fam, label, [".", s.state, s.wid, st], s.files, chmod=s.chmod)


def st(row, call, stage=None):
    step = {"row": row, "call": call}
    if stage is not None:
        step["stage"] = stage
    return step


PLAN_STEPS = [st("16a", "B", "plan"), st("16a", "predicate"), st("17", "plan_fb"), st("17", "accepts", "plan"),
              st("20", "applied_revise", "plan")] + [st(r, "predicate") for r in ("17", "18", "19", "20", "20a", "21")]
IMPL_STEPS = [st("30a", "B", "implementation"), st("30a", "predicate"), st("31", "impl_fb"),
              st("31", "accepts", "implementation"), st("31", "pinned"), st("31", "applied_revise", "implementation")] + \
    [st(r, "predicate") for r in ("31", "31a", "32")]
APPLY_STEPS = [st("35a", "fb"), st("35a", "predicate"), st("36", "predicate")]


# ================================================================== the plan rows (16a-21, "1")
def plan_s(fb, bundle_files=PLAN_BUNDLE, it_kw=None, **kw):
    return S(item(PLAN_PHASE, "1", **(it_kw or {})), fb, bundle_files=bundle_files, **kw)


def plan_case(label, s, with_steps=True, with_decide=True):
    if with_decide:
        dec("plan-" + label, s)
    if with_steps:
        steps("plan-" + label, s, PLAN_STEPS)


STATUSES = [("block", "BLOCK"), ("revise", "REVISE"), ("approve", "APPROVE"), ("absent", None)]
# the verdict's binding to B: (label, rbid, rbase, wi)
BINDINGS = [
    ("current", "@B", BASE, WID),
    ("stale-bid", F64, BASE, WID),
    ("stale-base", "@B", OTHER_BASE, WID),
    ("absent-bid", None, BASE, WID),
    ("absent-base", "@B", None, WID),
    ("absent-wi", "@B", BASE, None),
    ("nonmember-wi", "@B", BASE, "other"),
]


def bind(b, bid):
    _, rbid, rbase, wi = b
    return dict(rbid=bid if rbid == "@B" else rbid, rbase=rbase, wi=wi)


# the grid: every status x every binding, with the plan gate reachable (a legacy manifest) and, for
# the two statuses the gate rows read, unreachable (a stale `generation_head`)
for sl, status in STATUSES:
    for b in BINDINGS:
        plan_case("grid-%s-%s" % (sl, b[0]), plan_s(verdict(status, **bind(b, PB))))
        if status in ("APPROVE", "REVISE"):
            plan_case("grid-gen-%s-%s" % (sl, b[0]),
                      plan_s(verdict(status, **bind(b, PBG)), bundle_files=PLAN_BUNDLE_STALE_GEN))
plan_case("absent-fb", plan_s(None))
plan_case("absent-fb-gen", plan_s(None, bundle_files=PLAN_BUNDLE_STALE_GEN))
# the bundle (row 16a and B)
plan_case("absent-bundle", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE)))
plan_case("absent-bundle-nofb", plan_s(None, bundle_files={}))
plan_case("absent-bundle-manifest", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE), bundle_files=NO_MANIFEST))
plan_case("edge-bundle-symlink", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE), bundle_files=SYMLINK_BUNDLE))
plan_case("edge-bundle-foreign-id", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE), bundle_files=FOREIGN_ID_BUNDLE))
plan_case("edge-bundle-flat-only", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE),
                                         bundle_files=bundle(where=FLAT_BUNDLE)[0]))
plan_case("absent-bundle-base-absent", plan_s(None, bundle_files={}, it_kw={"base": "@absent"}), with_steps=True)
plan_case("absent-bundle-base-int", plan_s(None, bundle_files={}, it_kw={"base": 7}))
# the item's base_commit (the acceptance call subscripts it)
for lab, base in (("absent", "@absent"), ("wrong-int", 7), ("falsy-null", None), ("near-upper", BASE.upper()),
                  ("near-short", BASE[:-1]), ("near-long", BASE + "0")):
    plan_case("base-%s" % lab, plan_s(verdict("APPROVE", rbid=PB, rbase=BASE), it_kw={"base": base}))
    plan_case("base-%s-revise" % lab, plan_s(verdict("REVISE", rbid=PB, rbase=F64[:40]), it_kw={"base": base}),
              with_steps=False)
# value-level near misses of the verdict's fields
for lab, text in (
    ("near-status-lower", verdict("approve", rbid=PB, rbase=BASE)),
    ("near-status-suffix", verdict("APPROVED", rbid=PB, rbase=BASE)),
    ("near-status-bold", verdict(None, rbid=PB, rbase=BASE, extra="**Status:** APPROVE\n")),
    ("near-bid-upper", verdict("APPROVE", rbid=PB.upper(), rbase=BASE)),
    ("near-bid-short", verdict("APPROVE", rbid=PB[:-1], rbase=BASE)),
    ("near-base-upper", verdict("APPROVE", rbid=PB, rbase=BASE.upper())),
    ("near-wi-upper", verdict("APPROVE", rbid=PB, rbase=BASE, wi="WI")),
    ("near-wi-prefix", verdict("APPROVE", rbid=PB, rbase=BASE, wi="w")),
    ("near-wi-suffix", verdict("APPROVE", rbid=PB, rbase=BASE, wi="wi2")),
    ("near-revise-lower", verdict("revise", rbid=F64, rbase=BASE)),
    ("near-block-lower", verdict("block", rbid=PB, rbase=BASE)),
    ("edge-two-status-lines", verdict("APPROVE", rbid=PB, rbase=BASE, extra="Status: BLOCK\n")),
    ("edge-crlf", verdict("APPROVE", rbid=PB, rbase=BASE).replace("\n", "\r\n")),
    ("edge-empty", ""),
    ("edge-revise-content-id-only", verdict("REVISE", rcid=C64)),
):
    plan_case(lab, plan_s(text))
# the feedback file
plan_case("wrong-layout-flat", S(item(PLAN_PHASE, "1", layout="flat"), verdict("APPROVE", rbid=PB, rbase=BASE),
                                 fb_at=FLAT_FB, bundle_files=PLAN_BUNDLE))
plan_case("edge-fb-legacy-scoped", S(item(PLAN_PHASE, "1", layout=None), verdict("APPROVE", rbid=PB, rbase=BASE),
                                     bundle_files=PLAN_BUNDLE))
plan_case("edge-fb-legacy-flat", S(item(PLAN_PHASE, "1", layout=None), verdict("APPROVE", rbid=PB, rbase=BASE),
                                   fb_at=FLAT_FB, bundle_files=bundle(where=FLAT_BUNDLE)[0]))
plan_case("edge-fb-flat-only-scoped-layout", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE), fb_at=FLAT_FB))
plan_case("edge-fb-directory", plan_s({"dir": True}))
plan_case("edge-fb-not-utf8", plan_s(b"Status: APPROVE\n\xff\n"))
plan_case("edge-fb-unreadable", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE), chmod={SCOPED_FB: "0o000"}))
plan_case("edge-fb-symlink", plan_s({"symlink": "real.md"},
                                    tree={".ai-review/%s/feedback/real.md" % WID: verdict("APPROVE", rbid=PB, rbase=BASE)}))
# the gate: the bundle current but the HEAD moved (an applied REVISE and a reachable gate is row 20)
plan_case("gate-applied-revise-gen", plan_s(verdict("REVISE", rbid=F64, rbase=BASE), bundle_files=PLAN_BUNDLE_STALE_GEN))
plan_case("gate-applied-revise-other-base", plan_s(verdict("REVISE", rbid=PB, rbase=OTHER_BASE)))


# ================================================================== the implementation rows (30a-32)
def impl_s(gv, fb, bundle_files=IMPL_BUNDLE, it_kw=None, **kw):
    return S(item(IMPL_PHASE, gv, **(it_kw or {})), fb, bundle_files=bundle_files, **kw)


def impl_case(label, make, versions=("1", "2.1"), with_steps=True):
    for gv in versions:
        dec("impl-%s-v%s" % (label, gv.replace(".", "")), make(gv))
    if with_steps:
        steps("impl-" + label, make("1"), IMPL_STEPS)


PINS = [
    ("absent", "@absent"),
    ("falsy-null", None),
    ("falsy-empty", []),
    ("member", [{"bundle_id": "@B"}]),
    ("nonmember", [{"bundle_id": F64}]),
    ("order-second", [{"bundle_id": F64}, {"bundle_id": "@B"}]),
]


def pins_of(pins, bid):
    if not isinstance(pins, list):
        return pins
    return [{k: (bid if v == "@B" else v) for k, v in p.items()} if isinstance(p, dict) else p for p in pins]


for sl, status in STATUSES:
    for b in BINDINGS[:3] + BINDINGS[6:]:
        for pl, pins in PINS[:1] + PINS[3:5]:
            def make(gv, status=status, b=b, pins=pins):
                return impl_s(gv, verdict(status, **bind(b, IB)),
                              it_kw={"technical_review_block_pins": pins_of(pins, IB)})
            impl_case("grid-%s-%s-pins-%s" % (sl, b[0], pl), make)
for pl, pins in PINS + [
    ("near-upper", [{"bundle_id": IB.upper()}]),
    ("near-short", [{"bundle_id": IB[:-1]}]),
    ("wrong-int-id", [{"bundle_id": 7}]),
    ("falsy-null-id", [{"bundle_id": None}]),
    ("absent-id", [{"other": IB}]),
    ("wrong-str-pin", ["junk"]),
    ("order-member-then-junk", [{"bundle_id": "@B"}, "junk"]),
    ("order-junk-then-member", ["junk", {"bundle_id": "@B"}]),
    ("wrong-dict", {"bundle_id": "@B"}),
    ("wrong-int", 1),
    ("wrong-str", "x"),
]:
    for fl, fb in (("nofb", None), ("current-revise", verdict("REVISE", rbid=IB, rbase=BASE)),
                   ("stale-approve", verdict("APPROVE", rbid=F64, rbase=BASE))):
        def make(gv, pins=pins, fb=fb):
            return impl_s(gv, fb, it_kw={"technical_review_block_pins": pins_of(pins, IB)})
        impl_case("pins-%s-%s" % (pl, fl), make, versions=("2.1",), with_steps=(fl == "nofb"))
impl_case("absent-bundle", lambda gv: impl_s(gv, verdict("BLOCK", rbid=IB, rbase=BASE), bundle_files={}))
impl_case("absent-bundle-post-fix", lambda gv: impl_s(gv, None, bundle_files={}, it_kw={"implementation_revision": 2}))
impl_case("edge-bundle-revision-true", lambda gv: impl_s(gv, None, bundle_files={}, it_kw={"implementation_revision": True}),
          with_steps=False)
impl_case("absent-bundle-manifest", lambda gv: impl_s(gv, None, bundle_files=NO_MANIFEST))
impl_case("edge-bundle-symlink", lambda gv: impl_s(gv, None, bundle_files=dict(
    IMPL_BUNDLE, **{SCOPED_BUNDLE + "/l": {"symlink": "REVIEW_REQUEST.md"}})))
impl_case("edge-bundle-flat", lambda gv: impl_s(gv, verdict("BLOCK", rbid=bundle(where=FLAT_BUNDLE, stage="implementation")[1],
                                                            rbase=BASE),
                                               bundle_files=bundle(where=FLAT_BUNDLE, stage="implementation")[0]))
impl_case("base-absent", lambda gv: impl_s(gv, verdict("BLOCK", rbid=IB, rbase=BASE), it_kw={"base": "@absent"}))
impl_case("base-absent-nofb", lambda gv: impl_s(gv, None, it_kw={"base": "@absent"}))
impl_case("base-near-upper", lambda gv: impl_s(gv, verdict("REVISE", rbid=IB, rbase=BASE), it_kw={"base": BASE.upper()}))
impl_case("edge-fb-directory", lambda gv: impl_s(gv, {"dir": True}))
FLAT_IMPL, FIB = bundle(where=FLAT_BUNDLE, stage="implementation")
impl_case("edge-fb-legacy-flat", lambda gv: S(item(IMPL_PHASE, gv, layout=None), verdict("BLOCK", rbid=FIB, rbase=BASE),
                                             fb_at=FLAT_FB, bundle_files=FLAT_IMPL))
impl_case("near-wi-upper", lambda gv: impl_s(gv, verdict("BLOCK", rbid=IB, rbase=BASE, wi="WI")))
impl_case("near-bid-upper", lambda gv: impl_s(gv, verdict("BLOCK", rbid=IB.upper(), rbase=BASE)))


# ================================================================== APPLYING_REVIEW_FEEDBACK (35a, 36)
APPLY_BUNDLE, AB = bundle(stage="implementation", rcid=C64)
CONTENT = ("2.2",)


def apply_s(gv, fb, bundle_files=APPLY_BUNDLE, it_kw=None, **kw):
    return S(item(APPLY_PHASE, gv, **(it_kw or {})), fb, bundle_files=bundle_files, **kw)


def apply_case(label, make, versions=("1", "2.1", "2.2"), with_steps=True):
    for gv in versions:
        dec("apply-%s-v%s" % (label, gv.replace(".", "")), make(gv))
    if with_steps:
        steps("apply-" + label, make(versions[-1]), APPLY_STEPS)


apply_case("absent-fb", lambda gv: apply_s(gv, None))
apply_case("nonmember-wi", lambda gv: apply_s(gv, verdict(rbid=AB, rbase=BASE, wi="other")))
apply_case("near-wi-upper", lambda gv: apply_s(gv, verdict(rbid=AB, rbase=BASE, wi="WI")))
apply_case("edge-fb-quote-wi", lambda gv: apply_s(gv, verdict(rbid=AB, rbase=BASE, wi="o'x")))
apply_case("wrong-layout-flat", lambda gv: S(item(APPLY_PHASE, gv, layout="flat"), None))
FLAT_APPLY, FAB = bundle(where=FLAT_BUNDLE, stage="implementation", rcid=C64)
apply_case("edge-fb-legacy-flat", lambda gv: S(item(APPLY_PHASE, gv, layout=None), verdict(rbid=FAB, rbase=BASE),
                                              fb_at=FLAT_FB, bundle_files=FLAT_APPLY))
apply_case("edge-fb-legacy-flat-content", lambda gv: S(item(APPLY_PHASE, gv, layout=None), verdict(rcid=C64, wi=None),
                                                      fb_at=FLAT_FB, bundle_files=FLAT_APPLY), CONTENT)
apply_case("edge-fb-directory", lambda gv: apply_s(gv, {"dir": True}), with_steps=False)
# the bundle binding (every gv): bound, each refusal
apply_case("bundle-bound", lambda gv: apply_s(gv, verdict(rbid=AB, rbase=BASE)))
apply_case("bundle-stale-bid", lambda gv: apply_s(gv, verdict(rbid=F64, rbase=BASE)))
apply_case("bundle-stale-base", lambda gv: apply_s(gv, verdict(rbid=AB, rbase=OTHER_BASE)))
apply_case("bundle-absent-bid", lambda gv: apply_s(gv, verdict(rbase=BASE)))
apply_case("bundle-absent-wi", lambda gv: apply_s(gv, verdict(rbid=AB, rbase=BASE, wi=None)))
apply_case("bundle-absent-bundle", lambda gv: apply_s(gv, verdict(rbid=AB, rbase=BASE), bundle_files={}))
apply_case("bundle-absent-manifest", lambda gv: apply_s(gv, verdict(rbid=AB, rbase=BASE), bundle_files=NO_MANIFEST))
apply_case("bundle-symlink", lambda gv: apply_s(gv, verdict(rbid=AB, rbase=BASE), bundle_files=dict(
    APPLY_BUNDLE, **{SCOPED_BUNDLE + "/l": {"symlink": "REVIEW_REQUEST.md"}})))
apply_case("bundle-base-absent", lambda gv: apply_s(gv, verdict(rbid=AB, rbase=BASE), it_kw={"base": "@absent"}))
apply_case("status-block", lambda gv: apply_s(gv, verdict("BLOCK", rbid=AB, rbase=BASE)))
apply_case("status-approve", lambda gv: apply_s(gv, verdict("APPROVE", rbid=AB, rbase=BASE)))
# the content binding ("2.2"): bound, the advisory, each refusal
apply_case("content-bound", lambda gv: apply_s(gv, verdict(rcid=C64, wi=None)), CONTENT)
apply_case("content-advisory-bid", lambda gv: apply_s(gv, verdict(rcid=C64, rbid=F64, rbase=BASE)), CONTENT)
apply_case("content-nonmember-rcid", lambda gv: apply_s(gv, verdict(rcid=F64)), CONTENT)
apply_case("content-nonmember-wi", lambda gv: apply_s(gv, verdict(rcid=C64, wi="other")), CONTENT)
apply_case("content-manifest-other-base", lambda gv: apply_s(gv, verdict(rcid=C64), bundle_files=bundle(
    stage="implementation", base=OTHER_BASE)[0]), CONTENT)
apply_case("content-manifest-plan-stage", lambda gv: apply_s(gv, verdict(rcid=C64), bundle_files=bundle(
    stage="plan")[0]), CONTENT)
apply_case("content-manifest-stale-bid", lambda gv: apply_s(gv, verdict(rcid=C64), bundle_files=bundle(
    stage="implementation", bid=F64)[0]), CONTENT)
apply_case("content-absent-bundle", lambda gv: apply_s(gv, verdict(rcid=C64), bundle_files={
    SCOPED_BUNDLE + "/MANIFEST.md": "work_item_id: wi\n", SCOPED_BUNDLE + "/X": "x\n"}), CONTENT)


# ================================================================== memo and declared classes
def memo(label, s, st_list):
    steps(label, s, st_list, fam="memo")


memo("order-17-before-16a-absent-bundle", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE), bundle_files={}),
     [st("17", "predicate"), st("16a", "predicate"), st("17", "plan_fb")])
memo("order-31-before-30a-absent-bundle", impl_s("1", verdict("BLOCK", rbid=IB, rbase=BASE), bundle_files={}),
     [st("31", "predicate"), st("31", "pinned"), st("30a", "predicate")])
memo("order-16a-symlink-then-17", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE), bundle_files=SYMLINK_BUNDLE),
     [st("16a", "predicate"), st("17", "predicate")])
memo("edge-stage-keys-flat-bundle", impl_s("1", None, bundle_files=bundle(where=FLAT_BUNDLE, stage="implementation")[0]),
     [st("17", "B", "plan"), st("31", "B", "implementation"), st("17", "B", "plan"), st("16a", "predicate"),
      st("30a", "predicate")])
memo("edge-stage-keys-scoped", plan_s(None), [st("17", "B", "plan"), st("17", "B", "implementation"),
                                              st("17", "B", "other")])
memo("near-stage-flat-bundle", impl_s("1", None, bundle_files=bundle(where=FLAT_BUNDLE, stage="implementation")[0]),
     [st("16a", "B", "plan"), st("16a", "B", "Plan"), st("16a", "B", "plan "), st("16a", "B", "pla"),
      st("30a", "B", "implementation"), st("30a", "B", "")])
memo("edge-undeclared-accepts-16a", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE)),
     [st("16a", "accepts", "plan"), st("16a", "B", "plan"), st("21", "B", "plan")])
memo("edge-undeclared-pinned-17", impl_s("1", verdict("BLOCK", rbid=IB, rbase=BASE)),
     [st("17", "pinned"), st("18", "B", "implementation"), st("32", "pinned")])
memo("edge-undeclared-gate-18", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE)),
     [st("18", "predicate"), st("19", "predicate"), st("20a", "predicate")])
memo("edge-20a-reachable-gate", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE)), [st("20a", "predicate")])
memo("edge-20a-reachable-gate-revise", plan_s(verdict("REVISE", rbid=F64, rbase=BASE)), [st("20a", "predicate")])
memo("edge-35a-undeclared-binding-31", apply_s("2.2", verdict(rbid=AB, rbase=BASE)),
     [st("31", "predicate"), st("35a", "predicate"), st("36", "predicate")])
memo("edge-accepts-stale-memo", plan_s(verdict("APPROVE", rbid=F64, rbase=BASE)),
     [st("17", "accepts", "plan"), st("17", "accepts", "implementation"), st("18", "plan_fb")])
memo("edge-null-row", plan_s(None), [st(None, "fb")])
memo("edge-applied-revise-impl-stage", impl_s("1", verdict("REVISE", rbid=F64, rbase=BASE)),
     [st("31", "applied_revise", "implementation"), st("31", "applied_revise", "plan")])


# ================================================================== evaluate and CLI
for label, s in (("plan-19", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE))),
                 ("plan-20a", plan_s(verdict("APPROVE", rbid=PBG, rbase=BASE), bundle_files=PLAN_BUNDLE_STALE_GEN)),
                 ("plan-16a", plan_s(None, bundle_files={})),
                 ("impl-31a", impl_s("2.1", None, it_kw={"technical_review_block_pins": [{"bundle_id": IB}]})),
                 ("impl-32", impl_s("1", verdict("REVISE", rbid=IB, rbase=BASE))),
                 ("apply-35a", apply_s("2.2", verdict(rcid=F64))),
                 ("apply-36", apply_s("1", verdict(rbid=AB, rbase=BASE)))):
    add("evaluate", label, [".", s.state, WID], s.files)


def e2e(name, s, argv=("next-action",), internal=False):
    CLI.append(("p5d-e2e-" + name, list(argv), s, internal))


e2e("plan-21", plan_s(None))
e2e("plan-19", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE)))
e2e("plan-20", plan_s(verdict("REVISE", rbid=F64, rbase=BASE)))
e2e("plan-20a", plan_s(verdict("APPROVE", rbid=PBG, rbase=BASE), bundle_files=PLAN_BUNDLE_STALE_GEN))
e2e("impl-31", impl_s("1", verdict("BLOCK", rbid=IB, rbase=BASE)))
e2e("impl-30a", impl_s("2.1", None, bundle_files={}))
e2e("apply-35a", apply_s("2.2", verdict(rcid=F64)))
e2e("apply-36", apply_s("2.2", verdict(rcid=C64, wi=None)))
e2e("plan-fb-directory-internal", plan_s({"dir": True}), internal=True)


# ================================================================== writing
def write_tree(d, files, repo):
    repo = copy.deepcopy(repo)
    for rel, content in files.items():
        put(d / "input", rel, content)
    if not files:
        (d / "input").mkdir(parents=True, exist_ok=True)
        (d / "input" / ".keep").write_text("")
    return repo


def write(out):
    out.mkdir(parents=True, exist_ok=True)
    for cid, fam, args, kwargs, desc, files, repo, chmod in cases:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        py, rs = FUNCS[fam]
        case = {
            "id": cid, "kind": "function", "description": desc,
            "function": {"python": py, "rust_op": rs, "rust_shim": SHIM},
            "args": args, "kwargs": kwargs, "env": {}, "normalize": [], "cwd_tree": True,
        }
        case["repo"] = write_tree(d, files, repo)
        if chmod:
            case["chmod"] = chmod
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    script = "{WF}/scripts/workflow_protocol.py"
    for cid, argv, s, internal in CLI:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        python = ["{PYTHON}", "-c", P8.RUNNER, script] if internal else ["{PYTHON}", script]
        case = {
            "id": cid, "kind": "cli", "description": cid[len("p5d-e2e-"):],
            "argv": {"python": python + argv, "rust": ["{RUST_TARGET}/workflow-core-protocol-cli"] + argv},
            "cwd_tree": True, "env": {},
            "normalize": [{"name": "workflow-release", "where": "stdout:$.workflow_release"}],
        }
        if internal:
            case["normalize"].append({"name": "tmp-paths", "where": "stdout:$.error.message"})
            case["normalize"].append({"name": "py-runtime-exception", "where": "stderr"})
            case["runtime_exception_note"] = P8.NOTE
        case["repo"] = write_tree(d, s.files, LIGHT_REPO)
        if s.chmod:
            case["chmod"] = s.chmod
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def drop_boundary(out):
    """Remove the recorded `decide` cases Python decides at a row of `DROP_ROWS`."""
    dropped = []
    for d in sorted(out.glob("p5d-decide-*")):
        stdout = (d / "expected" / "stdout").read_text("utf-8")
        body = stdout.split("\n", 1)[1] if stdout.startswith("#") else stdout
        try:
            row = json.loads(body).get("row")
        except (ValueError, AttributeError):
            row = None
        if row in DROP_ROWS:
            shutil.rmtree(d)
            dropped.append(d.name)
    print("dropped", len(dropped))


if __name__ == "__main__" and sys.argv[3:] == ["--drop-boundary"]:
    drop_boundary(OUT)
elif __name__ == "__main__":
    write(OUT)
    by = {}
    for c in cases:
        by[c[1]] = by.get(c[1], 0) + 1
    by["e2e"] = len(CLI)
    print(len(cases) + len(CLI), by)
