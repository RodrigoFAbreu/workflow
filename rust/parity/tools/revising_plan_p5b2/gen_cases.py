#!/usr/bin/env python3
"""Write the `p5b2-*` cases of step 6's slice P5b-2 (the `REVISING_PLAN` rows 7a, 8, 8a and 9 of
`next-action`, `_apply_plan_round` and `_Context.fb`) into OUTDIR: `case.json` and `input/`;
`parity.py record OUTDIR` writes `expected/`. Deterministic: the only values computed from the
checkout are the fixture commit's SHA (the harness's own `build_repo`, fixed dates), the plan-stage
`review_content_id` of that commit (`P`, the installed `compute_review_content_id_plan_stage_for_work_item`)
and the `compute_bundle_id` of each synthetic bundle.

Families (function cases through `py_call`, `repo_root` ".", no clock is read):
- `decide`: `decide(".", state, "wi")` through `p5b2_decide` (state as the argument and as the state
  file the feedback-layout and plan-stage resolvers read), at both `(REVISING_PLAN, gv)` pairs the
  rows cover for every scenario of the grid below;
- `steps`: one `_Context` over `_apply_plan_round`, `fb` and each row's predicate in turn
  (`p5b2_row_steps`): every row's own answer (also past the first match), the binding's kind as each
  row classifies it, its `binding`/`bundle_id` attributes, `reached` and the memo;
- `evaluate`: `evaluate_catalogue` with the `(row, function)` calls reached;
- `e2e-*`: CLI cases (`next-action` through the script and the Rust binary).

Scenarios: every publication status a `REVISING_PLAN` item can show (no record `LEGACY_UNMARKED`;
`NEEDS_EDIT` by an absent registry and by the consumed content; `NEEDS_REVISION`; `PUBLISHED_UNBOUND`;
`EDIT_IN_PROGRESS`; a `BOUND` record, row 5), every acceptance outcome (`bundle`, `durable`, each
refusal), every binding outcome (content, content with each advisory, bundle, each guard and
acceptance class, the attributes, an undeclared class, a builtin), every state of the feedback file
(each layout, absent, empty, a directory, unreadable, not UTF-8, CRLF, links) and value-level near
misses of what the rows compare (the `Work item:`, the `Status:`, the review content id, the bundle
fields, the advisory, the `or 'absent'` texts). Labels keep value tokens (`member`, `nonmember`,
`near`, `falsy`, `wrong`, `edge`, `absent`, `order`) for the trim; `grid-*` families are kept whole.

Usage: gen_cases.py WT OUTDIR"""
import copy
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import types

