#!/usr/bin/env python3
"""Bounded differential fuzz of the slice P3 functions: Python in process, Rust through the
parity shim ({PARITY_RUST_TARGET or rust/target/debug}/workflow-core-parity-shim, built first),
both under the harness's hermetic git environment, in directories under TMPDIR (absolute
`repo_root`s, so the two sides print the same paths). N is at most 20,000. Inputs that a
registered divergence describes (a float, NaN or Infinity in a JSON file: `DIV-FLOAT`) are
counted and skipped; the generators write no lone-surrogate escape and nothing deep.
Run it under the D-013 memory cap, wrapped in `timeout`.
Usage: fuzz.py FAMILY N SEED   (FAMILY: detail counts check read verify prove)"""
import json, os, pathlib, random, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_state as ws  # noqa: E402
import workflow_gate_policy as gp  # noqa: E402
import parity_wrappers as w  # noqa: E402
import parity as harness  # noqa: E402
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug"))) / "workflow-core-parity-shim")
fam, N, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
assert N <= 20000
rnd = random.Random(seed)
BIG = 10 ** 30
STATE, CONFIG, LOCK = ws.DEFAULT_STATE_PATH.as_posix(), ws.DEFAULT_CONFIG_PATH.as_posix(), ws.STATE_LOCK_PATH.as_posix()
RECORD, POLICY = ws.INSTALLATION_RECORD_PATH, "docs/ai-workflow/GATE_POLICY.json"

TMP = pathlib.Path(tempfile.mkdtemp(prefix="fuzz-p3-"))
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


# ------------------------------------------------------------------ value generators
WORDS = ["wi", "CP1", "COMPLETE", "IN_PROGRESS", "MILESTONE_COMPLETE", "IMPLEMENTING", "config_valid", "pass", "fail",
         "2.1", "2.2", "1", "", " ", "é２", "it's", "\U0001F600", "a b", "PLANNING", "review_round_counts"]


def jv(depth=0):
    k = rnd.randrange(12 if depth < 2 else 8)
    if k < 3:
        return rnd.choice(WORDS)
    if k == 3:
        return None
    if k == 4:
        return rnd.choice([True, False])
    if k == 5:
        return rnd.choice([0, 1, -1, 2, 7, BIG, -BIG])
    if k in (6, 7):
        return rnd.choice(["x", "s", "local", "external", "plan", "implementation", "status"])
    if k in (8, 9):
        return [jv(depth + 1) for _ in range(rnd.randrange(3))]
    return {rnd.choice(WORDS[:6] + ["a", "k", "status", "id"]): jv(depth + 1) for _ in range(rnd.randrange(3))}


def mutate(v, depth=0):
    """A random edit of a JSON value: replace, drop or add a key, or recurse."""
    r = rnd.random()
    if r < 0.15 or depth > 3:
        return jv()
    if isinstance(v, dict) and v:
        v = dict(v)
        key = rnd.choice(list(v))
        r2 = rnd.random()
        if r2 < 0.2:
            del v[key]
        elif r2 < 0.3:
            v[rnd.choice(WORDS)] = jv()
        else:
            v[key] = mutate(v[key], depth + 1)
        return v
    if isinstance(v, list) and v:
        v = list(v)
        i = rnd.randrange(len(v))
        v[i] = mutate(v[i], depth + 1)
        return v
    return jv()


def maybe(v, p=0.3):
    return mutate(v) if rnd.random() < p else v


def text_of(v):
    """JSON text of v, sometimes damaged (never a float: digits and punctuation only)."""
    t = json.dumps(v, ensure_ascii=rnd.random() < 0.5, indent=rnd.choice([None, 2]))
    r = rnd.random()
    if r < 0.05:
        i = rnd.randrange(len(t) + 1)
        t = t[:i] + rnd.choice(["{", "}", ",", "\"", "x", "é", "\n", "1"]) + t[i:]
    elif r < 0.08:
        t = t[:rnd.randrange(len(t) + 1)]
    return t


def is_float_text(t):
    if isinstance(t, (bytes, bytearray)):
        try:
            t = t.decode("utf-8")
        except UnicodeDecodeError:
            return False
    try:
        json.loads(t, parse_float=lambda s: (_ for _ in ()).throw(OverflowError()),
                   parse_constant=lambda s: (_ for _ in ()).throw(OverflowError()))
    except OverflowError:
        return True
    except Exception:
        return False
    return False


