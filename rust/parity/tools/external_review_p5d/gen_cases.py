#!/usr/bin/env python3
"""Write the `p5d-*` cases of step 6's slice P5d into OUTDIR (`case.json` and `input/`); `parity.py
record OUTDIR` writes `expected/`. The slice: rows 16a, 17, 18, 19, 20, 20a, 21 (`"1"`,
`AWAITING_EXTERNAL_PLAN_REVIEW`), 30a, 31, 31a, 32, 33, 34, 35 (`"1"`/`"2.1"`,
`AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW`), 35a, 36 (`APPLYING_REVIEW_FEEDBACK`, every `gv`),
`_Context.B`, `_Context.bundle_binding_accepts` and the `_v1_*` helpers; rows 33, 34 and 35 read
slice P5e's `technical_gate`. Deterministic: the only values computed from the checkout are the
fixture commits' SHAs (the harness's own `build_repo`, fixed dates) and the `compute_bundle_id` and
`review_content_id` of each synthetic bundle.

Families (function cases through `py_call`, `repo_root` ".", no clock is read):
- `decide`: `decide(".", state, "wi")` through `p5d_decide` (the state as the argument and as the
  state file the layout resolvers and the plan gate read), at every `(phase, gv)` pair the rows
  cover. The light fixture (one commit) has no artifact declarations, so the technical gate of rows
  33-35 refuses there (`condition_refused`); the `tg-*` scenarios are built on `fixture_v1.py` (slice
  P5e's helpers: the plan-stage files, the implementation commit, the generation record and a
  bundle), where the gate is reachable and each of its causes can be made;
- `op`: `op_next_action` through P5a's `p5a_op_next_action` (root `.`, the state read from the
  file: the operation the CLI runs);
- `steps`: one `_Context` over `B`, `bundle_binding_accepts`, the `_v1_*` helpers, `technical_gate`
  and each row's predicate in turn (`p5d_row_steps`), past the first match, with `reached` and the
  memo; the `wrong-domain-*` cases are the shim's domain;
- `memo`: `steps` in orders the catalogue never runs (a later row first, an undeclared call, the
  two stages' keys), for the memo and the declared classes;
- `evaluate`: `evaluate_catalogue` with the `(row, function)` calls reached;
- `e2e-*`: CLI cases (`next-action` through the script and the Rust binary);
- `*-divergence` (`decide`, `op`, `e2e`): the registered divergences of the files rows 16a to 36 are
  the first of `next-action` to read at their phases (the state file on disk, the artifact
  declarations and the committed state blobs the technical gate reads): a float, deep nesting, a
  lone surrogate. Each names its `defects.toml` entry; `parity.py record-rust` writes its
  `expected-rust/`.

A case given an `expect` is checked against the frozen Python when it is generated (the row and
code it answers, `refused:<row>` or `raise:<Class>`; `check` a property of the decision), so a rule
that stops reaching its row fails the generation.

Labels keep value tokens (`member`, `nonmember`, `near`, `falsy`, `wrong`, `edge`, `absent`,
`order`, `flat`, `lowercase`, `uppercase`, `crlf`, `cr`, `bom`, `empty`, `int`, `null`) for the
trim; the `grid-*`, `tg-*`, `state-file-*`, `artifacts-*` and `committed-state-*` families are kept
whole.

Usage: gen_cases.py WT OUTDIR"""
import argparse
import copy
import json
import os
import pathlib
import shutil
import sys
import tempfile
import types

