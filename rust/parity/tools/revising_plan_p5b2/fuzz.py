#!/usr/bin/env python3
"""Bounded differential fuzz of the slice P5b-2 functions: Python in process, Rust through the parity
shim ({PARITY_RUST_TARGET or rust/target/debug}/workflow-core-parity-shim, built first), both under
the harness's hermetic git environment, in directories under TMPDIR (absolute `repo_root`s). N is at
most 20,000. Families:

- `decide`: `p5b2_decide` over random `REVISING_PLAN` items (mostly; other plan phases and `gv`s at a
  rate), with or without the plan documents committed (so the publication status is any of the
  `REVISING_PLAN` ones), random `plan_review_binding` records, feedback layouts, feedback files
  (each verdict field drawn from its member, near misses and absence; CRLF, empty, not UTF-8, a
  directory, the flat layout), plan bundles (the manifest's own id, each manifest field wrong or
  absent, none, tampered, an extra entry) and REJECTED markers.
- `steps`: `p5b2_row_steps` over the same trees (other phases only `PLANNING`/`AMENDING_PLAN`: a
  ready phase's publication status holds an exception object the memo view cannot serialize): random
  sequences of `fb`, `_apply_plan_round` and row predicates at rows 7a, 8, 8a and 9 (and, at a rate,
  the ported rows 5, 6 and 7, which do not declare the calls).

The oracle is exact (P5a's): the Python side runs with every row `PENDING_ROWS` lists (read from
`protocol_rows.rs`) patched to raise the registry's `NotImplementedError`, so every Rust frame must
equal that patched Python frame byte for byte; whenever Rust answers JSON, the unpatched Python must
give the same frame too. Run it under the D-013 memory cap, wrapped in `timeout`.
Usage: fuzz.py FAMILY N SEED"""
import json, os, pathlib, random, re, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path[:0] = [str(REPO / "scripts"), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_state as ws  # noqa: E402
import workflow_fingerprint as fp  # noqa: E402
import workflow_gate_policy as gp  # noqa: E402
import workflow_test_harness as th  # noqa: E402
import parity_wrappers as w  # noqa: E402
import parity as harness  # noqa: E402
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug"))) / "workflow-core-parity-shim")
fam, N, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
assert N <= 20000
rnd = random.Random(seed)
STATE = ws.DEFAULT_STATE_PATH.as_posix()
PENDING = dict(re.findall(r'\("([0-9a-z]+)", "(P5[a-z0-9-]+)"\)',
                         (REPO / "rust/crates/workflow-core/src/protocol_rows.rs").read_text()))
assert PENDING and set(PENDING) <= set(p.ROWS_BY_ID), sorted(PENDING)
ORIGINAL = {rid: p.ROWS_BY_ID[rid].predicate for rid in PENDING}


def patch_pending(on):
    for rid, slice_ in PENDING.items():
        if on:
            def raiser(ctx, rid=rid, slice_=slice_):
                raise NotImplementedError(f"workflow_protocol._row_{rid} is not ported (step 6, slice {slice_})")
            p.ROWS_BY_ID[rid].predicate = raiser
        else:
            p.ROWS_BY_ID[rid].predicate = ORIGINAL[rid]


TMP = pathlib.Path(tempfile.mkdtemp(prefix="fuzz-p5b2-"))
HOME = TMP / "home"
HOME.mkdir()
(HOME / "empty-gitconfig").write_bytes(b"")
ENV = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(HOME), "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8",
       "TZ": "UTC", "PYTHONHASHSEED": "0", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": str(HOME / "empty-gitconfig"),
       "GIT_AUTHOR_NAME": "Parity", "GIT_AUTHOR_EMAIL": "parity@example.invalid",
       "GIT_COMMITTER_NAME": "Parity", "GIT_COMMITTER_EMAIL": "parity@example.invalid",
       "GIT_AUTHOR_DATE": harness.FIXED_DATE, "GIT_COMMITTER_DATE": harness.FIXED_DATE,
       "GIT_TERMINAL_PROMPT": "0", "GIT_CEILING_DIRECTORIES": str(TMP)}
os.environ.clear()
os.environ.update(ENV)


def pyframe(fn, args, kwargs):
    gp.clear_caches()
    try:
        r = fn(*args, **kwargs)
        if isinstance(r, str):
            return b"#str\n" + r.encode()
        return b"#json\n" + json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
    except Exception as e:
        return b"#exception\n" + ("%s: %s" % (type(e).__name__, e)).encode("utf-8", "replace")


