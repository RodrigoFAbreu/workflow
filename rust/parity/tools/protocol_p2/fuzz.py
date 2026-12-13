#!/usr/bin/env python3
"""Bounded differential fuzz of the slice P2 functions: Python in process (through the same
parity wrappers as the cases), Rust through the shim, both in one non-repository scratch cwd (or
a fixed scratch repository for `basis`) under the harness's hermetic git environment; the scratch
lives under TMPDIR (set it outside the repository) and is removed at the end. Needs the debug shim
(`cargo build`, or PARITY_RUST_TARGET); reads the frozen `scripts/` (the parity oracle). Prints the
mismatch count and the outcome kinds. N is at most 20,000; wrap the run in `timeout`. The `request`
family skips evidence texts holding a float or a lone surrogate (DIV-FLOAT, DIV-LONE-SURROGATE).
Usage: fuzz.py FAMILY N SEED   (FAMILY: exc item basis round request)"""
import json, math, os, pathlib, random, re, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_protocol as p
import parity_wrappers as w
import parity as harness
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug")))
           / "workflow-core-parity-shim")
fam, N, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
assert N <= 20000
rnd = random.Random(seed)
BIG = 10 ** 30

# ---------------------------------------------------------------- environment
tmp = pathlib.Path(tempfile.mkdtemp(prefix="fuzz-"))
home, cwd = tmp / "home", tmp / "cwd"
home.mkdir(); cwd.mkdir()
(home / "empty-gitconfig").write_bytes(b"")
env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(home), "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8",
       "TZ": "UTC", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": str(home / "empty-gitconfig"),
       "GIT_AUTHOR_NAME": "Parity", "GIT_AUTHOR_EMAIL": "parity@example.invalid",
       "GIT_COMMITTER_NAME": "Parity", "GIT_COMMITTER_EMAIL": "parity@example.invalid",
       "GIT_AUTHOR_DATE": harness.FIXED_DATE, "GIT_COMMITTER_DATE": harness.FIXED_DATE,
       "GIT_TERMINAL_PROMPT": "0", "GIT_CEILING_DIRECTORIES": str(tmp)}
(cwd / "norepo").mkdir()
(cwd / "afile").write_text("x")
repo = cwd / "repo"
repo.mkdir()
harness.build_repo("fuzz", harness.parse_repo("fuzz", {"commits": [{"files": {"a": "a\n"}, "message": "m\n"}]}), repo, env)
os.environ.clear(); os.environ.update(env)
os.chdir(cwd)

# ---------------------------------------------------------------- values
def _table(name):
    """The class names of one table of `exception_table.rs` (the Workflow classes or the builtins)."""
    src = (REPO / "rust/crates/workflow-core/src/exception_table.rs").read_text()
    body = src[src.index("pub const %s:" % name):]
    body = body[:body.index("\n];")]
    return re.findall(r'^    \("(\w+)",', body, re.M)


WORKFLOW = _table("EXCEPTION_CLASSES")
# Every builtin, the 13 the wrappers refuse alike included (both answer the same LookupError).
BUILTIN = _table("BUILTIN_EXCEPTION_CLASSES")


def jv(depth=0):
    k = rnd.randrange(12 if depth < 3 else 8)
    if k == 0: return None
    if k == 1: return rnd.choice([True, False])
    if k == 2: return rnd.choice([0, 1, -1, 2, 3, 7, BIG, -BIG])
    if k in (3, 4): return rnd.choice(["", " ", "a", "b", "x", "é２", "\U0001F600", "a b", "PUBLISHED", "BOUND", "plan",
                                        "local", "external", "implementation", "status", "1", "2.2"])
    if k == 5: return rnd.choice(["wi-1", "wi-2", "cp-1", "cp-2", "Z", "aa"])
    if k in (6, 7): return rnd.choice(["0123", "abcdef", "ABC", "0" * 40, "f" * 64])
    if k in (8, 9): return [jv(depth + 1) for _ in range(rnd.randrange(4))]
    return {rnd.choice(["a", "b", "k", "", "status", "phase", "é"]): jv(depth + 1) for _ in range(rnd.randrange(4))}


def maybe(v, p_odd=0.15):
    return jv() if rnd.random() < p_odd else v


# ---------------------------------------------------------------- exception specs
def spec(depth=0):
    k = rnd.randrange(10)
    msg = rnd.choice(["", "m", "é２ \U0001F600", "a\nb", "it's", "x" * 50])
    if k < 5: return {"class": rnd.choice(WORKFLOW), "message": msg}
    if k < 7: return {"class": rnd.choice(BUILTIN), "message": msg}
    if k == 7: return {"called_process": {"returncode": rnd.choice([1, 2, 128, -9, -15, -99, 0]),
                                         "cmd": rnd.choice([[], ["git"], ["git", "x", "é"]])}}
    if k == 8 and depth == 0: return {"protocol_error": {"code": rnd.choice(["refused", "x", ""]), "message": msg,
                                                         "native": rnd.choice([None, spec(1)])}}
    inner = spec(1)
    if "protocol_error" in inner:
        inner = {"class": "ValueError", "message": msg}
    return {"attach": inner, "attrs": {rnd.choice(["binding", "bundle_id", "x"]): jv()}}