# ------------------------------------------------------------------ families
def cls(name, message):
    return {"class": name, "message": message}


CLASSES = ["CorruptJsonError", "CheckpointNotReachableError", "InvalidReviewRoundCountsError", "InvalidWorkItemIdError",
           "InvalidGatePolicyError", "ForgeError", "FeedbackLayoutUndecidableError", "ValueError", "TypeError",
           "KeyboardInterrupt", "OSError", "RuntimeError", "AttributeError", "Exception"]
TEXTS = ["", " ", "fatal: x\n", "　", "é", "a\nb", " \t\r\n", "it's \"q\"", "\x00", "\x85", " x "]


def gen_spec(depth=0):
    k = rnd.randrange(10)
    if k == 0:
        return None
    if k < 4:
        return cls(rnd.choice(CLASSES), rnd.choice(TEXTS + WORDS))
    if k < 8:
        d = {"returncode": rnd.choice([0, 1, 128, -9, -1, 255, 2 ** 31 - 1]),
             "cmd": [rnd.choice(["git", "ls", "", "é", "a b"]) for _ in range(rnd.randrange(4))]}
        r = rnd.random()
        if r < 0.4:
            d["stderr"] = rnd.choice(TEXTS) + rnd.choice(TEXTS)
        elif r < 0.8:
            d["stderr"] = {"bytes": "".join(chr(rnd.randrange(256)) for _ in range(rnd.randrange(6)))
                           if rnd.random() < 0.5 else rnd.choice([" ", "\n", "\x0b\x0c", "\xa0", "x ", "'", "\""])}
        if rnd.random() < 0.2:
            d["stdout"] = rnd.choice(TEXTS)
        return {"called_process": d}
    if k == 8 and depth == 0:
        return {"attach": gen_spec(1) or cls("ValueError", "v"), "attrs": {"binding": jv()}}
    return {"protocol_error": {"code": "refused", "message": rnd.choice(TEXTS), "native": None}}


def fix_attach(spec):
    if isinstance(spec, dict) and "attach" in spec and (spec["attach"] is None or "protocol_error" in spec["attach"]):
        spec["attach"] = cls("ValueError", "v")
    return spec


def gen_detail():
    spec = fix_attach(gen_spec())
    if rnd.random() < 0.5:
        return w.protocol_refusal_detail, "protocol._refusal_detail", [spec], {}, None
    return w.protocol_is_check_refusal, "protocol._is_check_refusal", [spec], {}, None


GOOD_COUNTS = {"plan": {"local": 0, "external": 1}, "implementation": None}


def gen_counts():
    items = {}
    for _ in range(rnd.randrange(4)):
        wid = rnd.choice(["a", "b", "wi", "é", "it's", ""])
        item = {"phase": "X"}
        if rnd.random() < 0.8:
            item["review_round_counts"] = maybe(GOOD_COUNTS, 0.6)
        items[wid] = maybe(item, 0.15)
    st = {"work_items": maybe(items, 0.15)}
    return ws.validate_review_round_counts, "protocol.validate_review_round_counts", [maybe(st, 0.1)], {}, None


CHECKS = [{"id": "state_readable", "status": "pass", "detail": "x"}, {"id": "config_valid", "status": "pass", "detail": "x"}]
CFGS = [ws.default_config(),
        {"schema_version": 1, "default_workflow_version": "2.1", "supported_versions": ["1", "2.1"]},
        {"schema_version": 1, "default_workflow_version": "2.2", "supported_versions": ["2.2"]}]


def gen_check():
    if rnd.random() < 0.2:
        return p._check, "protocol._check", [jv(), jv(), jv()], {}, None
    cfg = maybe(rnd.choice(CFGS), 0.5)
    checks = maybe(CHECKS, 0.5)
    return w.protocol_default_version_check, "protocol._default_version_check", [str(TMP / "norepo"), cfg, checks], {}, None


def write_tree(root, files):
    for rel, content in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, tuple):
            os.symlink(content[1], path)
        elif isinstance(content, bytes):
            path.write_bytes(content)
        else:
            path.write_text(content, encoding="utf-8")


def remove_tree(root, files):
    for rel in files:
        path = root / rel
        if path.is_symlink() or path.is_file():
            path.unlink()
        elif path.is_dir():
            shutil.rmtree(path)


SEQ = [0]