def rsframe(op, args, kwargs, cwd):
    r = subprocess.run([SHIM], input=json.dumps({"op": op, "args": args, "kwargs": kwargs}).encode(),
                       capture_output=True, timeout=60, cwd=cwd, env=ENV)
    return r.stdout


def put(root, rel, content):
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, dict):
        path.mkdir(exist_ok=True)
    elif isinstance(content, bytes):
        path.write_bytes(content)
    else:
        with open(path, "w", encoding="utf-8", newline="") as handle:
            handle.write(content)


# ------------------------------------------------------------------ the two repository templates
WID = "wi"
REGISTRY = "docs/ai-workflow/registry/%s-registry.json" % WID
with th.ScratchRepo() as scratch:
    scratch.write_plan_docs(work_item_id=WID)
    DOCS = {q.relative_to(scratch.root).as_posix(): q.read_text() for q in sorted(scratch.root.rglob("*"))
            if q.is_file() and q.relative_to(scratch.root).as_posix().startswith("docs/")}
_art = "docs/ai-workflow/registry/%s-artifacts.json" % WID
_a = json.loads(DOCS[_art])
_a["plan_stage"]["excluded_prefixes"][".ai-review/"] = "review bundles and feedback, never design content"
DOCS[_art] = json.dumps(_a) + "\n"
TEMPLATES = {}
for name, files in (("light", {"f-base": "base\n"}), ("docs", DOCS)):
    t = TMP / ("template-" + name)
    t.mkdir()
    built = harness.build_repo("fuzz", harness.parse_repo(
        "fuzz", {"commits": [{"id": "base", "message": "c\n", "files": files}]}), t, ENV)
    TEMPLATES[name] = (t, built["head"])
DOCS_BASE = TEMPLATES["docs"][1]
LIGHT_BASE = "0123456789abcdef0123456789abcdef01234567"


def full_item(gv, **extra):
    it = ws.default_work_item(
        work_item_id=WID, work_item_type="process", work_item_kind="process",
        plan_path="docs/ai-workflow/WORKFLOW_V2_PLAN.md", registry_path=REGISTRY,
        mapping_path="docs/ai-workflow/requirements/%s-mapping.json" % WID,
        base_commit=DOCS_BASE, governing_workflow_version=gv, plan_revision=1, last_transition="t0")
    it["phase"] = "REVISING_PLAN"
    it["state_revision"] = 1
    it.update(extra)
    return it


(TEMPLATES["docs"][0] / STATE).write_text(json.dumps(th.base_state(wi=full_item("2.2"))))
P, _ = fp.compute_review_content_id_plan_stage_for_work_item(TEMPLATES["docs"][0], WID)
(TEMPLATES["docs"][0] / STATE).unlink()
C64, D64 = "c" * 64, "d" * 64

# ------------------------------------------------------------------ the vocabulary
GVS = ["2.1", "2.2"]
GV_OTHER = ["1", "2.2 ", "9.9"]
PHASE_OTHER = ["PLANNING", "AMENDING_PLAN", "AWAITING_LOCAL_PLAN_REVIEW", "APPLYING_REVIEW_FEEDBACK"]


def cons(rcid, legacy=False):
    return {"review_content_id": None if legacy else rcid, "plan_revision": 1, "legacy": legacy}


def rec(status, c=None, pub=None, bnd=None, at="t0"):
    return {"status": status, "at": at, "consumed": c, "published": pub, "bound": bnd}


PUB = {"review_content_id": P, "plan_revision": 1}
RECORDS = ["@absent"] * 4 + [rec("CONSUMED", cons(P))] * 6 + [
    rec("CONSUMED", cons(C64)), rec("CONSUMED", cons(C64)), rec("CONSUMED", cons(None, True)),
    rec("CONSUMED", cons(None, True)), rec("PUBLISHED", cons(C64), PUB), rec("PUBLISHED", None, PUB),
    rec("PUBLISHED", cons(None, True), PUB)]
BAD_RECORDS = [rec("BOUND", cons(C64), PUB, {"review_content_id": P, "bundle_id": D64, "plan_revision": 1}),
               None, {}, "CONSUMED", rec("consumed", cons(P)), rec("CONSUMED", cons(P.upper()))]