WT = pathlib.Path(sys.argv[1]).resolve()
sys.path.append(str(WT / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
OUT = pathlib.Path(sys.argv[2])
HERE = pathlib.Path(__file__).resolve().parent
sys.path[:0] = [str(frozen_scripts()), str(WT / "rust/parity"), str(HERE), str(HERE.parent / "protocol_p5e")]
sys.dont_write_bytecode = True
import workflow_fingerprint as fp  # noqa: E402
import workflow_state as ws  # noqa: E402
import workflow_test_harness as h  # noqa: E402
import parity  # noqa: E402
import workflow_protocol as protocol  # noqa: E402
import fixture as F  # noqa: E402  (slice P5e's fixture helpers)
import fixture_v1 as V  # noqa: E402

sys.path.insert(0, str(WT / "rust/parity/tools/protocol_p8"))
import finalize as P8  # noqa: E402  (the internal-error runner and its note)

SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
W = "parity_wrappers."
FUNCS = {
    "decide": (W + "p5d_decide", "protocol.p5d_decide"),
    "steps": (W + "p5d_row_steps", "protocol.p5d_row_steps"),
    "memo": (W + "p5d_row_steps", "protocol.p5d_row_steps"),
    "evaluate": (W + "p5d_evaluate_catalogue", "protocol.p5d_evaluate_catalogue"),
    "op": (W + "p5a_op_next_action", "protocol.op_next_action"),
}
STATE_PATH = ws.DEFAULT_STATE_PATH.as_posix()
WID = "wi"
C64, F64 = "c" * 64, "f" * 64
OTHER_BASE = "e" * 40
PLAN_PHASE = "AWAITING_EXTERNAL_PLAN_REVIEW"
IMPL_PHASE = "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"
APPLY_PHASE = "APPLYING_REVIEW_FEEDBACK"
cases = []
CLI = []
seen = set()
DEFECT = {}  # case id -> the defects.toml divergence it pins
WRONG = []  # (case id, what Python answers, what the case expects)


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
def py_outcome(fam, args, files, repo, chmod):
    """What the frozen Python answers for a `decide` or `op` case, run in a tree built as the harness
    builds the case: `<row>:<code>` (`refused:<row>` for `condition_refused`), `protocol:<code>` or
    `raise:<Class>`; and the decision (None when there is none)."""
    tmp, cwd, _head = build(repo, files)
    saved, start = dict(os.environ), os.getcwd()
    try:
        for rel, mode in (chmod or {}).items():
            os.chmod(cwd / rel, int(mode, 8))
        os.environ.clear()
        os.environ.update(F.hermetic(tmp))
        os.chdir(cwd)
        F.gp.clear_caches()
        if fam == "decide":
            d = protocol.decide(pathlib.Path("."), args[1], args[2])
        else:
            d = protocol.op_next_action(pathlib.Path("."), argparse.Namespace(work_item=None, expect_state_identity=None))
    except protocol.ProtocolError as exc:
        return "protocol:" + exc.code, None
    except Exception as exc:  # noqa: BLE001
        return "raise:" + type(exc).__name__, None
    finally:
        os.chdir(start)
        os.environ.clear()
        os.environ.update(saved)
        parity.restore_permissions(tmp)
        shutil.rmtree(tmp, ignore_errors=True)
    if d["reason"]["code"] == "condition_refused":
        return "refused:" + d["row"], d
    return "%s:%s" % (d["row"], d["reason"]["code"]), d


def add(fam, label, args, files, repo=LIGHT_REPO, chmod=None, kwargs=None, expect=None, check=None,
        defect=None):
    """A case; with `expect` (`<row>`, `<row>:<code>`, `refused:<row>`, `raise:<Class>`) and `check`
    (a property of the decision) it is first held to the frozen Python; `defect` names the register
    entry a divergence case pins."""
    cid = "p5d-%s-%s" % (fam, label)
    assert cid not in seen, cid
    seen.add(cid)
    if expect is not None or check is not None:
        got, decision = py_outcome(fam, args, files, repo, chmod)
        if expect is not None and got != expect and (":" in expect or got.split(":")[0] != expect):
            WRONG.append((cid, got, expect))
        elif check is not None and (decision is None or not check(decision)):
            WRONG.append((cid, "%s, without the property the case is for" % got, expect))
    if defect:
        DEFECT[cid] = defect
    cases.append((cid, fam, args, dict(kwargs or {}), label, files, repo, chmod))


class S:
    """One scenario: the work item, the feedback (at `fb_at`), the bundle files, more tree, chmod.
    `state_file` is True (the state beside the argument), False (no state file) or the file's text;
    `repo` a fixture spec (`tg-*`: `fixture_v1.ext_item`'s, whose state is the argument)."""

    def __init__(self, it, fb=None, fb_at=SCOPED_FB, bundle_files=None, tree=None, chmod=None, wid=WID,
                 state_file=True, repo=LIGHT_REPO, state=None):
        self.it, self.chmod, self.wid, self.repo = it, chmod, wid, repo
        files = dict(bundle_files or {})
        if fb is not None:
            files[fb_at] = fb
        files.update(tree or {})
        self.state = state if state is not None else state_of(it, wid)
        if state_file is True:
            files.setdefault(STATE_PATH, dumps(self.state))
        elif state_file:
            files[STATE_PATH] = state_file
        self.files = files


def dec(label, s, expect=None, check=None, defect=None):
    add("decide", label, [".", s.state, s.wid], s.files, s.repo, s.chmod, expect=expect, check=check,
        defect=defect)


def steps(label, s, st, fam="steps"):
    add(fam, label, [".", s.state, s.wid, st], s.files, s.repo, s.chmod)


def st(row, call, stage=None):
    step = {"row": row, "call": call}
    if stage is not None:
        step["stage"] = stage
    return step


PLAN_STEPS = [st("16a", "B", "plan"), st("16a", "predicate"), st("17", "plan_fb"), st("17", "accepts", "plan"),
              st("20", "applied_revise", "plan")] + [st(r, "predicate") for r in ("17", "18", "19", "20", "20a", "21")]
IMPL_STEPS = [st("30a", "B", "implementation"), st("30a", "predicate"), st("31", "impl_fb"),
              st("31", "accepts", "implementation"), st("31", "pinned"), st("31", "applied_revise", "implementation")] + \
    [st(r, "predicate") for r in ("31", "31a", "32", "33", "34")] + [st("35", "tgate"), st("35", "predicate")]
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



# ================================================================== value-level near misses (all three phases)
# the feedback's `Work item:` a prefix or an extension of the id, the feedback directory a regular
# file (ENOTDIR, not "no file"), the flat file alone under the scoped layout (no fallback), the
# feedback's encodings, and the item's `work_item_id` field differing from its state key in the
# argument, in the state file or in both (the rows and their remedies name the key)
def id_field_variants(make_item):
    """(label, item of the argument, the state file's text) for the item's field `other`."""
    good, bad = make_item(), make_item(work_item_id="other")
    return (("id-field-wrong-other-argument", bad, dumps(state_of(good))),
            ("id-field-wrong-other-file", good, dumps(state_of(bad))),
            ("id-field-wrong-other-both", bad, True))


for lab, text in (("near-wi-prefix", verdict("BLOCK", rbid=IB, rbase=BASE, wi="w")),
                  ("near-wi-extends", verdict("BLOCK", rbid=IB, rbase=BASE, wi="wi2")),
                  ("near-wi-uppercase", verdict("BLOCK", rbid=IB, rbase=BASE, wi="WI")),
                  ("near-status-lowercase", verdict("block", rbid=IB, rbase=BASE)),
                  ("edge-fb-crlf", verdict("BLOCK", rbid=IB, rbase=BASE).replace("\n", "\r\n")),
                  ("edge-fb-cr", verdict("BLOCK", rbid=IB, rbase=BASE).replace("\n", "\r")),
                  ("edge-fb-bom", "﻿" + verdict("BLOCK", rbid=IB, rbase=BASE)),
                  ("edge-fb-empty", "")):
    impl_case("vl-" + lab, lambda gv, text=text: impl_s(gv, text), with_steps=False)
for lab, text in (("near-wi-prefix", verdict(rbid=AB, rbase=BASE, wi="w")),
                  ("near-wi-extends", verdict(rbid=AB, rbase=BASE, wi="wi2")),
                  ("edge-fb-crlf", verdict(rbid=AB, rbase=BASE).replace("\n", "\r\n")),
                  ("edge-fb-cr", verdict(rbid=AB, rbase=BASE).replace("\n", "\r")),
                  ("edge-fb-bom", "﻿" + verdict(rbid=AB, rbase=BASE)),
                  ("edge-fb-empty", "")):
    apply_case("vl-" + lab, lambda gv, text=text: apply_s(gv, text), with_steps=False)
for lab, text in (("edge-fb-cr", verdict("APPROVE", rbid=PB, rbase=BASE).replace("\n", "\r")),
                  ("edge-fb-bom", "﻿" + verdict("APPROVE", rbid=PB, rbase=BASE)),
                  ("near-status-uppercase-approved", verdict("APPROVED", rbid=PB, rbase=BASE))):
    plan_case("vl-" + lab, plan_s(text), with_steps=False)
# a BOM before `Status:` on line 1: Python's status is `None` (the parser's `^Status:` does not match)
BOM1 = "\ufeffStatus: %s\n\nReviewed bundle ID: %s\nReviewed base commit: %s\nWork item: wi\n"
plan_case("vl-edge-fb-bom-status-line-1", plan_s(BOM1 % ("APPROVE", PB, BASE)), with_steps=False)
impl_case("vl-edge-fb-bom-status-line-1", lambda gv: impl_s(gv, BOM1 % ("BLOCK", IB, BASE)), with_steps=False)
apply_case("vl-edge-fb-bom-status-line-1", lambda gv: apply_s(gv, BOM1 % ("BLOCK", AB, BASE)), with_steps=False)
# ENOTDIR: `.ai-review/wi/feedback` is a regular file (Python's `NotADirectoryError`, an exception)
NOTDIR = {".ai-review/%s/feedback" % WID: "not a directory\n"}
plan_case("vl-wrong-fb-dir-is-a-file", plan_s(None, tree=NOTDIR), with_steps=False)
impl_case("vl-wrong-fb-dir-is-a-file", lambda gv: impl_s(gv, None, tree=NOTDIR), with_steps=False)
apply_case("vl-wrong-fb-dir-is-a-file", lambda gv: apply_s(gv, None, tree=NOTDIR), with_steps=False)
# the flat file alone under the scoped layout: no feedback (rows 21, 35, 35a)
impl_case("vl-flat-only-scoped-layout", lambda gv: impl_s(gv, verdict("BLOCK", rbid=IB, rbase=BASE), fb_at=FLAT_FB),
          with_steps=False)
apply_case("vl-flat-only-scoped-layout", lambda gv: apply_s(gv, verdict(rbid=AB, rbase=BASE), fb_at=FLAT_FB),
           with_steps=False)
# the item's field against its key, at the rows whose texts and remedies name the id
for lab, it, sf in id_field_variants(lambda **kw: item(PLAN_PHASE, "1", **kw)):
    plan_case("vl-%s-16a" % lab, S(it, None, bundle_files={}, state_file=sf), with_steps=False)
    plan_case("vl-%s-19" % lab, S(it, verdict("APPROVE", rbid=PB, rbase=BASE), bundle_files=PLAN_BUNDLE,
                                   state_file=sf), with_steps=False)
for gv in ("1", "2.1"):
    for lab, it, sf in id_field_variants(lambda **kw: item(IMPL_PHASE, gv, **kw)):
        dec("impl-vl-%s-30a-v%s" % (lab, gv.replace(".", "")), S(it, None, bundle_files={}, state_file=sf))
        dec("impl-vl-%s-31-v%s" % (lab, gv.replace(".", "")), S(it, verdict("BLOCK", rbid=IB, rbase=BASE),
                                                                 bundle_files=IMPL_BUNDLE, state_file=sf))
for gv in ("1", "2.1", "2.2"):
    for lab, it, sf in id_field_variants(lambda **kw: item(APPLY_PHASE, gv, **kw)):
        tag = gv.replace(".", "")
        dec("apply-vl-%s-missing-v%s" % (lab, tag), S(it, None, bundle_files=APPLY_BUNDLE, state_file=sf))
        dec("apply-vl-%s-nonmember-wi-v%s" % (lab, tag), S(it, verdict(rbid=AB, rbase=BASE, wi="other"),
                                                         bundle_files=APPLY_BUNDLE, state_file=sf))
        dec("apply-vl-%s-bundle-v%s" % (lab, tag), S(it, verdict(rbid=AB, rbase=BASE), bundle_files={},
                                                    state_file=sf))
        dec("apply-vl-%s-bound-v%s" % (lab, tag), S(it, verdict(rbid=AB, rbase=BASE), bundle_files=APPLY_BUNDLE,
                                                   state_file=sf))
    if gv == "2.2":
        for lab, it, sf in id_field_variants(lambda **kw: item(APPLY_PHASE, gv, **kw)):
            dec("apply-vl-%s-content-v22" % lab, S(it, verdict(rcid=C64, wi=None), bundle_files=APPLY_BUNDLE,
                                                   state_file=sf))


# ================================================================== the technical gate (rows 33-35, `tg-*`)
# `fixture_v1.ext_item`: a `"1"`/`"2.1"` item at AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW with its
# first implementation bundle, the generation record committed, the artifact declarations protecting
# `impl.txt`. `.ai-review/` is not ignored (the seed's `.gitignore` names `__pycache__/` only), so the
# recorded snapshots are tracked files. Each scenario's mutation writes the verdict.
DECL_PATH = "docs/ai-workflow/registry/%s-artifacts.json" % WID


def unignore(files):
    """The seed without `.ai-review/` in its `.gitignore`: the bundle and the feedback are untracked
    files the recorded snapshots keep, and both stages of the declarations exclude the prefix (as an
    installation's `.gitignore` would keep them out of the dirty-path checks)."""
    files = dict(files)
    files[".gitignore"] = "__pycache__/\n"
    decl = json.loads(files[DECL_PATH])
    for stage in ("plan_stage", "implementation_stage"):
        decl[stage]["excluded_prefixes"][".ai-review/"] = "review bundles and feedback"
    files[DECL_PATH] = json.dumps(decl) + "\n"
    return files


def fb_write(status, bundle="B", base="base", wi=WID, extra=""):
    def m(root, state, ids):
        F.write(root, F.FB, F.verdict(status, bundle=ids["B"] if bundle == "B" else bundle,
                                      base=ids["base"] if base == "base" else base, work_item=wi) + extra)
    return m


def then(*ms):
    def m(root, state, ids):
        changed = None
        for one in ms:
            new = one(root, state if changed is None else changed, ids)
            if new is not None:
                changed = new
                F.write(root, F.STATE, F.dumps(new))
        return changed
    return m


def write_file(rel, text):
    def m(root, state, ids):
        F.write(root, rel, text)
    return m


def commit_other(root, state, ids):
    F.write(root, "other.txt", "x\n")
    F.commit(root, ids, "other", "other.txt")


def set_field(name, value):
    def m(root, state, ids):
        state = copy.deepcopy(state)
        w = state["work_items"][WID]
        w[name] = value(ids) if callable(value) else value
        return state
    return m


def remove_path(rel):
    def m(root, state, ids):
        (root / rel).unlink()
    return m


def adopt(require):
    """An adopted policy (committed, then adopted) before the implementation commit, as slice P5e's
    `adopt`: `require: []` lowers the technical gate."""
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


def pin_bundle(root, state, ids):
    return ws.record_technical_review_block_pin(state, WID, bundle_id=ids["B"], review_content_id=ids["I"], now="t-pin")


def tg(gv, mutate=None, policy="human", pre=None):
    """The scenario of a `tg-*` case: the fixture's tree (the state file an unstaged change) and its
    state as the argument."""
    spec, state, ids = V.ext_item(gv, policy=policy, pre=pre, mutate=mutate, seed_edit=unignore)
    return S(None, repo=spec, state=state, state_file=False), ids


TG = []  # (label, gv, scenario, expect, check)


def tg_case(label, gv, mutate=None, expect=None, check=None, **kw):
    s, _ids = tg(gv, mutate, **kw)
    dec("tg-%s-v%s" % (label, gv.replace(".", "")), s, expect=expect, check=check)
    return s


def alts(*ids):
    return lambda d: [a["id"] for a in d["alternatives"]] == list(ids)


def no_policy(d):
    return d.get("policy") is None


for gv in ("1", "2.1"):
    tg_case("approve-current", gv, fb_write("APPROVE"), "33:approval_gate_reachable", check=no_policy)
    tg_case("approve-dirty", gv, then(fb_write("APPROVE"), write_file(F.IMPL, "dirty\n")),
            "34:protected_path_dirty", check=alts("implementation.recover_provenance"))
    tg_case("approve-head-moved", gv, then(fb_write("APPROVE"), commit_other), "34:bundle_generation_mismatch",
            check=alts("implementation.recover_provenance"))
    tg_case("approve-provenance-stale", gv, then(fb_write("APPROVE"),
                                                  set_field("reviewed_implementation_head", lambda ids: ids["base"])),
            "34:implementation_provenance_stale", check=alts("implementation.recover_provenance"))
    tg_case("revise-applied", gv, fb_write("REVISE", bundle=F64), "35:awaiting_external_review",
            check=alts("implementation.review.local", "implementation.approve"))
    tg_case("revise-applied-dirty", gv, then(fb_write("REVISE", bundle=F64), write_file(F.IMPL, "dirty\n")),
            "35:awaiting_external_review", check=alts("implementation.review.local"))
    tg_case("revise-applied-other-base", gv, fb_write("REVISE", base=OTHER_BASE), "35:awaiting_external_review",
            check=alts("implementation.review.local", "implementation.approve"))
    tg_case("revise-current", gv, fb_write("REVISE"), "32:review_feedback_to_apply")
    tg_case("block-current", gv, fb_write("BLOCK"), "31:review_blocked")
    tg_case("absent-fb", gv, None, "35:awaiting_external_review", check=alts("implementation.review.local"))
    tg_case("approve-stale-bid", gv, fb_write("APPROVE", bundle=F64), "35:awaiting_external_review",
            check=alts("implementation.review.local"))
    tg_case("block-stale-bid", gv, fb_write("BLOCK", bundle=F64), "35:awaiting_external_review",
            check=alts("implementation.review.local"))
    tg_case("approve-pinned-member", gv, then(fb_write("APPROVE"), pin_bundle), "31:review_block_pinned")
    tg_case("revise-applied-pinned-member", gv, then(fb_write("REVISE", bundle=F64), pin_bundle),
            "31a:review_block_pinned")
    tg_case("approve-nonmember-wi", gv, fb_write("APPROVE", wi="other"), "35:awaiting_external_review",
            check=alts("implementation.review.local"))
    tg_case("approve-near-wi-uppercase", gv, fb_write("APPROVE", wi="WI"), "35:awaiting_external_review")
    tg_case("approve-near-status-lowercase", gv, fb_write("approve"), "35:awaiting_external_review",
            check=alts("implementation.review.local"))
    tg_case("approve-ledger-wrong-int", gv, then(fb_write("APPROVE"), set_field("implementation_review_stages", 7)),
            "33:approval_gate_reachable")
    tg_case("approve-ledger-wrong-junk", gv, then(fb_write("APPROVE"),
                                                   set_field("implementation_review_stages", {"x": {"verdict": "BLOCK"}})),
            "33:approval_gate_reachable")
    tg_case("approve-declarations-absent", gv, then(fb_write("APPROVE"), remove_path(DECL_PATH)), "refused:33")
    tg_case("revise-applied-declarations-absent", gv, then(fb_write("REVISE", bundle=F64),
                                                            remove_path(DECL_PATH)), "refused:35")
    # the item's field against its key: the provenance check reads the field (the argument's item)
    for lab, field_state in (("argument", "arg"), ("file", "file"), ("both", "both")):
        s, _ids = tg(gv, fb_write("APPROVE"))
        good = s.state
        bad = copy.deepcopy(good)
        bad["work_items"][WID]["work_item_id"] = "other"
        arg = bad if field_state in ("arg", "both") else good
        disk = bad if field_state in ("file", "both") else good
        spec = copy.deepcopy(s.repo)
        spec["unstaged"][STATE_PATH] = F.dumps(disk)
        s2 = S(None, repo=spec, state=arg, state_file=False)
        dec("tg-id-field-wrong-other-%s-v%s" % (lab, gv.replace(".", "")), s2,
            expect="34:implementation_provenance_stale" if field_state != "file" else "33:approval_gate_reachable")
# a lowering adoption (the default policy, `require: []` adopted before the implementation), or a
# working-tree policy file that makes every gate automatic: rows 33 and 19 stay human gates at
# "1"/"2.1" and carry no policy object (`TestPlanAndTechnicalGateRows`' `"1"`/`"2.1"` halves)
AUTOMATIC_POLICY = json.dumps({"schema_version": 1, "human_approval": False}) + "\n"
dec("plan-edge-policy-automatic-19", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE), tree={F.POLICY: AUTOMATIC_POLICY}),
    expect="19:approval_gate_reachable", check=no_policy)
