#!/usr/bin/env python3
"""Bounded differential fuzz of the slice 5k functions: Python in process (through the same `ps9_*`
parity wrappers as the cases, one call at a time, with the held-set and the temp root reset before
each), Rust through the shim. Families: `start` (transition_checkpoint_in_progress), `complete`
(complete_checkpoint with obligation ids no pre-flight is bound to, so no working tree is read),
`enter` (enter_self_reviewing_implementation) and `held` (`_primitive_held` scripts). States and
registries are drawn plausible and, at a rate, mistyped anywhere. Nesting stays below the writer's
limit (the `DIV-NESTING` pins). Needs the debug shim (`cargo build`, or PARITY_RUST_TARGET); reads the
frozen `scripts/` (the parity oracle). Prints the mismatch count and the outcome kinds; N is at most
20,000; wrap the run in `timeout` and the D-013 cap, with TMPDIR outside the repository.
Usage: fuzz.py FAMILY N SEED   (FAMILY: start complete enter held)"""
import copy, json, os, pathlib, random, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters")]
sys.dont_write_bytecode = True
import workflow_state as ws
import parity_wrappers as w
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug"))) / "workflow-core-parity-shim")
fam, N, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
assert N <= 20000
rnd = random.Random(seed)

IDS = ["w", "C1", "C2", "C3", "it's", 'say "hi"', "é", "\U0001F600", "", " ", "a\nb", "1", "True", "None"]
PHASES = ["IMPLEMENTING", "IMPLEMENTING", "SELF_REVIEWING_IMPLEMENTATION", "PLANNING", "AMENDING_PLAN", "implementing", ""]
STATUSES = ["COMPLETE", "COMPLETE", "IN_PROGRESS", "complete", "", "BLOCKED"]


def scalar():
    return rnd.choice([None, True, False, 0, 1, -1, 7, 10 ** 20, rnd.choice(IDS), rnd.choice(PHASES), rnd.choice(STATUSES)])


def value(depth=0):
    r = rnd.random()
    if depth >= 2 or r < 0.6:
        return scalar()
    if r < 0.8:
        return [value(depth + 1) for _ in range(rnd.randrange(0, 4))]
    return {rnd.choice(IDS): value(depth + 1) for _ in range(rnd.randrange(0, 3))}


def maybe(plain, p=0.08):
    return value() if rnd.random() < p else plain()


def checkpoints():
    out = {}
    for cid in rnd.sample(["C1", "C2", "C3", "C4"], rnd.randrange(0, 5)):
        entry = {}
        if rnd.random() < 0.9:
            entry["status"] = maybe(lambda: rnd.choice(STATUSES))
        if rnd.random() < 0.3:
            entry["start_commit"] = "abc"
        out[cid] = maybe(lambda: entry, 0.05)
    return out


def work_item():
    item = {}
    keys = ["phase", "checkpoints", "current_checkpoint_id", "state_revision", "last_transition", "z"]
    rnd.shuffle(keys)
    for k in keys:
        if rnd.random() < 0.85:
            if k == "phase":
                item[k] = maybe(lambda: rnd.choice(PHASES), 0.1)
            elif k == "checkpoints":
                item[k] = maybe(checkpoints)
            elif k == "current_checkpoint_id":
                item[k] = maybe(lambda: rnd.choice([None, "C1", "C2", "C9"]))
            elif k == "state_revision":
                item[k] = maybe(lambda: rnd.choice([1, 2, 41, 0, True, 10 ** 25]), 0.1)
            else:
                item[k] = value()
    return maybe(lambda: item, 0.04)


def state(wid):
    items = {}
    for k in rnd.sample(["a", wid, "z"], 3):
        if k == wid:
            if rnd.random() < 0.97:
                items[k] = work_item()
        elif rnd.random() < 0.3:
            items[k] = work_item()
    s = {"schema_version": 2, "work_items": maybe(lambda: items, 0.04)}
    return maybe(lambda: s, 0.03)


