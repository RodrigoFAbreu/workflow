#!/usr/bin/env python3
"""Bounded differential fuzz of the slice 5q functions: Python in process (through the same `ps15_*`
parity wrappers as the cases), Rust through the shim. Families: `publish` (publish_plan_revision),
`twostage` (_publish_plan_revision_two_stage called directly) and `noop` (publish_plan_revision on
states drawn around the idempotence test: a PUBLISHED record or a "1" item at the target phase whose
mirror and published pair equal, nearly equal or differ from the arguments). States are drawn with
shuffled keys: phases from the known phases, the plan-stage partition and their near misses; versions
and their near misses; records of each status with facts swapped, mistyped or malformed; consumed
histories that hold, miss or nearly hold the id; legacy markers below, at and above the revision;
mirrors and state revisions of every type. The arguments: review content ids from valid 64-hex
values, their near misses (case, length, padding, a trailing newline or CRLF, separators, lookalike
digits and letters, a prefix) and wrong types; revisions of every type. Nesting stays below the
writer's limit (the `DIV-NESTING` pins); no float is drawn (`DIV-FLOAT`). Needs the debug shim
(`cargo build`, or PARITY_RUST_TARGET); reads the frozen `scripts/` (the parity oracle). Prints the
mismatch count and the outcome kinds; N is at most 20,000; wrap the run in `timeout` and the D-013 cap,
with TMPDIR outside the repository.
Usage: fuzz.py FAMILY N SEED   (FAMILY: publish twostage noop)"""
import copy, json, os, pathlib, random, subprocess, sys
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
assert fam in ("publish", "twostage", "noop") and N <= 20000
rnd = random.Random(seed)

PHASES = sorted(ws.KNOWN_PHASES)
NON_READY = ["PLANNING", "REVISING_PLAN", "AMENDING_PLAN"]
READY = ["AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL"]
HEX = "0123456789abcdef"
IDS = ["w", "W", "", "it's", "été", "a\nb", "milestone-8"]
LOOKALIKE = {"0": "０", "1": "١", "c": "с", "a": "ａ", "e": "е"}


def hex64():
    return rnd.choice(["c" * 64, "d" * 64, "e" * 64, "".join(rnd.choice(HEX) for _ in range(64))])


def mutate(word):
    """A near miss of `word`: case, a dropped, doubled or inserted character, padding, a trailing
    newline, CRLF or NUL, a lookalike character, a prefix or an extension."""
    if not word:
        return rnd.choice(["", " ", "\n"])
    k = rnd.randrange(12)
    i = rnd.randrange(len(word))
    if k == 0:
        return word.upper() if word != word.upper() else word.lower()
    if k == 1:
        return word[:i] + word[i + 1:]
    if k == 2:
        return word[:i] + word[i] + word[i:]
    if k == 3:
        return word[:i] + rnd.choice([" ", "-", ":", "_", "\t", "​", "\x00"]) + word[i:]
    if k == 4:
        return rnd.choice([" ", "\n", "\t"]) + word
    if k == 5:
        return word + rnd.choice(["\n", "\n", "\r\n", " ", "\x00", "\xa0", "\n\n", "\r"])
    if k == 6:
        return word[:i] + LOOKALIKE.get(word[i], word[i].upper()) + word[i + 1:]
    if k == 7:
        return word[:rnd.randrange(len(word))]
    if k == 8:
        return rnd.choice(["sha256:", "0x", "b'"]) + word
    if k == 9:
        return word + rnd.choice(["X", "0", "c", "'"])
    if k == 10:
        return word[:i] + rnd.choice("ABCDEFgz") + word[i + 1:]
    return word


def scalar():
    return rnd.choice([None, True, False, 0, 1, 2, -1, 7, 10 ** 20, 2 ** 64 - 1, "", "x", "1", "2", "2.2", "it's",
                       [], {}, ["x"], {"a": 1}, [1], "c" * 64])


def value(depth=0):
    r = rnd.random()
    if depth >= 2 or r < 0.6:
        return scalar()
    if r < 0.8:
        return [value(depth + 1) for _ in range(rnd.randrange(0, 4))]
    return {rnd.choice(["a", "status", "review_content_id", "plan_revision", "x"]): value(depth + 1)
            for _ in range(rnd.randrange(0, 3))}