def gen_exc():
    fn = rnd.choice(["native", "isw", "code"])
    s = None if rnd.random() < 0.03 else spec()
    return {"native": (w.protocol_native_of, "protocol.native_of"),
            "isw": (w.protocol_is_workflow_exception, "protocol.is_workflow_exception"),
            "code": (w.protocol_code_for_workflow_exception, "protocol.code_for_workflow_exception")}[fn] + ([s],)


# ---------------------------------------------------------------- states
def item():
    d = {}
    for key in ("phase", "state_revision", "checkpoints", "plan_review_binding", "consumed_plan_review_content_ids",
                "review_round_counts", "implementation_revision"):
        if rnd.random() < 0.5:
            d[key] = gen_field(key)
    return maybe(d, 0.1)


def gen_field(key):
    if key == "checkpoints":
        if rnd.random() < 0.7:
            return {rnd.choice(["cp-1", "cp-2", "cp-10", "a", "é", "", "Z"]): maybe({"status": jv()}, 0.2) for _ in range(rnd.randrange(5))}
        return jv()
    if key == "plan_review_binding":
        if rnd.random() < 0.8:
            r = {}
            if rnd.random() < 0.8: r["status"] = maybe(rnd.choice(["PUBLISHED", "BOUND", "STALE"]), 0.2)
            if rnd.random() < 0.7:
                r["consumed"] = maybe({"review_content_id": maybe(rnd.choice(["a", "b", "c"]), 0.2),
                                       "plan_revision": maybe(rnd.choice([0, 1, 2, 3, 4]), 0.25)}, 0.2)
            return r
        return jv()
    if key == "consumed_plan_review_content_ids":
        if rnd.random() < 0.85:
            return [maybe(rnd.choice(["a", "b", "c", "d"]), 0.15) for _ in range(rnd.randrange(5))]
        return jv()
    if key == "review_round_counts":
        if rnd.random() < 0.8:
            def pair():
                if rnd.random() < 0.2: return None
                pr = {"local": maybe(rnd.choice([0, 1, 2, BIG]), 0.15), "external": maybe(rnd.choice([0, 1, 5]), 0.15)}
                if rnd.random() < 0.1: pr.pop(rnd.choice(["local", "external"]))
                if rnd.random() < 0.05: pr["x"] = 0
                return pr
            c = {"plan": pair(), "implementation": pair()}
            if rnd.random() < 0.1: c.pop(rnd.choice(["plan", "implementation"]))
            if rnd.random() < 0.05: c["x"] = None
            return c
        return jv()
    return jv()


IDS = ["wi-1", "wi-2", "é", "", 0, 1, True, None]


def state():
    if rnd.random() < 0.08: return jv()
    s = {}
    if rnd.random() < 0.8: s["schema_version"] = maybe(rnd.choice([1, 2, 3]), 0.3)
    if rnd.random() < 0.9:
        if rnd.random() < 0.85:
            s["work_items"] = {rnd.choice(["wi-1", "wi-2", "é", ""]): item() for _ in range(rnd.randrange(4))}
        else:
            s["work_items"] = rnd.choice([[item(), item()], "wi-1", 0, 1, True, None, [], {}])
    return s


def wid():
    return rnd.choice(IDS) if rnd.random() < 0.9 else jv()


def wid_for(s):
    wis = s.get("work_items") if isinstance(s, dict) else None
    if isinstance(wis, dict) and wis and rnd.random() < 0.7:
        return rnd.choice(list(wis))
    if isinstance(wis, list) and wis and rnd.random() < 0.5:
        return rnd.randrange(-len(wis) - 1, len(wis) + 1)
    return wid()


def gen_item():
    s = state()
    if rnd.random() < 0.5:
        return w.protocol_work_item_of, "protocol.work_item_of", [s, wid_for(s)]
    return p.state_identity, "protocol.state_identity", [wid_for(s), s]


def gen_basis():
    root = rnd.choice([".", "repo", "repo", "norepo", "nope", "afile", "repo//.", ""])
    s = state()
    return w.protocol_basis, "protocol.basis", [root, s, wid_for(s)]