STATUSES = ["REVISE"] * 10 + ["APPROVE", "BLOCK", "revise", "REVISE ", "REVISED", None]
NAMES = [WID] * 4 + [None, None, "WI", "other", "w", "wi2", "wi "]
RCIDS = [P, P, C64, None, None, P.upper(), "g" * 64, P[:-1]]
RBASE = ["@base", "@base", None, "f" * 40, "@BASE"]
LAYOUTS = ["scoped"] * 6 + ["@absent"] * 3 + ["flat", 1]


def verdict(base):
    lines = ["# Review Decision", ""]
    status = rnd.choice(STATUSES)
    if status is not None:
        lines += ["Status: " + status, ""]
    rbid = rnd.choice(["@bid", "@bid", None, D64, "@BID"])
    if rbid is not None:
        lines.append("Reviewed bundle ID: " + rbid)
    rbase = rnd.choice(RBASE)
    if rbase is not None:
        lines.append("Reviewed base commit: " + {"@base": base, "@BASE": base.upper()}.get(rbase, rbase))
    name = rnd.choice(NAMES)
    if name is not None:
        lines.append("Work item: " + name)
    rcid = rnd.choice(RCIDS)
    if rcid is not None:
        lines.append(fp.FEEDBACK_REVIEW_CONTENT_ID_LABEL + " " + rcid)
    rnd.shuffle(lines[2:])
    lines += ["", "## Blocking findings", "", "- a finding", ""]
    text = "\n".join(lines)
    k = rnd.random()
    if k < 0.05:
        text = text.replace("\n", "\r\n")
    elif k < 0.07:
        text = ""
    return text


def manifest(base, rcid):
    fields = {"stage": "plan", "work_item_id": WID, "base_commit": base, "plan_revision": "1",
              "bundle_id": "0" * 64, "review_content_id": rcid}
    if rnd.random() < 0.2:
        k = rnd.choice(sorted(fields))
        fields[k] = rnd.choice([None, "other", "implementation", C64, "f" * 40, "2"])
    return "# Review bundle manifest\n\n" + "".join("%s: %s\n" % (k, v) for k, v in fields.items() if v is not None)


def gen_tree(phase_other=PHASE_OTHER):
    full = rnd.random() < 0.3
    tdir, _ = TEMPLATES["docs" if full else "light"]
    gv = rnd.choice(GVS) if rnd.random() < 0.93 else rnd.choice(GV_OTHER)
    base = DOCS_BASE if full else LIGHT_BASE
    if full:
        it = full_item(gv)
    else:
        it = th.base_work_item(phase="REVISING_PLAN", governing_workflow_version=gv, state_revision=1,
                               base_commit=base, work_item_id=WID)
    if rnd.random() < 0.07:
        it["phase"] = rnd.choice(phase_other)
    r = rnd.choice(RECORDS) if rnd.random() < 0.93 else rnd.choice(BAD_RECORDS)
    if r != "@absent":
        it["plan_review_binding"] = r
    else:
        it.pop("plan_review_binding", None)
    layout = rnd.choice(LAYOUTS)
    if layout != "@absent":
        it["feedback_layout"] = layout
    if rnd.random() < 0.03:
        it.pop("base_commit")
    state = th.base_state(wi=it)
    state["active_work_item_id"] = WID
    SEQ[0] += 1
    root = TMP / ("t%d" % SEQ[0])
    shutil.copytree(tdir, root, symlinks=True)
    if rnd.random() < 0.95:
        put(root, STATE, json.dumps(state))
    if full and rnd.random() < 0.15:
        put(root, REGISTRY, json.dumps({"work_item_id": WID, "plan_revision": 2, "checkpoints": []}))
    if full and rnd.random() < 0.1:
        put(root, "docs/ai-workflow/WORKFLOW_V2_PLAN.md", "edited\n")
    bundle = root / ".ai-review" / WID / "current"
    k = rnd.random()
    bid = D64
    if k < 0.85:
        put(bundle, "REVIEW_REQUEST.md", "# Review request\n")
        if rnd.random() < 0.05:
            put(bundle, rnd.choice(["x.md", "files/a b", "é.md"]), "x\n")
        if rnd.random() < 0.92:
            man = manifest(base, rnd.choice([P, P, P, C64]))
            put(bundle, "MANIFEST.md", man)
            try:
                bid = fp.compute_bundle_id(bundle)[0]
                put(bundle, "MANIFEST.md", man.replace("bundle_id: " + "0" * 64, "bundle_id: " + bid))
            except Exception:  # noqa: BLE001
                pass
        if rnd.random() < 0.05:
            put(bundle, "REVIEW_REQUEST.md", "tampered\n")
    text = verdict(base).replace("@bid", bid).replace("@BID", bid.upper())
    k = rnd.random()
    where = ".ai-review/%s/feedback/REVIEW_FEEDBACK.md" % WID if k < 0.75 else ".ai-review/feedback/REVIEW_FEEDBACK.md" \
        if k < 0.88 else None
    if where is not None:
        k = rnd.random()
        put(root, where, {} if k < 0.02 else b"Status: REVISE\n\xff\n" if k < 0.04 else text)
    if rnd.random() < 0.03:
        put(root, ".ai-review/%s/REJECTED" % WID, "rejected\n")
    return root, state


