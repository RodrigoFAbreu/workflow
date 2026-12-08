#!/usr/bin/env python3
"""Bounded differential fuzz of the slice P5a functions: Python in process, Rust through the parity
shim ({PARITY_RUST_TARGET or rust/target/debug}/workflow-core-parity-shim, built first), both under
the harness's hermetic git environment, in directories under TMPDIR (absolute `repo_root`s). N is at
most 20,000. Families:

- `decide`: random states (one to three items; phases, `gv`s, plan-review binding records, registry
  paths and snapshot fields drawn from the real vocabulary and its near misses), configs, REJECTED
  markers, with or without a repository, random `work_item_id` and `expect_state_identity` (the
  current identity, a stale one, near misses).
- `context`: random `_Context.call` step sequences (rows, declared and undeclared functions, keys,
  values, declared, undeclared and builtin exceptions, `memo_value` probes).
- `method`: `base_commit`, `registry()`, `regenerate_implementation_command()` over random items and
  registry files.

The oracle is exact: the Python side runs with every row `PENDING_ROWS` lists (read from
`protocol_rows.rs`) patched to raise the registry's `NotImplementedError`, which is the slice's own
claim (a P5a decision where a P5a row matches first, else the first unported row's error), so every
Rust frame must equal that patched Python frame byte for byte. A second check: whenever Rust answers
JSON, the unpatched Python must give the same frame (Rust never decides where Python would not).

The generators write no float and no lone surrogate (`DIV-FLOAT`, `DIV-LONE-SURROGATE`) and nothing
deep. Run it under the D-013 memory cap, wrapped in `timeout`.
Usage: fuzz.py FAMILY N SEED"""
import json, os, pathlib, random, re, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path[:0] = [str(REPO / "scripts"), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_state as ws  # noqa: E402
import workflow_gate_policy as gp  # noqa: E402
import workflow_test_harness as th  # noqa: E402
import parity_wrappers as w  # noqa: E402
import parity as harness  # noqa: E402
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug"))) / "workflow-core-parity-shim")
fam, N, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
assert N <= 20000
rnd = random.Random(seed)
BIG = 10 ** 30
STATE = ws.DEFAULT_STATE_PATH.as_posix()
CONFIG = ws.DEFAULT_CONFIG_PATH.as_posix()
PENDING = dict(re.findall(r'\("([0-9a-z]+)", "(P5[a-z0-9-]+)"\)',
                         (REPO / "rust/crates/workflow-core/src/protocol_rows.rs").read_text()))
assert PENDING and set(PENDING) <= set(p.ROWS_BY_ID), sorted(PENDING)
ORIGINAL = {rid: p.ROWS_BY_ID[rid].predicate for rid in PENDING}


def patch_pending(on):
    """Make each pending row raise the Rust registry's message (on) or restore it (off)."""
    for rid, slice_ in PENDING.items():
        if on:
            def raiser(ctx, rid=rid, slice_=slice_):
                raise NotImplementedError(f"workflow_protocol._row_{rid} is not ported (step 6, slice {slice_})")
            p.ROWS_BY_ID[rid].predicate = raiser
        else:
            p.ROWS_BY_ID[rid].predicate = ORIGINAL[rid]


TMP = pathlib.Path(tempfile.mkdtemp(prefix="fuzz-p5a-"))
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


PHASES = sorted(ws.KNOWN_PHASES)
PHASE_MISSES = ["planning", "PLANNING ", "PLANNING\n", "", "ＰLANNING", "PLAN", None, 1, True, ["PLANNING"], {}, BIG]
GVS = ["1", "2.1", "2.2"]
GV_MISSES = ["9.9", "2.2 ", " 2.2", "2.2\n", "2.10", "", "２.２", "v2.2", "1.0", None, 1, 2, True, ["2.2"], {}, BIG]
IDS = ["wi", "wi", "wi", "other", "a1", "WI", "a b", "é", "wi\n", "", "w" * 65]
ID_MISSES = [None, None, None, 1, True, 0, ["wi"], {}, BIG, "wi ", "w"]
AT = "2000-01-01T00:00:00Z"
RECORDS = [
    {"status": "BOUND", "at": AT, "consumed": None, "published": None,
     "bound": {"plan_revision": 1, "review_content_id": "a" * 64, "bundle_id": "b" * 64}},
    {"status": "PUBLISHED", "at": AT, "consumed": None, "bound": None,
     "published": {"plan_revision": 1, "review_content_id": "a" * 64}},
    {"status": "CONSUMED", "at": AT, "published": None, "bound": None,
     "consumed": {"plan_revision": 1, "review_content_id": "a" * 64, "legacy": False}},
    {"status": "BOGUS"}, [], "BOUND", 1, {},
]
WORDS = ["wi", "x", "", " ", "é", "PLANNING", "2.2", "status", " "]


def jv(depth=0):
    k = rnd.randrange(10 if depth < 2 else 7)
    if k < 3:
        return rnd.choice(WORDS)
    if k == 3:
        return None
    if k == 4:
        return rnd.choice([True, False])
    if k == 5:
        return rnd.choice([0, 1, 2, -1, BIG])
    if k == 6:
        return rnd.choice(PHASES)
    if k in (7, 8):
        return [jv(depth + 1) for _ in range(rnd.randrange(3))]
    return {rnd.choice(WORDS[:6]): jv(depth + 1) for _ in range(rnd.randrange(3))}


def write_tree(root, files):
    for rel, content in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, bytes):
            path.write_bytes(content)
        else:
            path.write_text(content, encoding="utf-8")