for gv in ("1", "2.1"):
    tg_case("approve-policy-automatic", gv, then(fb_write("APPROVE"), write_file(F.POLICY, AUTOMATIC_POLICY)),
            "33:approval_gate_reachable", check=no_policy)
    tg_case("approve-lowering-adopted", gv, fb_write("APPROVE"), "33:approval_gate_reachable", check=no_policy,
            policy="default", pre=adopt([]))


# ================================================================== the registered divergences (pins)
# Python reads these files with `json.loads`; the Rust readers refuse a float (DIV-FLOAT), a lone
# surrogate escape (DIV-LONE-SURROGATE) and more than 1,000 levels (DIV-NESTING). The sites are the
# files rows 16a to 36 are the first of `next-action` to read at their phases (none of slice P5a's
# rows 1 to 6 reads them there): the state file on disk (fb's `resolve_feedback_dir` layout read:
# row 17 at the `"1"` plan review, row 31 at the `"1"`/`"2.1"` implementation review, row 35a at
# `APPLYING_REVIEW_FEEDBACK`), and through the technical gate (rows 33 and 35) the working-tree
# artifact declarations (`load_implementation_stage_classification`, `approval_review_content_id`)
# and the committed state blobs of the generation record and its parent (the provenance check).
# Each `*-divergence` case names its defects.toml entry; `parity.py record-rust` writes its
# `expected-rust/`.
FLOAT, LONE, NESTING = "DIV-FLOAT", "DIV-LONE-SURROGATE", "DIV-NESTING"
with_member = V.with_member