SEQ = [0]
ROWS = ["7a", "8", "8a", "9"]


def gen_decide():
    root, state = gen_tree()
    return w.p5b2_decide, "protocol.p5b2_decide", [str(root), state, WID if rnd.random() < 0.5 else None], {}, root


def gen_steps():
    # the op's domain: a non-ready phase (a ready phase's publication status may hold an exception
    # object, which the memo view cannot serialize) and ported rows
    root, state = gen_tree(["PLANNING", "AMENDING_PLAN"])
    steps = []
    for _ in range(rnd.randrange(1, 7)):
        row = rnd.choice(ROWS) if rnd.random() < 0.93 else rnd.choice(["5", "6", "7"])
        steps.append({"row": row, "call": rnd.choice(["fb", "round", "round", "predicate", "predicate"])})
    return w.p5b2_row_steps, "protocol.p5b2_row_steps", [str(root), state, WID, steps], {}, root


GEN = {"decide": gen_decide, "steps": gen_steps}[fam]
bad, kinds, unported = [], {}, 0


def flush(batch):
    global unported
    with ThreadPoolExecutor(4) as ex:
        got = list(ex.map(lambda b: rsframe(b[1], b[2], b[3], str(b[4])), batch))
    for (fn, op, args, kwargs, root, want, want_real), rs in zip(batch, got):
        head = want.split(b"\n", 1)
        body = head[1] if len(head) > 1 else b""
        m = re.search(rb'"row":"([0-9a-z]+)"', body) if head[0] == b"#json" and fam == "decide" else None
        key = head[0] + b" " + (m.group(1) if m else body[:24].split(b":")[0])
        kinds[key] = kinds.get(key, 0) + 1
        if fam == "steps" and head[0] == b"#json":
            for st in json.loads(body)["steps"]:
                k = ("match:%s" % (st["match"] or {}).get("reason", {}).get("code") if "match" in st else
                     "round:%s:%s" % (st["mode"], (st["binding"] or {}).get("kind")) if "mode" in st else
                     next(iter(st)))
                kinds[k.encode()] = kinds.get(k.encode(), 0) + 1
        if want != want_real:
            unported += 1
        if rs != want:
            bad.append(("exact", op, args, kwargs, want[:400], rs[:400]))
        elif rs.startswith(b"#json") and rs != want_real:
            bad.append(("decided where Python differs", op, args, kwargs, want_real[:400], rs[:400]))


try:
    batch = []
    for _ in range(N):
        fn, op, args, kwargs, root = GEN()
        patch_pending(True)
        try:
            want = pyframe(fn, args, kwargs)
        finally:
            patch_pending(False)
        want_real = pyframe(fn, args, kwargs)
        batch.append((fn, op, args, kwargs, root, want, want_real))
        if len(batch) >= 100:
            flush(batch)
            for b in batch:
                harness.restore_permissions(b[4])
                shutil.rmtree(b[4], ignore_errors=True)
            batch = []
    if batch:
        flush(batch)
finally:
    harness.restore_permissions(TMP)
    shutil.rmtree(TMP, ignore_errors=True)
print(fam, "inputs", N, "seed", seed, "past the boundary (patched Python differs from the real one)", unported,
      "mismatches", len(bad))
print("outcome kinds:", {k.decode("utf-8", "replace")[:60]: v for k, v in sorted(kinds.items())})
for b in bad[:5]:
    print(b)