PHASES = ["AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_EXTERNAL_PLAN_REVIEW",
          "AWAITING_LOCAL_IMPLEMENTATION_REVIEW", "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
          "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "PLANNING", "IMPLEMENTING"]
GVS = ["1", "2.1", "2.2"]


def gen_round():
    k = rnd.randrange(4)
    if k == 0: return p._plan_review_round, "protocol._plan_review_round", [item()]
    if k == 1: return p._current_review_stage, "protocol._current_review_stage", [maybe(rnd.choice(PHASES)), maybe(rnd.choice(GVS))]
    if k == 2: return p._role_round, "protocol._role_round", [item(), maybe(rnd.choice(["plan", "implementation"]), 0.1),
                                                             maybe(rnd.choice(["local", "external"]), 0.1)]
    return p._review_round, "protocol._review_round", [item(), maybe(rnd.choice(PHASES)), maybe(rnd.choice(GVS))]


KINDS = ["plan_review_verdict", "implementation_review_verdict", "functional_evidence", "pr_review_result"]


def has_float(text):
    """A float or a lone surrogate anywhere in the value (DIV-FLOAT, DIV-LONE-SURROGATE)."""
    try:
        v = json.loads(text)
    except Exception:
        return False
    def walk(x):
        if isinstance(x, float): return True
        if isinstance(x, str): return any("\ud800" <= c <= "\udfff" for c in x)
        if isinstance(x, list): return any(walk(y) for y in x)
        if isinstance(x, dict): return any(walk(y) for y in x.values()) or any(walk(k) for k in x)
        return False
    return walk(v)


def evidence_text():
    if rnd.random() < 0.05: return jv()
    t = json.dumps(jv() if rnd.random() < 0.4 else {"a": jv(), "b": jv()}, ensure_ascii=rnd.random() < 0.5)
    for _ in range(rnd.randrange(3)):
        i = rnd.randrange(len(t) + 1)
        op = rnd.randrange(3)
        ch = rnd.choice('{}[]",: \n\t\\abcé0123456789xu-')
        if op == 0: t = t[:i] + ch + t[i:]
        elif op == 1: t = t[:i] + t[i + 1:]
        else: t = t[:i] + ch + t[i + 1:]
    if rnd.random() < 0.02: t = "﻿" + t
    return t


def gen_request():
    k = rnd.randrange(5)
    if k == 0:
        v = rnd.choice(["0" * 40, "f" * 64, "0123456789abcdef" * 4, "", "a", "A" * 40, "g" * 64, "é"]) if rnd.random() < 0.8 else jv()
        if isinstance(v, str) and v and rnd.random() < 0.3:
            i = rnd.randrange(len(v)); v = v[:i] + rnd.choice("0aAgé \n") + v[i + 1:]
        return p._is_hex, "protocol._is_hex", [v, maybe(rnd.choice([0, 1, 40, 63, 64, 65, True, False]), 0.2)]
    if k == 1: return w.protocol_invalid_request, "protocol._invalid_request", [maybe(rnd.choice(["m", "", "é"]), 0.5)]
    if k == 2: return w.protocol_check_result_kind, "protocol._check_result_kind", [maybe(rnd.choice(KINDS + ["x", ""]), 0.3)]
    if k == 3:
        while True:
            t = evidence_text()
            if not (isinstance(t, str) and (has_float(t) or "NaN" in t or "Infinity" in t)):
                break
        return w.protocol_evidence_input, "protocol._evidence_input", [maybe(rnd.choice(KINDS), 0.1), t]
    return w.protocol_utc_now, "protocol._utc_now", [rnd.randrange(-30610224000, 253402300800)]


GEN = {"exc": gen_exc, "item": gen_item, "basis": gen_basis, "round": gen_round, "request": gen_request}[fam]


def pyframe(fn, args):
    try:
        r = fn(*args)
        if isinstance(r, str):
            return b"#str\n" + r.encode()
        return b"#json\n" + json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
    except Exception as e:
        return b"#exception\n" + ("%s: %s" % (type(e).__name__, e)).encode("utf-8", "replace")


inputs = [GEN() for _ in range(N)]


def rsframe(a):
    _, op, args = a
    r = subprocess.run([SHIM], input=json.dumps({"op": op, "args": args, "kwargs": {}}).encode(), capture_output=True,
                       timeout=30, cwd=cwd, env=env)
    return r.stdout


bad, kinds = [], {}
with ThreadPoolExecutor(4) as ex:
    for (fn, op, args), got in zip(inputs, ex.map(rsframe, inputs)):
        want = pyframe(fn, args)
        head = op + " " + want.split(b"\n")[0].decode() + (" " + want.split(b"\n")[1][:24].decode("utf-8", "replace") if want.startswith(b"#exception") else "")
        kinds[head] = kinds.get(head, 0) + 1
        if got != want:
            bad.append((op, args, want[:300], got[:300]))
os.chdir("/")
shutil.rmtree(tmp)
print(fam, "inputs", N, "seed", seed, "mismatches", len(bad))
print("outcome kinds:", json.dumps(dict(sorted(kinds.items())), ensure_ascii=False))
for b in bad[:8]:
    print(b)