def nest(levels):
    """A member whose value is `levels - 1` nested lists: the object holding it makes `levels`."""
    return '"x": ' + "[" * (levels - 1) + "]" * (levels - 1)


STATE_KINDS = (("float", '"x": 1.5', FLOAT), ("nan", '"x": NaN', FLOAT), ("exponent", '"x": 1e3', FLOAT),
               ("lone-surrogate", '"x": "\\ud800"', LONE), ("lone-surrogate-key", '"\\ud800": 1', LONE),
               ("nesting-1001-levels", nest(1001), NESTING), ("nesting-900-levels", nest(900), None),
               ("nesting-128-levels", nest(128), None))
PIN_PHASES = (
    ("plan", lambda: item(PLAN_PHASE, "1"), lambda it, sf: S(it, verdict("APPROVE", rbid=PB, rbase=BASE),
                                                             bundle_files=PLAN_BUNDLE, state_file=sf),
     "19:approval_gate_reachable", "refused:17"),
    ("impl", lambda: item(IMPL_PHASE, "2.1"), lambda it, sf: S(it, verdict("BLOCK", rbid=IB, rbase=BASE),
                                                               bundle_files=IMPL_BUNDLE, state_file=sf),
     "31:review_blocked", "refused:31"),
    ("apply", lambda: item(APPLY_PHASE, "2.2"), lambda it, sf: S(it, verdict(rbid=AB, rbase=BASE),
                                                                 bundle_files=APPLY_BUNDLE, state_file=sf),
     "36:review_feedback_to_apply", "refused:35a"),
)
OP_CLEAN = [".", None, None]
for ph, mk_item, scen, decided, refused in PIN_PHASES:
    clean = dumps(state_of(mk_item()))
    for kl, member, defect in STATE_KINDS:
        label = "%s-state-file-%s%s" % (ph, kl, "-divergence" if defect else "")
        dec(label, scen(mk_item(), with_member(clean, member)), expect=decided, defect=defect)
    # Python refuses these itself (`condition_refused` at fb's row); Rust raises the reader's refusal
    for kl, text, defect in (("top-level-float", "1.5\n", FLOAT), ("top-level-lone-surrogate", '"\\ud800"\n', LONE),
                             ("layout-float", clean.replace('"feedback_layout": "scoped"', '"feedback_layout": 1.0'),
                              FLOAT)):
        assert text != clean
        dec("%s-state-file-%s-divergence" % (ph, kl), scen(mk_item(), text), expect=refused, defect=defect)
    # through the operation the CLI runs (the state read from the file, root "."): slice P3's state
    # read refuses first in Rust (`state_unreadable`, naming the file by its relative path) where
    # Python answers this slice's row; at the CLI the Rust answer names the file by its absolute path
    sc = scen(mk_item(), with_member(clean, '"x": 1.5'))
    add("op", "%s-state-file-float-divergence" % ph, OP_CLEAN, sc.files, sc.repo, sc.chmod, expect=decided,
        defect=FLOAT)
    sc = scen(mk_item(), with_member(clean, '"x": 1'))
    add("op", "%s-state-file-int-member" % ph, OP_CLEAN, sc.files, sc.repo, sc.chmod)