def maybe(plain, p=0.06):
    return value() if rnd.random() < p else plain()


def a_phase():
    r = rnd.random()
    if r < 0.45:
        return rnd.choice(NON_READY)
    if r < 0.6:
        return rnd.choice(READY + ["MILESTONE_COMPLETE", "AWAITING_EXTERNAL_PLAN_REVIEW"])
    if r < 0.75:
        return rnd.choice(PHASES)
    if r < 0.92:
        return mutate(rnd.choice(NON_READY + READY + ["MILESTONE_COMPLETE", "AWAITING_EXTERNAL_PLAN_REVIEW"]))
    return value()


def a_version():
    if rnd.random() < 0.8:
        return rnd.choice(["2.2", "2.2", "2.2", "2.1", "2.1", "1", "1"])
    return maybe(lambda: rnd.choice(["@absent", None, "2.3", 1, True, mutate("2.2"), mutate("1"), mutate("2.1")]),
                 0.2)


def a_revision():
    return maybe(lambda: rnd.choice([1, 2, 3, 4, 0, -1, True, False, 10 ** 20, 2 ** 64 - 1, None, "3", "", [1]]), 0.06)


def an_id():
    r = rnd.random()
    if r < 0.75:
        return hex64()
    if r < 0.93:
        return mutate(hex64())
    return maybe(lambda: rnd.choice([None, 1, True, "", [], {}, list("c" * 64)]), 0.5)


def put(d, key, v):
    if not (isinstance(v, str) and v == "@absent"):
        d[key] = v


def a_record(rid, rev):
    """A plan_review_binding: none, each status, with facts swapped or mistyped at a rate."""
    r = rnd.random()
    if r < 0.2:
        return "@absent"
    if r < 0.25:
        return None
    other = rnd.choice([rid, hex64(), rid if isinstance(rid, str) else hex64()])
    prev = rnd.choice([rev, 1, 2, 3, 10 ** 20]) if rnd.random() < 0.8 else rnd.choice([0, True, "1", None])
    consumed = rnd.choice([None, None,
                           {"review_content_id": other, "plan_revision": rnd.choice([1, 2, 3]), "legacy": False},
                           {"review_content_id": None, "plan_revision": rnd.choice([1, 2, 3, 4]), "legacy": True}])
    status = rnd.choice(["PUBLISHED", "PUBLISHED", "CONSUMED", "BOUND"])
    if rnd.random() < 0.05:
        status = mutate(status)
    rec = {"status": status, "at": rnd.choice(["t0"] * 6 + [""]), "consumed": consumed, "published": None,
           "bound": None}
    if status == "PUBLISHED":
        rec["published"] = {"review_content_id": other, "plan_revision": prev}
    elif status == "CONSUMED" and consumed is None:
        rec["consumed"] = {"review_content_id": other, "plan_revision": 1, "legacy": False}
    elif status == "BOUND":
        rec["published"] = {"review_content_id": other, "plan_revision": prev}
        rec["bound"] = {"review_content_id": other, "bundle_id": hex64(), "plan_revision": prev}
    if rnd.random() < 0.05:
        k = rnd.choice(list(rec))
        if rnd.random() < 0.5:
            del rec[k]
        else:
            rec[k] = value()
    if rnd.random() < 0.3:
        rec = dict(rnd.sample(list(rec.items()), len(rec)))
    if rnd.random() < 0.3 and isinstance(rec.get("published"), dict):
        rec["published"] = dict(reversed(list(rec["published"].items())))
    return rec


def a_history(rid):
    r = rnd.random()
    if r < 0.6:
        return "@absent"
    ids = {hex64() for _ in range(rnd.randrange(0, 3))}
    if r < 0.8 and isinstance(rid, str) and len(rid) == 64 and all(c in HEX for c in rid):
        ids.add(rid)
    h = sorted(ids)
    if rnd.random() < 0.08:
        h = maybe(lambda: list(reversed(h)) + [mutate(hex64())], 0.4)
    return h