SEQ = [0]
TEMPLATE = None
FIX = {"commits": [{"id": "base", "message": "commit\n", "files": {"f-base": "base\n"}}]}


def fresh_root(repo):
    global TEMPLATE
    SEQ[0] += 1
    root = TMP / ("t%d" % SEQ[0])
    root.mkdir()
    if repo:
        if TEMPLATE is None:
            TEMPLATE = TMP / "template"
            TEMPLATE.mkdir()
            harness.build_repo("fuzz", harness.parse_repo("fuzz", FIX), TEMPLATE, ENV)
        shutil.copytree(TEMPLATE / ".git", root / ".git", symlinks=True)
    return root


def gen_item(wid):
    phase = rnd.choice(PHASES) if rnd.random() < 0.85 else rnd.choice(PHASE_MISSES)
    gv = rnd.choice(GVS) if rnd.random() < 0.88 else rnd.choice(GV_MISSES)
    item = th.base_work_item(work_item_id=wid, phase=phase, governing_workflow_version=gv, state_revision=1,
                             base_commit="0" * 40)
    if rnd.random() < 0.25:
        item["plan_review_binding"] = rnd.choice(RECORDS)
    if rnd.random() < 0.1:
        item["registry_path"] = rnd.choice(["reg.json", "missing.json", "", 3])
    for field in ("plan_approval", "technical_approval", "implementation_revision", "current_checkpoint_id",
                  "work_item_type", "plan_revision"):
        if rnd.random() < 0.1:
            item[field] = jv()
    if rnd.random() < 0.05:
        del item["phase"]
    if rnd.random() < 0.05:
        del item["governing_workflow_version"]
    return item


def gen_decide():
    n = rnd.choice([1, 1, 2, 3])
    wids = list(dict.fromkeys(rnd.choice(IDS) for _ in range(n)))
    items = {wid: gen_item(wid) for wid in wids}
    if rnd.random() < 0.03:
        items[wids[0]] = rnd.choice([[1], "x", None, 3, {}])
    state = th.base_state(**items)
    r = rnd.random()
    state["active_work_item_id"] = (rnd.choice(wids) if r < 0.6 else None if r < 0.85 else rnd.choice(ID_MISSES + ["gone"]))
    if rnd.random() < 0.03:
        del state["active_work_item_id"]
    if rnd.random() < 0.03:
        state["work_items"] = rnd.choice([None, [], "ab", {}])
    files = {}
    k = rnd.randrange(8)
    if k < 4:
        default = rnd.choice(GVS) if rnd.random() < 0.8 else rnd.choice(["2.2 ", "2.1\n", "", "２.２", "2"])
        files[CONFIG] = json.dumps({"schema_version": 1, "default_workflow_version": default,
                                    "supported_versions": ["1", "2.1", "2.2", default]})
    elif k == 4:
        files[CONFIG] = rnd.choice(["{bad", "[]", "null", "", json.dumps({"schema_version": 2})])
    if rnd.random() < 0.3:
        files[rnd.choice([".ai-review/wi/REJECTED", ".ai-review/REJECTED", ".ai-review/other/REJECTED"])] = rnd.choice(
            ["rejected\n", "", "  é \n"])
    if rnd.random() < 0.1:
        files["reg.json"] = rnd.choice(['{"plan_revision": 1}', "{bad", "[]", '{"plan_revision": 0}'])
    root = fresh_root(rnd.random() < 0.75)
    write_tree(root, files)
    r = rnd.random()
    wid = None if r < 0.6 else rnd.choice(wids) if r < 0.85 else rnd.choice(ID_MISSES)
    args = [str(root), state, wid]
    r = rnd.random()
    if r < 0.25:
        target = wid if wid is not None else state.get("active_work_item_id")
        try:
            expect = p.state_identity(target, state)
            k = rnd.randrange(5)
            expect = [expect, expect.upper(), expect + "\n", expect[:-1], " " + expect][k]
        except Exception:
            expect = "0" * 64
        args.append(expect)
    elif r < 0.35:
        args.append(rnd.choice(["0" * 64, "", 0, False, ["x"]]))
    return w.p5a_decide, "protocol.decide", args, {}, root