def edit_decl(member):
    def m(root, state, ids):
        F.write(root, DECL_PATH, with_member((root / DECL_PATH).read_text(), member))
    return m


DECL_KINDS = (("float", '"x": 1.5', FLOAT), ("lone-surrogate", '"x": "\\ud800"', LONE),
              ("nesting-1001-levels", nest(1001), NESTING), ("nesting-128-levels", nest(128), None))
def decl_member(member):
    """The seed's declarations with one more member, committed with the plan-stage files (the
    working tree clean, so the protected-path check passes)."""
    def edit(files):
        files = unignore(files)
        files[DECL_PATH] = with_member(files[DECL_PATH], member)
        return files
    return edit


TG_CLI = []
for kl, member, defect in DECL_KINDS:
    label = "tg-artifacts-%s%s-v1" % (kl, "-divergence" if defect else "")
    spec, state, ids = V.ext_item("1", mutate=fb_write("APPROVE"), seed_edit=decl_member(member))
    s_ = S(None, repo=spec, state=state, state_file=False)
    dec(label, s_, expect="33:approval_gate_reachable", defect=defect)
    if defect:
        TG_CLI.append(("tg-artifacts-%s-divergence" % kl, s_, defect))
# the working-tree file edited (a protected path: dirty, row 34) and the gate called from row 35
s_, _ = tg("1", then(fb_write("APPROVE"), edit_decl('"x": 1.5')))
dec("tg-artifacts-float-dirty-divergence-v1", s_, expect="34:protected_path_dirty", defect=FLOAT)
s_, _ = tg("2.1", then(fb_write("REVISE", bundle=F64), edit_decl('"x": 1.5')))
dec("tg-artifacts-float-row-35-divergence-v21", s_, expect="35", defect=FLOAT)
COMMITTED_KINDS = (("float", '"x": 1.5', FLOAT), ("lone-surrogate", '"x": "\\ud800"', LONE),
                   ("nesting-1001-levels", nest(1001), NESTING), ("nesting-128-levels", nest(128), None))
