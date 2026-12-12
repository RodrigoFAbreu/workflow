#!/usr/bin/env python3
"""Bounded differential fuzz of the slice P1 functions: Python in process, Rust through the
parity shim ({PARITY_RUST_TARGET or rust/target/debug}/workflow-core-parity-shim, built first).
N is at most 20,000; inputs that `DIV-NONSTR-KEYS` describes (several keys, one not a str) are
not generated.
Usage: fuzz.py FAMILY N SEED   (FAMILY: phase edge render covers remedy describe)"""
import json, os, pathlib, random, subprocess, sys
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters")]
sys.dont_write_bytecode = True
import workflow_protocol as p
import parity_wrappers as w
SHIM = str(pathlib.Path(os.environ.get("PARITY_RUST_TARGET", str(REPO / "rust/target/debug"))) / "workflow-core-parity-shim")
fam, N, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
assert N <= 20000
rnd = random.Random(seed)

phases = sorted({ph for r in p.CATALOGUE for ph, _ in r.pairs} | set(p.ILLEGAL_PHASE_VERSIONS))
versions = ["1", "2.1", "2.2"]
actions = list(p.ACTIONS)
edge_ids = list(p.EDGES)
rows = list(p.ROW_IDS)
BIG = 10 ** 30
def mutate_str(s):
    if not isinstance(s, str): return jv()
    k = rnd.randrange(8)
    return [s + " ", s.lower(), s.upper(), s[:-1], "", s + "é", " " + s, s + "\x00", s.replace("_", "-"), "\U0001F600"][k] if k < 8 else s
def jv(depth=0):
    k = rnd.randrange(12 if depth < 2 else 8)
    if k < 3: return rnd.choice(phases + versions + actions + rows)
    if k == 3: return None
    if k == 4: return rnd.choice([True, False])
    if k == 5: return rnd.choice([0, 1, -1, 2, 7, BIG, -BIG])
    if k == 6: return rnd.choice(["", " ", "x", "é２", "a b"])
    if k == 7: return rnd.choice(["wi-1", "wié", "{id}", "'q'"])
    if k in (8, 9): return [jv(depth + 1) for _ in range(rnd.randrange(3))]
    return {rnd.choice(["a", "b", "k", ""]): jv(depth + 1) for _ in range(rnd.randrange(3))}
def pick(pool, oddp=0.12):
    x = rnd.choice(pool)
    r = rnd.random()
    if r < oddp / 2: return mutate_str(x)
    if r < oddp: return jv()
    return x
def gen_phase():
    return [pick(phases + [None]), pick(versions)], {}
def gen_edge():
    if rnd.random() < 0.7:
        aid = rnd.choice(edge_ids); e = rnd.choice(p.EDGES[aid]["edges"])
        v = rnd.choice(sorted(p.ALL_VERSIONS))
        args = [aid, e["from"], e["to"], v]
        if rnd.random() < 0.4:
            i = rnd.randrange(4)
            args[i] = rnd.choice([jv(), mutate_str(str(args[i])) if args[i] is not None else "x", rnd.choice(phases + versions + edge_ids)])
        return args, {}
    return [pick(edge_ids + actions), pick(phases + [None]), pick(phases + [None]), pick(versions + [None])], {}
def gen_arguments():
    k = rnd.randrange(10)
    if k == 0: return jv()
    if k < 3: return None
    if k < 6: return {rnd.choice(["a", "b", "checkpoint_id", "work_item_id", "é", ""]): jv() for _ in range(rnd.randrange(4))}
    if k < 8: return [[rnd.choice(["a", "b", "work_item_id", "é"]), jv()] for _ in range(rnd.randrange(4))]
    if k == 8: return [rnd.choice([["a"], ["a", 1, 2], "ab", "abc", {"a": 1}, [], 5, None, [jv(), jv()]]) for _ in range(rnd.randrange(3))]
    return [[jv(), jv()] for _ in range(rnd.randrange(3))]
def ambiguous(wid, args):
    d = {}
    try:
        if wid is not None: d["work_item_id"] = wid
        d.update(args or {})
    except Exception:
        return False
    return len(d) > 1 and any(not isinstance(k, str) for k in d)
def gen_render():
    while True:
        wid = rnd.choice([None, "wi-1", "wié", "", 0, BIG, True, [1], {"a": 1}, jv()])
        args = gen_arguments()
        if not ambiguous(wid, args):
            break
    return [pick(actions, 0.1), wid], ({"arguments": args} if rnd.random() < 0.9 else {})
def gen_row():
    rid = pick(rows, 0.06)
    if rnd.random() < 0.5 and isinstance(rid, str) and rid in p.ROWS_BY_ID and p.ROWS_BY_ID[rid].pairs:
        ph, v = rnd.choice(sorted(p.ROWS_BY_ID[rid].pairs))
        a = [rid, ph, v]
        if rnd.random() < 0.3: a[rnd.randrange(1, 3)] = jv()
        return a, {}
    return [rid, pick(phases + [None]), pick(versions + [None])], {}
FUNC = {"phase": (p.phase_legal_for_version, "protocol.phase_legal_for_version", gen_phase),
        "edge": (p.edge_is_legal, "protocol.edge_is_legal", gen_edge),
        "render": (p.render_action, "protocol.render_action", gen_render),
        "covers": (w.protocol_row_covers, "protocol.row_covers", gen_row),
        "remedy": (w.protocol_remedy_commands_for, "protocol.remedy_commands_for", gen_row),
        "describe": (lambda *a: p.op_describe(*a), "protocol.op_describe", lambda: ([jv(), jv()], {}))}
fn, op, gen = FUNC[fam]
def pyframe(args, kwargs):
    try:
        r = fn(*args, **kwargs)
        return b"#json\n" + json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
    except Exception as e:
        return b"#exception\n" + ("%s: %s" % (type(e).__name__, e)).encode()
inputs = [gen() for _ in range(N)]
def rsframe(a):
    args, kwargs = a
    r = subprocess.run([SHIM], input=json.dumps({"op": op, "args": args, "kwargs": kwargs}).encode(), capture_output=True, timeout=30)
    return r.stdout
bad = []
kinds = {}
with ThreadPoolExecutor(4) as ex:
    for (args, kwargs), got in zip(inputs, ex.map(rsframe, inputs)):
        want = pyframe(args, kwargs)
        kinds[want.split(b"\n")[0] + (want.split(b"\n")[1][:12] if want.startswith(b"#exception") else b"")] = kinds.get(want.split(b"\n")[0] + (want.split(b"\n")[1][:12] if want.startswith(b"#exception") else b""), 0) + 1
        if got != want:
            bad.append((args, kwargs, want[:200], got[:200]))
print(fam, "inputs", N, "seed", seed, "mismatches", len(bad))
print("outcome kinds:", {k.decode("utf-8", "replace"): v for k, v in sorted(kinds.items())})
for b in bad[:5]: print(b)