def gen_state_text(item_pool):
    st = {"schema_version": 1, "active_work_item_id": rnd.choice([None, None, "wi", "x", 1]),
          "work_items": {k: maybe(v, 0.4) for k, v in item_pool().items()}}
    k = rnd.randrange(20)
    if k == 0:
        return rnd.choice(["", "null", "[]", "0", "\"s\"", "{", b"\xff{}"])
    return text_of(maybe(st, 0.2))


def gen_read():
    SEQ[0] += 1
    root = TMP / ("r%d" % SEQ[0])
    files = {}
    if rnd.random() < 0.9:
        files[STATE] = gen_state_text(lambda: {"wi": {"work_item_type": "process", "work_item_kind": "process", "work_item_id": "wi",
                                                      "parent_work_item_id": None, "governing_workflow_version": "1",
                                                      "phase": "IMPLEMENTING", "checkpoints": {}, "plan_review_stages": None,
                                                      "plan_revision": 1, "state_revision": 1}})
    if rnd.random() < 0.4:
        files[CONFIG] = text_of(maybe(rnd.choice(CFGS), 0.4))
    k = rnd.randrange(8)
    if k == 0:
        files[LOCK] = ""
    elif k == 1:
        files[LOCK] = ("symlink", "x")
    elif k == 2:
        files[LOCK + "/x"] = ""
    elif k == 3:
        files[".ai-review/runtime"] = "file"
    root.mkdir()
    write_tree(root, files)
    if rnd.random() < 0.5:
        return w.protocol_read_state_and_config, "protocol.read_state_and_config", [str(root)], {}, root
    return w.protocol_load_valid_state, "protocol.load_valid_state", [str(root)], {}, root


# a repository shared by the `verify` and `prove` families
def committed(cps):
    return json.dumps({"schema_version": 1, "work_items": {"wi": {"checkpoints": cps}}})


def trailer(cp, wid):
    lines = (["Workflow-Checkpoint: %s" % cp] if cp else []) + (["Workflow-Work-Item: %s" % wid] if wid else [])
    return "commit\n\n" + "\n".join(lines) + "\n"


DONE = {"CP1": {"status": "COMPLETE"}}
FIX = {"commits": [
    {"id": "base", "message": "base\n", "files": {"f": "0\n"}},
    {"id": "c1", "message": trailer("CP1", "wi"), "files": {STATE: committed(DONE)}},
    {"id": "s", "message": "start\n", "files": {STATE: committed({"CP1": {"status": "IN_PROGRESS"}})}},
    {"id": "c2", "message": trailer("CP1", "wi"), "files": {STATE: committed(DONE)}},
    {"id": "a1", "message": trailer("A1", "wi"), "files": {"a": "1\n"}},
    {"id": "n1", "message": trailer("CP9", None), "files": {"n": "1\n"}},
    {"id": "n2", "message": trailer("CP9", None), "files": {"n": "2\n"}},
    {"id": "b1", "message": trailer("B1", "wié"), "files": {"b": "1\n"}},
]}
REPOROOT = None
SHAS = {}


def ensure_repo():
    global REPOROOT
    if REPOROOT is None:
        REPOROOT = TMP / "repo"
        REPOROOT.mkdir()
        built = harness.build_repo("fuzz", harness.parse_repo("fuzz", FIX), REPOROOT, ENV)
        SHAS.update(built["commits"])
    return REPOROOT


def commitish():
    return rnd.choice(list(SHAS.values()) + ["HEAD", "nonexistent", "", "HEAD~1", SHAS["base"][:7], "-x"])


def gen_work_item():
    cps = {}
    for cp in rnd.sample(["CP1", "A1", "B1", "CP9", "CP2"], rnd.randrange(4)):
        entry = {"status": rnd.choice(["COMPLETE", "COMPLETE", "IN_PROGRESS", "complete", None])}
        if rnd.random() < 0.4:
            entry["start_commit"] = commitish()
        cps[cp] = maybe(entry, 0.1)
    item = {"work_item_type": "process", "work_item_kind": "process", "work_item_id": rnd.choice(["wi", "wi", "wié", None, "x"]),
            "parent_work_item_id": None, "governing_workflow_version": "1",
            "phase": rnd.choice(["IMPLEMENTING", "IMPLEMENTING", "MILESTONE_COMPLETE", "PLANNING"]),
            "checkpoints": cps, "plan_review_stages": None, "plan_revision": 1, "state_revision": 1}
    if rnd.random() < 0.85:
        item["base_commit"] = rnd.choice([SHAS["base"], SHAS["base"], SHAS["c1"], "nonexistent"])
    return maybe(item, 0.1)