for kl, member, defect in COMMITTED_KINDS:
    label = "tg-committed-state-%s%s-v1" % (kl, "-divergence" if defect else "")
    spec, state, ids = V.ext_item("1", mutate=fb_write("APPROVE"), seed_edit=unignore, state_member=member)
    s_ = S(None, repo=spec, state=state, state_file=False)
    dec(label, s_, expect="33:approval_gate_reachable", defect=defect)
    if defect:
        TG_CLI.append(("tg-committed-state-%s-divergence" % kl, s_, defect))
spec, state, ids = V.ext_item("2.1", mutate=fb_write("REVISE", bundle=F64), seed_edit=unignore,
                              state_member='"x": 1.5')
dec("tg-committed-state-float-row-35-divergence-v21", S(None, repo=spec, state=state, state_file=False),
    expect="35", defect=FLOAT)


# ================================================================== the steps shim's domain
DOMAIN = (("null-id-type", 7, [st("17", "fb")]), ("steps-not-list", WID, {"row": "17"}),
          ("step-not-object", WID, ["x"]), ("step-no-call", WID, [{"row": "17"}]),
          ("row-int", WID, [{"row": 17, "call": "fb"}]), ("call-unknown", WID, [st("17", "round")]),
          ("call-int", WID, [{"row": "17", "call": 1}]), ("stage-int", WID, [{"row": "17", "call": "B", "stage": 1}]),
          ("predicate-other-slice", WID, [st("37", "predicate")]),
          ("predicate-p5e-row", WID, [st("30", "predicate")]),
          ("predicate-null-row", WID, [st(None, "predicate")]),
          ("predicate-unknown-row", WID, [st("99", "predicate")]),
          ("second-step-wrong", WID, [st("17", "fb"), st("17", "nope")]))