WT = pathlib.Path(sys.argv[1]).resolve()
sys.path.append(str(WT / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
OUT = pathlib.Path(sys.argv[2])
sys.path[:0] = [str(frozen_scripts()), str(WT / "rust/parity")]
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
    "decide": (W + "p5b2_decide", "protocol.p5b2_decide"),
    "steps": (W + "p5b2_row_steps", "protocol.p5b2_row_steps"),
    "evaluate": (W + "p5b2_evaluate_catalogue", "protocol.p5b2_evaluate_catalogue"),
    "op": (W + "p5a_op_next_action", "protocol.op_next_action"),
}
STATE_PATH = ws.DEFAULT_STATE_PATH.as_posix()
WID = "wi"
C64, D64, E64 = "c" * 64, "d" * 64, "e" * 64
OTHER_BASE = "f" * 40
cases = []
CLI = []
seen = set()
DEFECT = {}  # case id -> the defects.toml divergence it pins


def dumps(v):
    return json.dumps(v, indent=2) + "\n"


def _stored(rel):
    """`rel` with each component in its portable stored form (README.md, "Portable case paths")."""
    import os as _os
    import sys as _sys
    _sys.path.insert(0, _os.path.dirname(_os.path.dirname(_os.path.dirname(_os.path.abspath(__file__)))))
    import parity as _parity
    return "/".join(_os.fsdecode(_parity.encode_component(_os.fsencode(c))) for c in str(rel).split("/"))


def put(base, rel, content):
    path = pathlib.Path(base) / _stored(rel)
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


def _utf8(text):
    try:
        text.encode("utf-8")
    except UnicodeEncodeError:
        return False
    return True


# ------------------------------------------------------------------ the docs fixture and P
def plan_docs():
    """The five plan-stage files and the artifacts declaration `write_plan_docs` seeds for `wi`."""
    with h.ScratchRepo() as repo:
        repo.write_plan_docs(work_item_id=WID)
        out = {}
        for p in sorted(repo.root.rglob("*")):
            rel = p.relative_to(repo.root).as_posix()
            if p.is_file() and not rel.startswith(".git/") and rel.startswith("docs/"):
                out[rel] = p.read_text()
        return out


def _exclude_ai_review(docs):
    """The docs with `.ai-review/` declared an excluded prefix of the plan stage (an installation
    ignores it in `.gitignore`; a tracked `.gitignore` here would hide the recorded `.ai-review/`
    snapshots from git)."""
    rel = "docs/ai-workflow/registry/%s-artifacts.json" % WID
    artifacts = json.loads(docs[rel])
    artifacts["plan_stage"]["excluded_prefixes"][".ai-review/"] = "review bundles and feedback, never design content"
    return dict(docs, **{rel: json.dumps(artifacts) + "\n"})


DOCS = _exclude_ai_review(plan_docs())
REGISTRY_PATH = "docs/ai-workflow/registry/%s-registry.json" % WID
DOCS_REPO = {"commits": [{"id": "base", "message": "plan docs\n", "files": DOCS}]}
LIGHT_REPO = {"commits": [{"id": "base", "message": "commit\n", "files": {"f-base": "base\n"}}]}


def build(repo, files=None):
    """The case's cwd as the harness builds it (input/ first, then the fixture): (dir, head)."""
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5b2-gen-"))
    home, cwd = tmp / "home", tmp / "cwd"
    home.mkdir()
    cwd.mkdir()
    (home / "empty-gitconfig").write_bytes(b"")
    for rel, content in (files or {}).items():
        put(cwd, rel, content)
    env = parity.hermetic_env(types.SimpleNamespace(env={}), home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
    built = parity.build_repo("gen", parity.parse_repo("gen", repo), cwd, env)
    return tmp, cwd, built["head"]


def full_item(gv, base, **extra):
    it = ws.default_work_item(
        work_item_id=WID, work_item_type="process", work_item_kind="process",
        plan_path="docs/ai-workflow/WORKFLOW_V2_PLAN.md", registry_path=REGISTRY_PATH,
        mapping_path="docs/ai-workflow/requirements/%s-mapping.json" % WID,
        base_commit=base, governing_workflow_version=gv, plan_revision=1, last_transition="t0")
    it["phase"] = "REVISING_PLAN"
    it["state_revision"] = 1
    it.update(extra)
    return it


_tmp, _cwd, BASE = build(DOCS_REPO)
_st = {"schema_version": h.SCHEMA_VERSION, "active_work_item_id": WID, "work_items": {WID: full_item("2.2", BASE)}}
(_cwd / STATE_PATH).write_text(dumps(_st))
P, _ = fp.compute_review_content_id_plan_stage_for_work_item(_cwd, WID)
shutil.rmtree(_tmp, ignore_errors=True)


# ------------------------------------------------------------------ records, items, states
def consumed(rcid=P, legacy=False, rev=1):
    return {"review_content_id": None if legacy else rcid, "plan_revision": rev, "legacy": legacy}


def record(status, cons=None, pub=None, bnd=None):
    return {"status": status, "at": "t0", "consumed": cons, "published": pub, "bound": bnd}


CONSUMED_P = record("CONSUMED", consumed(P))
CONSUMED_C = record("CONSUMED", consumed(C64))
CONSUMED_LEGACY = record("CONSUMED", consumed(legacy=True))
PUBLISHED_P = record("PUBLISHED", consumed(C64), {"review_content_id": P, "plan_revision": 1})
PUBLISHED_P_NO_CONSUMED = record("PUBLISHED", None, {"review_content_id": P, "plan_revision": 1})
PUBLISHED_P_LEGACY = record("PUBLISHED", consumed(legacy=True), {"review_content_id": P, "plan_revision": 1})
BOUND = record("BOUND", consumed(C64), {"review_content_id": P, "plan_revision": 1},
               {"review_content_id": P, "bundle_id": D64, "plan_revision": 1})


def light_item(gv, rec="@absent", base=BASE, layout="scoped", **extra):
    it = h.base_work_item(phase="REVISING_PLAN", governing_workflow_version=gv, state_revision=1,
                          base_commit=base, work_item_id=WID)
    if layout is not None:
        it["feedback_layout"] = layout
    if rec != "@absent":
        it["plan_review_binding"] = rec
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
    lines += ["", "## Blocking findings", "", "- a finding that must change", ""]
    return "\n".join(lines) + extra


SCOPED_FB = ".ai-review/%s/feedback/REVIEW_FEEDBACK.md" % WID
FLAT_FB = ".ai-review/feedback/REVIEW_FEEDBACK.md"
BUNDLE = ".ai-review/%s/current" % WID
PLACEHOLDER = "0" * 64


def manifest(wid=WID, base=None, rcid=P, stage="plan", bid="@auto", rev=1):
    lines = ["# Review bundle manifest", ""]
    if stage is not None:
        lines.append("stage: " + stage)
    if wid is not None:
        lines.append("work_item_id: " + wid)
    lines.append("base_commit: " + (BASE if base is None else base))
    if rev is not None:
        lines.append("plan_revision: %d" % rev)
    if bid is not None:
        lines.append("bundle_id: " + (PLACEHOLDER if bid == "@auto" else bid))
    if rcid is not None:
        lines.append("review_content_id: " + rcid)
    return "\n".join(lines) + "\n"


def bundle_id_of(files):
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5b2-bid-"))
    try:
        for rel, content in files.items():
            put(tmp, rel, content)
        return fp.compute_bundle_id(tmp)[0]
    except Exception:  # noqa: BLE001
        return None
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def bundle(man="@default", others=None, where=BUNDLE):
    """({repo-relative path: content}, bundle_id): a bundle directory whose manifest (when it states the
    placeholder) states the directory's own id."""
    if man == "@default":
        man = manifest()
    inner = dict(others if others is not None else {"REVIEW_REQUEST.md": "# Review request\n"})
    if man is not None:
        inner["MANIFEST.md"] = man
    bid = bundle_id_of(inner)
    if bid is not None and isinstance(man, str) and ("bundle_id: " + PLACEHOLDER) in man:
        inner["MANIFEST.md"] = man.replace("bundle_id: " + PLACEHOLDER, "bundle_id: " + bid)
        assert bundle_id_of(inner) == bid
    return {where + "/" + rel: v for rel, v in inner.items()}, bid


GOOD_BUNDLE, B = bundle()


# ------------------------------------------------------------------ the case writers
def add(fam, label, args, files, repo, chmod=None, kwargs=None):
    cid = "p5b2-%s-%s" % (fam, label)
    assert cid not in seen, cid
    seen.add(cid)
    kwargs = dict(kwargs or {})
    odd = [rel for rel in files if not _utf8(rel)]
    if odd:
        kwargs["setup_entries"] = [{"path_hex": rel.encode("utf-8", "surrogateescape").hex(), "content": files[rel]}
                                   for rel in odd]
        files = {rel: v for rel, v in files.items() if rel not in odd}
    cases.append((cid, fam, args, kwargs, label, files, repo, chmod))


class S:
    """One scenario: the work item, the tree (the state file, the feedback, the bundle, more), the
    fixture and the chmod map."""

    def __init__(self, it, fb=None, fb_at=SCOPED_FB, tree=None, bundle_files="@good", full=False, chmod=None,
                 state_file=True, wid=WID):
        self.it, self.full, self.chmod, self.wid = it, full, chmod, wid
        files = {}
        if bundle_files == "@good":
            bundle_files = GOOD_BUNDLE
        files.update(bundle_files or {})
        if fb is not None:
            files[fb_at] = fb
        files.update(tree or {})
        self.state = state_of(it, wid)
        if state_file is True:
            files.setdefault(STATE_PATH, dumps(self.state))
        elif state_file is not None:
            files[STATE_PATH] = state_file
        self.files = files

    @property
    def repo(self):
        return DOCS_REPO if self.full else LIGHT_REPO


def dec(label, s):
    add("decide", label, [".", s.state, s.wid], s.files, s.repo, s.chmod)


ALL_STEPS = [{"row": r, "call": c} for r, c in (("7a", "round"), ("7a", "predicate"), ("8", "round"),
                                                 ("8", "predicate"), ("8a", "round"), ("8a", "predicate"),
                                                 ("9", "predicate"))]


def steps(label, s, st=None):
    add("steps", label, [".", s.state, s.wid, st or ALL_STEPS], s.files, s.repo, s.chmod)


def both(label, build_scenario, versions=("2.1", "2.2"), with_steps=True):
    """`decide` at each `gv` the rows cover, and the steps at "2.2"."""
    for gv in versions:
        dec("%s-v%s" % (label, gv.replace(".", "")), build_scenario(gv))
    if with_steps:
        steps(label, build_scenario("2.2"))


# ================================================================== the publication statuses (grid)
# (label, record, full?, extra item fields); each with the content REVISE, a bundle REVISE and none.
PUBS = [
    ("legacy-unmarked", "@absent", False, {}),
    ("needs-edit-no-registry", CONSUMED_P, False, {}),
    ("needs-edit-consumed", CONSUMED_P, True, {}),
    ("needs-revision", CONSUMED_P, True, {"plan_revision": 1}),
    ("published-unbound", PUBLISHED_P, True, {}),
    ("edit-in-progress", CONSUMED_C, True, {}),
    ("bound-row-5", BOUND, False, {}),
    ("consumed-legacy", CONSUMED_LEGACY, False, {}),
    ("edit-in-progress-legacy", CONSUMED_LEGACY, True, {}),
]
NEEDS_REVISION_REG = {REGISTRY_PATH: json.dumps({"work_item_id": WID, "plan_revision": 2, "checkpoints": []}) + "\n"}


def pub_scenario(rec, full, extra, fb, tree=None):
    def make(gv):
        it = full_item(gv, BASE, **extra) if full else light_item(gv, rec)
        if full:
            if rec == "@absent":
                it.pop("plan_review_binding", None)
            else:
                it["plan_review_binding"] = rec
        t = dict(tree or {})
        return S(it, fb, tree=t, full=full)
    return make


FB_VARIANTS = [
    ("content-p", verdict(rcid=P)),
    ("content-c", verdict(rcid=C64)),
    ("bundle-fields", verdict(rbid=B, rbase=BASE)),
    ("no-fields", verdict()),
    ("approve", verdict("APPROVE", rcid=P)),
    ("absent-file", None),
]
for pl, rec, full, extra in PUBS:
    for fl, fbtext in FB_VARIANTS:
        tree = {"@unstaged": NEEDS_REVISION_REG} if pl == "needs-revision" else None
        both("grid-pub-%s-%s" % (pl, fl), pub_scenario(rec, full, extra, fbtext, tree))

# ================================================================== the acceptance (assert_apply_plan_review_feedback)
# the Status: line (the rows read only whether the acceptance refused), at a durable status and at a
# bundle status
STATUSES = [("member-revise", "REVISE"), ("nonmember-approve", "APPROVE"), ("nonmember-block", "BLOCK"),
            ("absent", None), ("near-lower", "revise"), ("near-trail-space", "REVISE "), ("near-suffix", "REVISED"),
            ("near-cyrillic", "REVISЕ")]
for sl, status in STATUSES:
    both("status-%s-durable" % sl, lambda gv, status=status: S(
        full_item(gv, BASE, plan_review_binding=CONSUMED_C), verdict(status, rcid=C64), full=True))
    both("status-%s-bundle" % sl, lambda gv, status=status: S(
        light_item(gv, CONSUMED_P), verdict(status, rcid=P)), with_steps=False)
# the durable check against the consumed fact: the review content id and, for a legacy marker, the item
for rl, rcid in (("member", C64), ("nonmember-p", P), ("absent", None), ("near-upper", C64.upper()),
                 ("near-short", C64[:-1])):
    both("durable-rcid-%s" % rl, lambda gv, rcid=rcid: S(
        full_item(gv, BASE, plan_review_binding=CONSUMED_C), verdict(rcid=rcid), full=True), with_steps=rl == "member")
for nl, name in (("member", WID), ("near-upper", "WI"), ("near-prefix", "w"), ("nonmember-other", "other"),
                 ("absent", None)):
    both("durable-legacy-name-%s" % nl, lambda gv, name=name: S(
        full_item(gv, BASE, plan_review_binding=CONSUMED_LEGACY), verdict(wi=name), full=True),
        with_steps=nl in ("member", "absent"))
both("durable-published-no-consumed", lambda gv: S(
    full_item(gv, BASE, plan_review_binding=PUBLISHED_P_NO_CONSUMED), verdict(rcid=P), full=True))
both("durable-published-legacy", lambda gv: S(
    full_item(gv, BASE, plan_review_binding=PUBLISHED_P_LEGACY), verdict(), full=True))
both("durable-plan-edited-edit-in-progress", lambda gv: S(
    full_item(gv, BASE, plan_review_binding=CONSUMED_P), verdict(rcid=P), full=True, tree={"@unstaged": {
        "docs/ai-workflow/WORKFLOW_V2_PLAN.md": DOCS["docs/ai-workflow/WORKFLOW_V2_PLAN.md"] + "edited\n"}}))

# ================================================================== the content binding (CONSUMED P)
def content(label, fb, bundle_files="@good", rec=CONSUMED_P, **kw):
    both(label, lambda gv: S(light_item(gv, rec), fb, bundle_files=bundle_files, **kw))


content("content-member", verdict(rcid=P))
content("content-advisory-bundle-id", verdict(rcid=P, rbid=D64))
content("content-advisory-base", verdict(rcid=P, rbase=OTHER_BASE))
content("content-advisory-both", verdict(rcid=P, rbid=D64, rbase=OTHER_BASE))
content("content-advisory-none-matching-fields", verdict(rcid=P, rbid=B, rbase=BASE))
content("content-advisory-bundle-id-near-upper", verdict(rcid=P, rbid=B.upper()))
content("content-wi-absent", verdict(rcid=P, wi=None))
content("content-wi-other", verdict(rcid=P, wi="other"))
content("content-wi-near-upper", verdict(rcid=P, wi="WI"))
content("content-rcid-nonmember", verdict(rcid=C64))
content("content-no-bundle", verdict(rcid=P), bundle_files={})
content("content-bundle-empty-dir", verdict(rcid=P), bundle_files={BUNDLE + "/x": {"dir": True}})
for ml, man in (("wid-other", manifest(wid="other")), ("base-other", manifest(base=OTHER_BASE)),
                ("stage-implementation", manifest(stage="implementation")), ("rcid-other", manifest(rcid=C64)),
                ("bundle-id-stale", manifest(bid=E64)), ("stage-absent", manifest(stage=None)),
                ("rcid-absent", manifest(rcid=None))):
    content("content-manifest-%s" % ml, verdict(rcid=P), bundle_files=bundle(man)[0])
tampered = dict(GOOD_BUNDLE)
tampered[BUNDLE + "/REVIEW_REQUEST.md"] = "tampered\n"
content("content-bundle-tampered", verdict(rcid=P), bundle_files=tampered)
# the manifest's work_item_id absent: the selection takes the bundle binding
content("content-manifest-no-wid-bundle-fields", verdict(rcid=P, rbid=bundle(manifest(wid=None))[1], rbase=BASE),
        bundle_files=bundle(manifest(wid=None))[0])
content("content-manifest-no-wid-no-fields", verdict(rcid=P), bundle_files=bundle(manifest(wid=None))[0])
content("content-manifest-unreadable", verdict(rcid=P), chmod={BUNDLE + "/MANIFEST.md": "0o000"})
content("content-manifest-not-utf8", verdict(rcid=P), bundle_files=bundle(b"\xff\n")[0])
content("content-manifest-dir", verdict(rcid=P), bundle_files={BUNDLE + "/MANIFEST.md/x": "x\n",
                                                              BUNDLE + "/REVIEW_REQUEST.md": "r\n"})
# a bundle entry whose name is not UTF-8: the exact digest (#384) binds it
for nl, others in (("alone", {"\udcff": "1\n"}), ("and-literal-escape", {"\udcff": "1\n", "\\udcff": "2\n"})):
    files, bid = bundle(manifest(), dict({"REVIEW_REQUEST.md": "# Review request\n"}, **others))
    content("edge-nonutf8-entry-%s-content" % nl, verdict(rcid=P), bundle_files=files)
    both("edge-nonutf8-entry-%s-bundle" % nl, lambda gv, files=files, bid=bid: S(
        light_item(gv), verdict(rbid=bid, rbase=BASE), bundle_files=files))

# ================================================================== the bundle binding (no record: LEGACY_UNMARKED)
def bundle_mode(label, fb, bundle_files="@good", it=None, with_steps=True, **kw):
    both(label, lambda gv: S(it(gv) if it else light_item(gv), fb, bundle_files=bundle_files, **kw),
         with_steps=with_steps)


bundle_mode("bundle-member", verdict(rbid=B, rbase=BASE))
bundle_mode("bundle-rcid-stated", verdict(rbid=B, rbase=BASE, rcid=P))
for fl, kw in (("rbid-nonmember", {"rbid": D64, "rbase": BASE}), ("rbid-absent", {"rbase": BASE}),
               ("rbid-near-upper", {"rbid": B.upper(), "rbase": BASE}), ("rbid-near-short", {"rbid": B[:-1], "rbase": BASE}),
               ("rbase-nonmember", {"rbid": B, "rbase": OTHER_BASE}), ("rbase-absent", {"rbid": B}),
               ("rbase-near-upper", {"rbid": B, "rbase": BASE.upper()}),
               ("all-absent", {}), ("all-absent-wi-absent", {"wi": None}),
               ("wi-other", {"rbid": B, "rbase": BASE, "wi": "other"}),
               ("wi-absent", {"rbid": B, "rbase": BASE, "wi": None}),
               ("wi-near-upper", {"rbid": B, "rbase": BASE, "wi": "WI"}),
               ("wi-near-prefix", {"rbid": B, "rbase": BASE, "wi": "w"}),
               ("wi-near-suffix", {"rbid": B, "rbase": BASE, "wi": "wi2"}),
               ("wi-other-rbid-nonmember", {"rbid": D64, "rbase": BASE, "wi": "other"}),
               ("rbid-nonmember-wi-absent", {"rbid": D64, "rbase": BASE, "wi": None})):
    bundle_mode("bundle-%s" % fl, verdict(**kw))
bundle_mode("bundle-no-bundle", verdict(rbid=B, rbase=BASE), bundle_files={})
bundle_mode("bundle-no-bundle-wi-other", verdict(rbid=B, rbase=BASE, wi="other"), bundle_files={})
bundle_mode("bundle-tampered", verdict(rbid=B, rbase=BASE), bundle_files=tampered)
bundle_mode("bundle-legacy-consumed", verdict(rbid=B, rbase=BASE, rcid=P),
            it=lambda gv: light_item(gv, CONSUMED_LEGACY))
bundle_mode("bundle-legacy-consumed-unbound", verdict(rcid=P), it=lambda gv: light_item(gv, CONSUMED_LEGACY))
# the item's base_commit: absent (the binding subscripts it: a KeyError) and of another type
bundle_mode("bundle-item-base-absent", verdict(rbid=B, rbase=BASE),
            it=lambda gv: light_item(gv, base_commit="@absent"))
bundle_mode("bundle-item-base-int-unbound", verdict(rbid=B, rbase=BASE), it=lambda gv: light_item(gv, base=7))
bundle_mode("bundle-item-base-null-unbound", verdict(rbid=B), it=lambda gv: light_item(gv, base=None))
# the 8a texts' `or 'absent'` (an empty field parses as absent or empty)
for el, extra in (("rbid-empty", "Reviewed bundle ID: \n"), ("rbase-empty", "Reviewed base commit:\n"),
                  ("rbid-spaces", "Reviewed bundle ID:   \n")):
    bundle_mode("bundle-edge-%s" % el, verdict(extra=extra), with_steps=False)

# ================================================================== the feedback file (fb)
def fbcase(label, it_kw=None, fb=verdict(rbid=B, rbase=BASE), fb_at=SCOPED_FB, tree=None, chmod=None,
           state_file=True, versions=("2.1", "2.2"), with_steps=True):
    both(label, lambda gv: S(light_item(gv, **(it_kw or {})), fb, fb_at=fb_at, tree=tree, chmod=chmod,
                             state_file=state_file), versions=versions, with_steps=with_steps)


fbcase("fb-scoped")
fbcase("fb-legacy-scoped", {"layout": None})
fbcase("fb-legacy-flat", {"layout": None}, fb_at=FLAT_FB)
fbcase("fb-legacy-flat-scoped-dir-exists", {"layout": None}, fb_at=FLAT_FB,
       tree={".ai-review/%s/feedback/other.md" % WID: "x\n"})
fbcase("fb-scoped-flat-file-only", fb_at=FLAT_FB)
fbcase("fb-layout-unknown", {"layout": "flat"})
fbcase("fb-layout-wrong-type", {"layout": 1}, versions=("2.2",))
fbcase("fb-no-state-file-legacy", {"layout": None}, state_file=None)
fbcase("fb-state-file-corrupt", {"layout": None}, state_file="{bad")
fbcase("fb-state-file-other-layout", {"layout": None},
       state_file=dumps(state_of(light_item("2.2", layout="scoped"))), fb_at=FLAT_FB, versions=("2.2",))
fbcase("fb-empty", fb="")
fbcase("fb-crlf", fb=verdict(rbid=B, rbase=BASE).replace("\n", "\r\n"))
fbcase("fb-cr-only", fb=verdict(rbid=B, rbase=BASE).replace("\n", "\r"), with_steps=False)
fbcase("fb-not-utf8", fb=b"Status: REVISE\n\xff\n")
fbcase("fb-bom", fb="﻿" + verdict(rbid=B, rbase=BASE), with_steps=False)
fbcase("fb-directory", fb={"dir": True})
fbcase("fb-unreadable", chmod={SCOPED_FB: "0o000"})
fbcase("fb-symlink", fb={"symlink": "real.md"}, tree={".ai-review/%s/feedback/real.md" % WID: verdict(rbid=B, rbase=BASE)})
fbcase("fb-symlink-dangling", fb={"symlink": "nowhere.md"})
fbcase("fb-symlink-loop", fb={"symlink": "REVIEW_FEEDBACK.md"})
fbcase("fb-feedback-dir-is-file", fb=None, tree={".ai-review/%s/feedback" % WID: "x\n"})
fbcase("fb-unsearchable-dir", chmod={".ai-review/%s/feedback" % WID: "0o000"}, versions=("2.2",))
fbcase("fb-other-name-only", fb=None, tree={".ai-review/%s/feedback/review_feedback.md" % WID: verdict()})

# the work item id's text (an id the state holds) in the rows' texts and the feedback's
for il, wid in (("edge-dash", "wi-2"), ("edge-digits", "w1"), ("edge-long-64", "w" * 64)):
    def make(gv, wid=wid):
        it = light_item(gv, work_item_id=wid)
        files = bundle(manifest(wid=wid), where=".ai-review/%s/current" % wid)[0]
        bid = bundle_id_of({k.split("/current/")[1]: v for k, v in files.items()})
        fb = verdict(rbid=bid, rbase=BASE, wi=wid)
        return S(it, fb, fb_at=".ai-review/%s/feedback/REVIEW_FEEDBACK.md" % wid, bundle_files=files, wid=wid)
    both("id-%s-bundle" % il, make)

    def make_unbound(gv, wid=wid):
        it = light_item(gv, work_item_id=wid)
        files = bundle(manifest(wid=wid), where=".ai-review/%s/current" % wid)[0]
        return S(it, verdict(wi=wid), fb_at=".ai-review/%s/feedback/REVIEW_FEEDBACK.md" % wid, bundle_files=files,
                 wid=wid)
    both("id-%s-unbound" % il, make_unbound, with_steps=False)
both("id-wrong-invalid-refused", lambda gv: S(light_item(gv, work_item_id="A"), verdict(),
                                              fb_at=".ai-review/A/feedback/REVIEW_FEEDBACK.md", wid="A"))

# rows 5 and 6 before the slice's rows: a BOUND record (row 5) and a REJECTED marker (row 6) win
both("order-row-6-rejected-before-7a", lambda gv: S(light_item(gv), verdict(rcid=P),
                                                     tree={".ai-review/%s/REJECTED" % WID: "rejected\n"}))
both("order-row-5-bound-before-8", lambda gv: S(light_item(gv, BOUND), verdict(rbid=B, rbase=BASE)))

# a repository root that is a subdirectory of the working directory: the paths the rows read and
# print are relative to it
def subdir(s):
    s.files = {("sub/" + k if not k.startswith("@") else k): v for k, v in s.files.items()}
    s.chmod = {"sub/" + k: v for k, v in (s.chmod or {}).items()} or None
    return s


for tag, s in (("content", S(light_item("2.2", CONSUMED_P), verdict(rcid=P))),
               ("unbound", S(light_item("2.2"), verdict())),
               ("no-feedback", S(light_item("2.1"), None)),
               ("guard", S(light_item("2.2", CONSUMED_P), verdict(rcid=P), bundle_files={}))):
    s = subdir(s)
    add("steps", "edge-root-subdir-%s" % tag, ["sub", s.state, WID, ALL_STEPS], s.files, s.repo, s.chmod)
    add("decide", "edge-root-subdir-%s" % tag, ["sub", s.state, WID], s.files, s.repo, s.chmod)

# ================================================================== the steps: order, memo, fresh context
SINGLE = [("8a-alone", [{"row": "8a", "call": "predicate"}]), ("8-alone", [{"row": "8", "call": "predicate"}]),
          ("9-alone", [{"row": "9", "call": "predicate"}]),
          ("order-reversed", [{"row": r, "call": "predicate"} for r in ("9", "8a", "8", "7a")]),
          ("fb-twice", [{"row": "7a", "call": "fb"}, {"row": "8", "call": "fb"}]),
          ("fb-undeclared-row", [{"row": "9", "call": "fb"}, {"row": "7", "call": "round"}]),
          ("round-at-row-5", [{"row": "5", "call": "round"}])]
for kl, fb, bfiles in (("guard", verdict(rcid=P), {}), ("unbound", verdict(), "@good"),
                       ("acceptance", verdict(rcid=C64), "@good"), ("content", verdict(rcid=P), "@good")):
    for sl, st in SINGLE:
        steps("single-%s-%s" % (kl, sl), S(light_item("2.2", CONSUMED_P if kl != "unbound" else "@absent"), fb,
                                         bundle_files=bfiles), st)

# ================================================================== evaluate_catalogue
for tag, s in (("content", S(light_item("2.2", CONSUMED_P), verdict(rcid=P))),
               ("durable", S(full_item("2.1", BASE, plan_review_binding=CONSUMED_C), verdict(rcid=C64), full=True)),
               ("guard", S(light_item("2.2", CONSUMED_P), verdict(rcid=P), bundle_files={})),
               ("unbound", S(light_item("2.2"), verdict())),
               ("no-feedback", S(light_item("2.1"), None)),
               ("refused", S(light_item("2.2", layout="flat"), verdict())),
               ("acceptance", S(light_item("2.2", CONSUMED_P), verdict(rcid=C64)))):
    add("evaluate", tag, [".", s.state, WID], s.files, s.repo, s.chmod)


# ================================================================== the item's id field, the base read, a BOM
# the item's `work_item_id` field differs from its state key: the acceptance and the binding are
# handed the key (`ctx.work_item_id`), never the field
# (the legacy marker's durable check compares the verdict's `Work item:` with the id)
both("id-field-wrong-other-durable-legacy", lambda gv: S(
    full_item(gv, BASE, plan_review_binding=PUBLISHED_P_LEGACY, work_item_id="other"), verdict(), full=True))
# the same item with the field wrong only in the argument: the state file on disk names the item by
# its key, so the plan-stage content id (computed from the file) does not refuse, and the acceptance's
# durable check compares the verdict with the id it is handed
both("id-field-wrong-other-argument-only-durable-legacy", lambda gv: S(
    full_item(gv, BASE, plan_review_binding=PUBLISHED_P_LEGACY, work_item_id="other"), verdict(), full=True,
    state_file=dumps(state_of(full_item(gv, BASE, plan_review_binding=PUBLISHED_P_LEGACY)))), versions=("2.2",))
for rl, rec, fb in (("bundle", "@absent", verdict(rbid=B, rbase=BASE)),
                    ("content", CONSUMED_P, verdict(rcid=P))):
    both("id-field-wrong-other-%s" % rl, lambda gv, rec=rec, fb=fb: S(
        light_item(gv, rec, work_item_id="other"), fb), with_steps=rl == "bundle")
# row 8a reads the item's base_commit only when it answers: no record, no feedback, no base_commit
both("base-absent-no-feedback", lambda gv: S(light_item(gv, base_commit="@absent"), None))
both("base-absent-unbound-other-wi", lambda gv: S(light_item(gv, base_commit="@absent"), verdict(wi="other")),
     with_steps=False)
# a BOM before `Status:` on line 1: the status is not parsed (None), the acceptance refuses
both("fb-bom-status-line-1", lambda gv: S(light_item(gv), "\ufeffStatus: REVISE\nReviewed bundle ID: %s\n"
                                           "Reviewed base commit: %s\nWork item: wi\n" % (B, BASE)))
both("fb-bom-status-line-1-durable", lambda gv: S(
    full_item(gv, BASE, plan_review_binding=CONSUMED_C), "\ufeffStatus: REVISE\nWork item: wi\n%s %s\n" % (
        fp.FEEDBACK_REVIEW_CONTENT_ID_LABEL, C64), full=True), with_steps=False)

# ================================================================== the steps shim's domain
for dl, wid, st in (("null-id-round", None, [{"row": "7a", "call": "round"}]),
                    ("null-id-predicate-8a", None, [{"row": "9", "call": "predicate"}, {"row": "8a", "call": "predicate"}]),
                    ("null-row-predicate", WID, [{"row": None, "call": "predicate"}]),
                    ("unknown-row-predicate", WID, [{"row": "7a", "call": "fb"}, {"row": "zz", "call": "predicate"}]),
                    ("pending-row-predicate", WID, [{"row": "16a", "call": "predicate"}]),
                    ("unknown-call", WID, [{"row": "7a", "call": "parse"}]),
                    ("row-int", WID, [{"row": 7, "call": "fb"}]),
                    ("step-no-call", WID, [{"row": "7a"}]),
                    ("id-int", 7, [{"row": "7a", "call": "fb"}]),
                    ("steps-not-list", WID, {"row": "7a", "call": "fb"})):
    s = S(light_item("2.2"), verdict(rbid=B, rbase=BASE))
    add("steps", "wrong-domain-%s" % dl, [".", s.state, wid, st], s.files, s.repo, s.chmod)
s = S(light_item("2.2"), verdict(rbid=B, rbase=BASE))
add("steps", "edge-domain-null-id-fb", [".", s.state, None, [{"row": "8", "call": "fb"}]], s.files, s.repo)

# ================================================================== the registered divergences (pins)
# Python reads these files with `json.loads`; the Rust readers refuse a float (DIV-FLOAT), a lone
# surrogate escape (DIV-LONE-SURROGATE) and more than 1,000 levels (DIV-NESTING). Each `*-divergence`
# case names its defects.toml entry; `parity.py record-rust` writes its `expected-rust/`.
FLOAT, LONE, NESTING = "DIV-FLOAT", "DIV-LONE-SURROGATE", "DIV-NESTING"


def with_member(text, member):
    """The JSON object `text` with one more member (its last `}` replaced)."""
    body = text.rstrip("\n")
    assert body.endswith("}")
    return body[:-1] + ", " + member + "}\n"


def nest(levels):
    """A member whose value is `levels - 1` nested lists: the object holding it makes `levels`."""
    return '"x": ' + "[" * (levels - 1) + "]" * (levels - 1)


def pin(fam, label, s, defect, args=None):
    add(fam, label, args or [".", s.state, s.wid], s.files, s.repo, s.chmod)
    if defect:
        DEFECT["p5b2-%s-%s" % (fam, label)] = defect


# (1) the state file on disk (the argument clean), read by `resolve_feedback_dir` in row 7a's fb
# (no record: the publication status reads no file); a bundle REVISE, Python's row 8
CLEAN_TEXT = dumps(state_of(light_item("2.2")))
for sl, text, defect in (
        ("float", with_member(CLEAN_TEXT, '"x": 1.5'), FLOAT),
        ("nan", with_member(CLEAN_TEXT, '"x": NaN'), FLOAT),
        ("exponent", with_member(CLEAN_TEXT, '"x": 1e3'), FLOAT),
        ("negative-infinity", with_member(CLEAN_TEXT, '"x": -Infinity'), FLOAT),
        ("lone-surrogate", with_member(CLEAN_TEXT, '"x": "\\ud800"'), LONE),
        ("lone-surrogate-key", with_member(CLEAN_TEXT, '"\\ud800": 1'), LONE),
        ("nesting-1001-levels", with_member(CLEAN_TEXT, nest(1001)), NESTING),
        ("nesting-900-levels", with_member(CLEAN_TEXT, nest(900)), None),
        ("nesting-128-levels", with_member(CLEAN_TEXT, nest(128)), None),
        # Python refuses these itself (`condition_refused` at row 7a); Rust raises the reader's refusal
        ("top-level-float", "1.5\n", FLOAT),
        ("top-level-lone-surrogate", '"\\ud800"\n', LONE),
        ("layout-float", CLEAN_TEXT.replace('"feedback_layout": "scoped"', '"feedback_layout": 1.0'), FLOAT)):
    assert text != CLEAN_TEXT
    pin("decide", "state-file-%s%s" % (sl, "-divergence" if defect else ""),
        S(light_item("2.2"), verdict(rbid=B, rbase=BASE), state_file=text), defect)

# (2) with a binding record, the publication status (P5a's row 5) reads the registry, the declared
# artifacts and the mapping: the docs fixture, a CONSUMED record, a content REVISE (Python's row 8)
REC_FILES = (("registry", REGISTRY_PATH), ("artifacts", "docs/ai-workflow/registry/%s-artifacts.json" % WID),
             ("mapping", "docs/ai-workflow/requirements/%s-mapping.json" % WID))
REC_KINDS = (("float", '"x": 1.5', FLOAT), ("lone-surrogate", '"x": "\\ud800"', LONE),
             ("nesting-1001-levels", nest(1001), NESTING), ("nesting-128-levels", nest(128), None))


def rec_scenario(rel, member):
    return S(full_item("2.2", BASE, plan_review_binding=CONSUMED_P), verdict(rcid=P), full=True,
             tree={"@unstaged": {rel: with_member(DOCS[rel], member)}})


REC_CLI = []
for fl, rel in REC_FILES:
    for kl, member, defect in REC_KINDS:
        label = "rec-%s-%s%s" % (fl, kl, "-divergence" if defect else "")
        pin("decide", label, rec_scenario(rel, member), defect)
        if defect and fl == "registry":
            # through the operation the CLI runs (the state read from the file), root "." (the
            # Rust refusal names the registry's path, absolute at the CLI)
            pin("op", label, rec_scenario(rel, member), defect, args=[".", None, None])
        elif defect:
            REC_CLI.append((label, rec_scenario(rel, member), defect))

# (3) the state file on disk with a binding record: row 5's plan-stage content id reads it first.
# At `decide` (the argument clean) Python answers row 8; through the operation the CLI runs (the
# state read from the file, root ".") the Rust state read refuses first (`state_unreadable`, a
# message naming the file by its relative path) where Python answers row 8.
REC_STATE_FLOAT = with_member(dumps(state_of(full_item("2.2", BASE, plan_review_binding=CONSUMED_P))), '"x": 1.5')


def rec_state_scenario():
    return S(full_item("2.2", BASE, plan_review_binding=CONSUMED_P), verdict(rcid=P), full=True,
             state_file=REC_STATE_FLOAT)


pin("decide", "rec-state-file-float-divergence", rec_state_scenario(), FLOAT)
pin("op", "state-file-float-divergence", rec_state_scenario(), FLOAT, args=[".", None, None])


# ================================================================== CLI end to end
def e2e(name, s, argv=("next-action",), internal=False, defect=None, normalize=()):
    CLI.append(("p5b2-e2e-" + name, list(argv), s, internal))
    if defect:
        DEFECT["p5b2-e2e-" + name] = defect
    if normalize:
        CLI_NORMALIZE["p5b2-e2e-" + name] = list(normalize)


CLI_NORMALIZE = {}
for label, s, defect in REC_CLI:
    e2e(label, s, defect=defect)
# the state file: the CLI fails closed (exit 3): slice P3's state read refuses first in Rust
# (`state_unreadable`) where Python answers (exit 0). The registry is corrupt only to give Python's
# side a path for the tmp-paths normalizer (row 5's refusal names it by its absolute path); the
# divergence itself, Python's row 8 against the refusal, is `p5b2-op-state-file-float-divergence`.
e2e("state-file-float-divergence", S(
    full_item("2.2", BASE, plan_review_binding=CONSUMED_P), verdict(rcid=P), full=True,
    tree={"@unstaged": {REGISTRY_PATH: "{bad\n"}}, state_file=REC_STATE_FLOAT),
    defect=FLOAT, normalize=[{"name": "tmp-paths", "where": "stdout:re:."}])


e2e("content", S(light_item("2.2", CONSUMED_P), verdict(rcid=P)))
e2e("durable", S(full_item("2.2", BASE, plan_review_binding=CONSUMED_C), verdict(rcid=C64), full=True))
e2e("guard-7a", S(light_item("2.1", CONSUMED_P), verdict(rcid=P), bundle_files={}))
e2e("unbound-8a", S(light_item("2.2"), verdict()))
e2e("no-feedback-9", S(light_item("2.2"), None))
e2e("refused", S(light_item("2.2", layout="flat"), verdict()))
e2e("named-expect", S(light_item("2.2"), verdict(rbid=B, rbase=BASE)),
    ("next-action", "--work-item", WID, "--expect-state-identity",
     __import__("workflow_protocol").state_identity(WID, state_of(light_item("2.2")))))
e2e("fb-directory-internal", S(light_item("2.2"), {"dir": True}), internal=True)


# ================================================================== writing
def write_tree(d, files, repo):
    """input/ for the case, and the repo fixture with any `@unstaged` overlay."""
    repo = copy.deepcopy(repo)
    files = dict(files)
    unstaged = files.pop("@unstaged", None)
    if unstaged:
        repo["unstaged"] = unstaged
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
        if cid in DEFECT:
            case["defect"] = DEFECT[cid]
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    script = "{WF}/scripts/workflow_protocol.py"
    for cid, argv, s, internal in CLI:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        python = ["{PYTHON}", "-c", P8.RUNNER, script] if internal else ["{PYTHON}", script]
        case = {
            "id": cid, "kind": "cli", "description": cid[len("p5b2-e2e-"):],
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
        if s.chmod:
            case["chmod"] = s.chmod
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    write(OUT)
    by = {}
    for c in cases:
        by[c[1]] = by.get(c[1], 0) + 1
    by["e2e"] = len(CLI)
    print(len(cases) + len(CLI), by)