VERIFY_FILES = [STATE, CONFIG, LOCK, RECORD, POLICY, ".ai-review"]


def gen_verify():
    root = ensure_repo()
    remove_tree(root, VERIFY_FILES)
    files = {}
    if rnd.random() < 0.95:
        files[STATE] = gen_state_text(lambda: {rnd.choice(["wi", "wié", "x"]): gen_work_item() for _ in range(rnd.randrange(3))})
    k = rnd.randrange(6)
    if k < 3:
        files[CONFIG] = text_of(maybe(rnd.choice(CFGS), 0.3))
    k = rnd.randrange(6)
    if k == 0:
        files[RECORD] = text_of(maybe({"schema_version": 1, "workflow_version": p.WORKFLOW_RELEASE}, 0.5))
    elif k == 1:
        files[RECORD] = rnd.choice(["", "{", "[]", b"\xff"])
    if rnd.random() < 0.1:
        files[POLICY] = rnd.choice(["{}", "{\"x\": 1}", "{"])
    if rnd.random() < 0.1:
        files[LOCK] = rnd.choice(["", ("symlink", "x")])
    write_tree(root, files)
    return w.protocol_op_verify, "protocol.op_verify", [str(root)], {}, root


def gen_prove():
    root = ensure_repo()
    if rnd.random() < 0.3:
        starts = {cp: commitish() for cp in rnd.sample(["CP1", "A1", "X"], rnd.randrange(3))}
        args = [str(root), commitish(), rnd.choice(["CP1", "A1", "X", 1, None, True]), maybe(starts, 0.05)]
        if any(not isinstance(v, (str, type(None))) for v in (args[3].values() if isinstance(args[3], dict) else [])):
            args[3] = starts
        if "\x00" in json.dumps(args):
            return None
        return w.protocol_checkpoint_start_descendant, "protocol._checkpoint_start_descendant", args, {}, root
    item = gen_work_item()
    base = commitish()
    only = rnd.choice([None, None, ["CP1"], [], "CP1A1", {"A1": 1}])
    return (w.protocol_prove_checkpoint_completions, "protocol.prove_checkpoint_completions",
            [item, str(root), base, only], {}, root)


GEN = {"detail": gen_detail, "counts": gen_counts, "check": gen_check, "read": gen_read, "verify": gen_verify,
       "prove": gen_prove}[fam]
(TMP / "norepo").mkdir()
bad, kinds, skipped = [], {}, 0


def flush(batch):
    with ThreadPoolExecutor(4) as ex:
        got = list(ex.map(lambda b: rsframe(b[1], b[2], b[3], str(b[4] or TMP / "norepo")), batch))
    for (fn, op, args, kwargs, root, want), rs in zip(batch, got):
        kinds[want.split(b"\n", 1)[0] + b" " + want.split(b"\n", 1)[1][:24].split(b":")[0]] = \
            kinds.get(want.split(b"\n", 1)[0] + b" " + want.split(b"\n", 1)[1][:24].split(b":")[0], 0) + 1
        if rs != want:
            bad.append((op, args, kwargs, want[:400], rs[:400]))


try:
    batch = []
    sequential = fam in ("verify", "prove")
    for _ in range(N):
        g = GEN()
        if g is None:
            skipped += 1
            continue
        fn, op, args, kwargs, root = g
        texts = [] if root is None else [f.read_bytes() for f in root.rglob("*.json") if f.is_file() and not f.is_symlink()
                                         and ".git" not in f.parts]
        if any(is_float_text(t) for t in texts):
            skipped += 1
            continue
        want = pyframe(fn, args, kwargs)
        if sequential:
            flush([(fn, op, args, kwargs, root, want)])
        else:
            batch.append((fn, op, args, kwargs, root, want))
            if len(batch) >= 200:
                flush(batch)
                for b in batch:
                    if b[4] is not None and b[4] != REPOROOT:
                        shutil.rmtree(b[4])
                batch = []
    if batch:
        flush(batch)
finally:
    harness.restore_permissions(TMP)
    shutil.rmtree(TMP, ignore_errors=True)
print(fam, "inputs", N, "seed", seed, "skipped (DIV-FLOAT or unsupported)", skipped, "mismatches", len(bad))
print("outcome kinds:", {k.decode("utf-8", "replace"): v for k, v in sorted(kinds.items())})
for b in bad[:5]:
    print(b)