for dl, wid, stv in DOMAIN:
    s_ = plan_s(verdict("APPROVE", rbid=PB, rbase=BASE))
    add("steps", "wrong-domain-%s" % dl, [".", s_.state, wid, stv], s_.files)
# a `null` id is inside the domain: each call answers as Python does (the resolvers refuse the `None`)
s_ = plan_s(verdict("APPROVE", rbid=PB, rbase=BASE))
add("steps", "edge-domain-null-id", [".", s_.state, None, [
    st("17", "fb"), st("17", "B", "plan"), st("31", "B", "implementation"), st("17", "accepts", "plan"),
    st("17", "plan_fb"), st("31", "pinned"), st("33", "tgate"), st("16a", "predicate"), st("21", "predicate"),
    st("36", "predicate"), st("35a", "predicate")]], s_.files)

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
# the technical gate's memo (one call, shared by rows 33 and 35) and its declared rows
memo("tg-order-35-before-33", tg("1", fb_write("APPROVE"))[0],
     [st("35", "predicate"), st("33", "predicate"), st("34", "predicate"), st("33", "tgate")])
memo("tg-edge-undeclared-tgate-32", tg("1", fb_write("APPROVE"))[0],
     [st("32", "tgate"), st("31", "tgate"), st("33", "tgate"), st("19", "tgate")])