ROWS = list(p.ROW_IDS)
FUNCTIONS = sorted(p._CONDITION_FUNCTION_MODULES)
CLASSES = sorted({c for row in p.CONDITION_CALLS.values() for e in row for c in e["classes"]}) + [
    "CorruptJsonError", "InvalidWorkItemIdError"]
BUILTINS = ["ValueError", "TypeError", "AssertionError", "OSError", "NotImplementedError", "AttributeError"]


def gen_context():
    steps = []
    for _ in range(rnd.randrange(1, 9)):
        if rnd.random() < 0.15:
            steps.append({"memo_value": rnd.choice(FUNCTIONS + [""]), "key": rnd.choice([None, None, "plan", "k"])})
            continue
        r = rnd.random()
        row = rnd.choice(ROWS) if r < 0.92 else rnd.choice([None, "99", "7A", "7 ", ""])
        declared = [e["function"] for e in p.CONDITION_CALLS.get(row, [])] if isinstance(row, str) else []
        fn = rnd.choice(declared) if declared and rnd.random() < 0.8 else rnd.choice(FUNCTIONS + ["Load_config"])
        r = rnd.random()
        if r < 0.5:
            answer = {"value": jv()}
        elif r < 0.85:
            answer = {"raise": {"class": rnd.choice(CLASSES), "message": rnd.choice(WORDS)}}
        else:
            answer = {"raise": {"class": rnd.choice(BUILTINS), "message": rnd.choice(WORDS)}}
        step = {"row": row, "function": fn, "answer": answer}
        if rnd.random() < 0.4:
            step["key"] = rnd.choice(["plan", "implementation", "k", ""])
        steps.append(step)
    st = th.base_state(wi=th.base_work_item(phase="PLANNING", governing_workflow_version="2.2"))
    wid = "wi"
    if rnd.random() < 0.05:
        wid = rnd.choice([None, "other"])
    return w.p5a_context_call, "protocol._Context.call", [".", st, wid, steps], {}, None


def gen_method():
    item = th.base_work_item(phase="IMPLEMENTING", governing_workflow_version="2.2", base_commit="0" * 40)
    if rnd.random() < 0.5:
        item["registry_path"] = rnd.choice(["reg.json", "d/r.json", "missing.json", "", ".", "/nonexistent-p5a", 3,
                                            True, ["r"], None, "reg.json/", "d//r.json"])
    if rnd.random() < 0.5:
        item["implementation_revision"] = rnd.choice([None, 0, 1, 2, 3, -1, True, False, BIG, "2", [2]])
    if rnd.random() < 0.15:
        item["base_commit"] = rnd.choice([None, 5, "é", ["a"]])
    if rnd.random() < 0.05:
        del item["base_commit"]
    files = {}
    if rnd.random() < 0.6:
        files[rnd.choice(["reg.json", "d/r.json"])] = rnd.choice(['{"plan_revision": 1}', "[]", "null", "1", "{bad", "",
                                                                  b"\xff", "{}"])
    root = fresh_root(False)
    write_tree(root, files)
    method = rnd.choice(["base_commit", "registry", "regenerate_implementation_command"])
    wid = "wi" if rnd.random() < 0.95 else None
    return w.p5a_context_method, "protocol._Context.method", [str(root), th.base_state(wi=item), wid, method], {}, root


GEN = {"decide": gen_decide, "context": gen_context, "method": gen_method}[fam]
(TMP / "norepo").mkdir()
bad, kinds, unported = [], {}, 0


def flush(batch):
    global unported
    with ThreadPoolExecutor(4) as ex:
        got = list(ex.map(lambda b: rsframe(b[1], b[2], b[3], str(b[4] or TMP / "norepo")), batch))
    for (fn, op, args, kwargs, root, want, want_real), rs in zip(batch, got):
        head = want.split(b"\n", 1)
        key = head[0] + b" " + (head[1][:24].split(b":")[0] if len(head) > 1 else b"")
        kinds[key] = kinds.get(key, 0) + 1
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
                if b[4] is not None:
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