def make():
    wid = rnd.choice(IDS)
    rid, rev = an_id(), a_revision()
    phase = a_phase()
    if fam == "noop":
        version = rnd.choice(["2.2", "2.1", "1"])
        phase = rnd.choice(NON_READY * 3 + [mutate(rnd.choice(NON_READY))])
        if version == "1":
            phase = rnd.choice(["AWAITING_EXTERNAL_PLAN_REVIEW"] * 3 + [mutate("AWAITING_EXTERNAL_PLAN_REVIEW"), "PLANNING"])
        rid = rnd.choice([hex64(), "c" * 64 + "\n"])
        rev = rnd.choice([1, 2, True, 10 ** 20, "2", None, [1]])
        valid = type(rev) is int and rev >= 1
        pub_rev = rnd.choice([rev, rev, rev, 1, 2]) if valid else rnd.choice([1, 2, 2, True])
        pub_id = rnd.choice([rid, rid, rid, mutate(rid), hex64()])
        record = {"status": "PUBLISHED", "at": "t0", "consumed": None,
                  "published": {"review_content_id": pub_id, "plan_revision": pub_rev}, "bound": None}
        if rnd.random() < 0.5:
            record["published"] = dict(reversed(list(record["published"].items())))
        if rnd.random() < 0.2:
            record["consumed"] = {"review_content_id": None, "plan_revision": rnd.choice([1, 2, 3]), "legacy": True}
        mirror = rnd.choice([rev, rev, pub_rev, 1, 2, True, None, "@absent", "2"])
        history = a_history(rid)
    else:
        version = a_version()
        record = a_record(rid, rev)
        mirror = maybe(lambda: rnd.choice([rev, rev, 1, 2, 3, True, None, "@absent", "2"]), 0.05)
        history = a_history(rid)
    item = {}
    put(item, "work_item_id", rnd.choice([wid, wid, "@absent", 5]))
    put(item, "governing_workflow_version", version)
    put(item, "phase", phase)
    put(item, "plan_revision", mirror)
    put(item, "state_revision", maybe(lambda: rnd.choice([3, "@absent", 0, True, 10 ** 20, -1]), 0.05))
    put(item, "plan_review_binding", record)
    put(item, "consumed_plan_review_content_ids", history)
    if rnd.random() < 0.2:
        item["last_transition"] = "old"
    item = dict(rnd.sample(list(item.items()), len(item)))
    if rnd.random() < 0.02:
        item = value()
    items = {wid: item}
    if rnd.random() < 0.3:
        items["other"] = {"phase": "MILESTONE_COMPLETE", "plan_revision": 9}
    state = {"schema_version": 2, "work_items": items}
    if rnd.random() < 0.01:
        state = value()
    use_wid = wid if rnd.random() < 0.97 else mutate(wid)
    now = rnd.choice(["2026-12-07T00:00:00Z", "", " t\n"])
    kwargs = {}
    if fam == "twostage" or rnd.random() < 0.95:
        kwargs["review_content_id"] = rid
    fn = "_publish_plan_revision_two_stage" if fam == "twostage" else "publish_plan_revision"
    return fn, [state, use_wid, rev, now], kwargs


def py_frame(fn, args, kwargs):
    try:
        r = getattr(w, "ps15_" + fn)(*copy.deepcopy(args), **copy.deepcopy(kwargs))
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
py = [py_frame(*item) for item in work]
with ThreadPoolExecutor(8) as pool:
    rs = list(pool.map(lambda item: rs_frame(*item), work))
bad, kinds = 0, {}
for item, a, b in zip(work, py, rs):
    kind = a.split(b"\n", 1)[0].decode()
    if kind == "#exception":
        kind += " " + a.split(b"\n", 1)[1].split(b":", 1)[0].decode()
    elif kind == "#json":
        kind += " same" if b'"same":true' in a else " new"
    kinds[kind] = kinds.get(kind, 0) + 1
    if a != b:
        bad += 1
        if bad <= 8:
            print("MISMATCH", item[0], json.dumps(item[1:], ensure_ascii=True)[:600])
            print("  py:", a[:300])
            print("  rs:", b[:300])
print("family", fam, "n", N, "seed", seed, "mismatches", bad, "kinds", json.dumps(kinds, sort_keys=True))