memo("edge-undeclared-tgate-light", impl_s("1", verdict("APPROVE", rbid=IB, rbase=BASE)),
     [st("33", "tgate"), st("34", "tgate"), st("35", "predicate"), st("33", "predicate")])
for lab, mut in (("approve-current", fb_write("APPROVE")), ("revise-applied", fb_write("REVISE", bundle=F64)),
                 ("approve-dirty", then(fb_write("APPROVE"), write_file(F.IMPL, "dirty\n"))),
                 ("absent-fb", None)):
    steps("tg-" + lab, tg("2.1", mut)[0], IMPL_STEPS)


# ================================================================== evaluate and CLI
for label, s in (("plan-19", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE))),
                 ("plan-20a", plan_s(verdict("APPROVE", rbid=PBG, rbase=BASE), bundle_files=PLAN_BUNDLE_STALE_GEN)),
                 ("plan-16a", plan_s(None, bundle_files={})),
                 ("impl-31a", impl_s("2.1", None, it_kw={"technical_review_block_pins": [{"bundle_id": IB}]})),
                 ("impl-32", impl_s("1", verdict("REVISE", rbid=IB, rbase=BASE))),
                 ("apply-35a", apply_s("2.2", verdict(rcid=F64))),
                 ("apply-36", apply_s("1", verdict(rbid=AB, rbase=BASE))),
                 ("impl-35-light", impl_s("1", None)),
                 ("impl-33-refused-light", impl_s("1", verdict("APPROVE", rbid=IB, rbase=BASE))),
                 ("tg-33", tg("1", fb_write("APPROVE"))[0]),
                 ("tg-34", tg("2.1", then(fb_write("APPROVE"), write_file(F.IMPL, "dirty\n")))[0]),
                 ("tg-35-approve-alt", tg("1", fb_write("REVISE", bundle=F64))[0])):
    add("evaluate", label, [".", s.state, WID], s.files, s.repo)


CLI_NORMALIZE = {}


def e2e(name, s, argv=("next-action",), internal=False, defect=None, normalize=()):
    CLI.append(("p5d-e2e-" + name, list(argv), s, internal))
    if defect:
        DEFECT["p5d-e2e-" + name] = defect
    if normalize:
        CLI_NORMALIZE["p5d-e2e-" + name] = list(normalize)


e2e("plan-21", plan_s(None))
e2e("plan-19", plan_s(verdict("APPROVE", rbid=PB, rbase=BASE)))
e2e("plan-20", plan_s(verdict("REVISE", rbid=F64, rbase=BASE)))
e2e("plan-20a", plan_s(verdict("APPROVE", rbid=PBG, rbase=BASE), bundle_files=PLAN_BUNDLE_STALE_GEN))
e2e("impl-31", impl_s("1", verdict("BLOCK", rbid=IB, rbase=BASE)))
e2e("impl-30a", impl_s("2.1", None, bundle_files={}))
e2e("apply-35a", apply_s("2.2", verdict(rcid=F64)))
e2e("apply-36", apply_s("2.2", verdict(rcid=C64, wi=None)))
e2e("plan-fb-directory-internal", plan_s({"dir": True}), internal=True)
e2e("tg-33", tg("1", fb_write("APPROVE"))[0])
e2e("tg-34", tg("2.1", then(fb_write("APPROVE"), commit_other))[0])
e2e("tg-35-approve-alt", tg("2.1", fb_write("REVISE", bundle=F64))[0])
e2e("impl-35-refused", impl_s("1", verdict("REVISE", rbid=F64, rbase=BASE)))
for label, s, defect in TG_CLI:
    e2e(label, s, defect=defect)


# ================================================================== writing
def write_tree(d, files, repo):
    """input/ (none for a fixture case whose tree is all in its `repo` spec: an `input/.keep` would be
    an untracked file the technical gate's classification refuses) and the repo fixture."""
    repo = copy.deepcopy(repo)
    for rel, content in files.items():
        put(d / "input", rel, content)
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
        case["cwd_tree"] = bool(files)
        if chmod:
            case["chmod"] = chmod
        if cid in DEFECT:
            case["defect"] = DEFECT[cid]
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
        case["normalize"] += CLI_NORMALIZE.get(cid, [])
        if cid in DEFECT:
            case["defect"] = DEFECT[cid]
        case["repo"] = write_tree(d, s.files, s.repo)
        case["cwd_tree"] = bool(s.files)
        if s.chmod:
            case["chmod"] = s.chmod
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    if WRONG:
        for w in WRONG:
            print("WRONG", *w)
        sys.exit("%d cases do not answer what they are for" % len(WRONG))
    write(OUT)
    by = {}
    for c in cases:
        by[c[1]] = by.get(c[1], 0) + 1
    by["e2e"] = len(CLI)
    print(len(cases) + len(CLI), by)