def registry(with_obligations=False):
    entries = []
    for cid in rnd.sample(["C1", "C2", "C3", "C4"], rnd.randrange(0, 5)):
        e = {"id": maybe(lambda: cid, 0.05)}
        if rnd.random() < 0.3:
            e["depends_on"] = maybe(lambda: rnd.sample(["C1", "C2", "C3", "C9"], rnd.randrange(0, 3)))
        if with_obligations and rnd.random() < 0.4:
            e["completion_obligations"] = maybe(lambda: [rnd.choice(["X", "Y", 1, True, 0, False, None, "x", "é"])
                                                         for _ in range(rnd.randrange(0, 4))], 0.25)
        if rnd.random() < 0.05:
            del e["id"]
        entries.append(maybe(lambda: e, 0.04))
    return maybe(lambda: {"work_item_id": "w", "checkpoints": maybe(lambda: entries, 0.05)}, 0.04)


def pair():
    return [rnd.choice(["1", "5", "9", ""]), rnd.choice(["/a", "/b", "/a/b", "é", ""])]


def script(depth=0):
    steps = []
    for _ in range(rnd.randrange(0, 4)):
        r = rnd.random()
        if r < 0.15:
            steps.append({"note": pair()})
        elif r < 0.3:
            steps.append({"drop": pair()})
        elif r < 0.65 and depth < 3:
            steps.append({"with": pair(), "body": script(depth + 1)})
        elif r < 0.72:
            steps.append({"raise": rnd.choice(["boom", ""])})
        else:
            steps.append({"snap": True})
    return steps


def make():
    wid = rnd.choice(["w", "w", "w", "it's", "é", ""])
    if fam == "start":
        return "transition_checkpoint_in_progress", [state(wid), wid, rnd.choice(IDS), rnd.choice(["abc", ""]), rnd.choice(["t", "é"])], {}
    if fam == "complete":
        return "complete_checkpoint", [state(wid), wid, rnd.choice(["C1", "C2", "C3", "C9"]), registry(True), "t"], {}
    if fam == "enter":
        return "enter_self_reviewing_implementation", [state(wid), wid, registry(), "t"], {}
    return "_primitive_held", [script()], {}


def py_frame(fn, args, kwargs):
    ws._held_primitives.clear()
    tempfile.tempdir = None
    try:
        r = getattr(w, "ps9_" + fn)(*copy.deepcopy(args), **kwargs)
        if isinstance(r, str):
            return b"#str\n" + r.encode("utf-8")
        return b"#json\n" + json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    except Exception as e:
        return b"#exception\n" + ("%s: %s" % (type(e).__name__, e)).encode("utf-8", "replace")


def rs_frame(fn, args, kwargs):
    req = json.dumps({"op": "pure_state." + fn, "args": args, "kwargs": kwargs}, ensure_ascii=False).encode("utf-8")
    p = subprocess.run([SHIM], input=req, capture_output=True)
    return p.stdout if p.returncode == 0 else b"#shim-exit-%d %s" % (p.returncode, p.stderr[:200])


work = [make() for _ in range(N)]
candidates = tempfile._get_candidate_names
py = []
for item in work:
    py.append(py_frame(*item))
    tempfile._get_candidate_names = candidates
with ThreadPoolExecutor(8) as pool:
    rs = list(pool.map(lambda item: rs_frame(*item), work))
bad, kinds = 0, {}
for item, a, b in zip(work, py, rs):
    kind = a.split(b"\n", 1)[0].decode()
    if kind == "#json" and b'"raised"' in a[:20]:
        kind = "#json-raised"
    kinds[kind] = kinds.get(kind, 0) + 1
    if a != b:
        bad += 1
        if bad <= 8:
            print("MISMATCH", item[0], json.dumps(item[1], ensure_ascii=True)[:600])
            print("  py:", a[:300])
            print("  rs:", b[:300])
print("family", fam, "n", N, "seed", seed, "mismatches", bad, "kinds", kinds)
