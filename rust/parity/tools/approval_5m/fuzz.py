#!/usr/bin/env python3
"""Bounded differential fuzz of the slice 5m functions: Python in process (through the same `ps11_*`
parity wrappers as the cases), Rust through the shim. Families: `confirm`
(validate_user_confirmation: texts assembled from the id, the stage, near misses, case variants,
Unicode lookalikes, whitespace of every kind, other ids and stages and random code points, with
wrong-typed arguments at a rate), `basis` (resolve_approval_basis: statuses, bundle ids, pins and
confirmations drawn the same way), `policy` (resolve_policy_approval_basis) and `transitions`
(record_technical_review_block_pin, apply_technical_approval, mark_technical_approval_stale).
Nesting stays below the writer's limit (the `DIV-NESTING` pins). Needs the debug shim (`cargo
build`, or PARITY_RUST_TARGET); reads the frozen `scripts/` (the parity oracle). Prints the
mismatch count and the outcome kinds; N is at most 20,000; wrap the run in `timeout` and the
D-013 cap, with TMPDIR outside the repository.
Usage: fuzz.py FAMILY N SEED   (FAMILY: confirm basis policy transitions)"""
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
assert N <= 20000
rnd = random.Random(seed)

IDS = ["milestone-8", "milestone-80", "w", "W", "it's", 'say "hi"', "café", "café", "\U0001f600",
       "", " ", "a\nb", "plan", "legacy-plan", "implementation-x", "a.*b", "été", "K-1"]
STAGES = ["plan", "implementation", "acceptance"]
OTHER_STAGES = ["Plan", "PLAN", " plan", "approval", "retirement", "technical", "functional", "", "impl"]
WS = [" ", "\t", "\n", "\r", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\x1f", "\x85", "\xa0", " ",
      " ", " ", " ", " ", " ", " ", " ", "　"]
NOT_WS = ["​", "‌", "‍", "﻿", "᠎", "\x00", "\x7f", "⠀", "ㅤ", "­",
          "‎", "‏", "‮", "́", "İ", "ı", "K", "ﬁ", "ß"]
LOOK = {"i": ["і", "ı", "ｉ", "I"], "o": ["о", "0", "ｏ"], "a": ["а", "ａ"],
        "e": ["е", "é"], "-": ["‐", "‑", "–", "−", "_", ""],
        "8": ["８", "٨", "⁸", "B"], "p": ["р", "P"], "l": ["1", "I", "ӏ"],
        "m": ["ｍ", "M", "rn"], "n": ["п", "N"], "c": ["с"], "t": ["т", "T"]}


def rand_char():
    while True:
        c = rnd.randrange(0, 0x110000)
        if not 0xD800 <= c <= 0xDFFF:
            return chr(c)


def mutate(word):
    """A near miss of `word`: one edit of case, a lookalike, a dropped or doubled or inserted character."""
    if not word:
        return rnd.choice(["", " ", rand_char()])
    k = rnd.randrange(7)
    i = rnd.randrange(len(word))
    if k == 0:
        return word.upper() if rnd.random() < 0.5 else word.title()
    if k == 1 and word[i] in LOOK:
        return word[:i] + rnd.choice(LOOK[word[i]]) + word[i + 1:]
    if k == 2:
        return word[:i] + word[i + 1:]
    if k == 3:
        return word[:i] + word[i] + word[i:]
    if k == 4:
        return word[:i] + rnd.choice(NOT_WS + WS) + word[i:]
    if k == 5:
        return word[:i] + rand_char() + word[i + 1:]
    return word + rnd.choice(["s", "0", "-x", "́", "​"])


def piece(wid, stage):
    r = rnd.random()
    if r < 0.25 and isinstance(wid, str):
        return wid
    if r < 0.5 and isinstance(stage, str):
        return stage
    if r < 0.65:
        return mutate(wid if isinstance(wid, str) else "w")
    if r < 0.75:
        return mutate(stage if isinstance(stage, str) else "plan")
    if r < 0.82:
        return rnd.choice(IDS + STAGES + OTHER_STAGES)
    if r < 0.9:
        return "".join(rnd.choice(WS) for _ in range(rnd.randrange(1, 4)))
    if r < 0.95:
        return "".join(rand_char() for _ in range(rnd.randrange(1, 4)))
    return rnd.choice(["approve", "yes", "I approve", ",", ".", "'", '"', "\\"])


def text(wid, stage):
    r = rnd.random()
    if r < 0.04:
        return rnd.choice([None, 0, False, True, 5, [], ["x"], {}, {"a": 1}])
    if r < 0.12:
        return "".join(rnd.choice(WS + NOT_WS) for _ in range(rnd.randrange(0, 4)))
    sep = rnd.choice(["", " ", " ", " ", rnd.choice(WS), rnd.choice(NOT_WS)])
    if r < 0.45 and isinstance(wid, str) and isinstance(stage, str):
        parts = [wid, stage] + [piece(wid, stage) for _ in range(rnd.randrange(0, 3))]
        rnd.shuffle(parts)
        return sep.join(parts)
    return sep.join(piece(wid, stage) for _ in range(rnd.randrange(1, 5)))


def an_id():
    r = rnd.random()
    if r < 0.04:
        return rnd.choice([None, 0, 5, True, False, [], ["w"], {}, {"w": 1}])
    if r < 0.2:
        return mutate(rnd.choice(IDS))
    return rnd.choice(IDS)


def a_stage():
    r = rnd.random()
    if r < 0.04:
        return rnd.choice([None, 0, 1, True, [], ["plan"], {}, {"plan": 1}])
    if r < 0.12:
        return rnd.choice(OTHER_STAGES + [mutate(rnd.choice(STAGES))])
    return rnd.choice(STAGES)


def scalar():
    return rnd.choice([None, True, False, 0, 1, -1, 7, 10 ** 20, "", "b1", "b2", "B1", "x", "it's", "é", [], {}])


def value(depth=0):
    r = rnd.random()
    if depth >= 2 or r < 0.6:
        return scalar()
    if r < 0.8:
        return [value(depth + 1) for _ in range(rnd.randrange(0, 4))]
    return {rnd.choice(["a", "id", "met", "bundle_id", "x"]): value(depth + 1) for _ in range(rnd.randrange(0, 3))}


def maybe(plain, p=0.06):
    return value() if rnd.random() < p else plain()


def bundle():
    return maybe(lambda: rnd.choice(["b1", "b1", "b2", "", "B1", "b1 "]), 0.1)


def pins():
    out = []
    for _ in range(rnd.randrange(0, 4)):
        out.append(maybe(lambda: {k: bundle() for k in rnd.sample(["bundle_id", "review_content_id", "recorded_at"],
                                                                  rnd.randrange(0, 4))}, 0.06))
    return maybe(lambda: out, 0.08)


def work_item():
    item = {}
    keys = ["phase", "technical_review_block_pins", "technical_approval", "state_revision", "last_transition", "z"]
    rnd.shuffle(keys)
    for k in keys:
        if rnd.random() < 0.55:
            continue
        if k == "technical_review_block_pins":
            item[k] = pins()
        elif k == "technical_approval":
            item[k] = maybe(lambda: {kk: scalar() for kk in rnd.sample(["status", "basis", "z"], rnd.randrange(0, 4))}, 0.15)
        elif k == "state_revision":
            item[k] = maybe(lambda: rnd.choice([1, 2, 7, 0, -1, True, 10 ** 20]), 0.1)
        else:
            item[k] = scalar()
    return maybe(lambda: item, 0.04)


def state(wid):
    items = {}
    for k in rnd.sample([wid, "v", "x"], rnd.randrange(1, 4)):
        items[k] = work_item()
    if rnd.random() < 0.9 and wid not in items:
        items[wid] = work_item()
    return maybe(lambda: {"schema_version": 2, "work_items": maybe(lambda: items, 0.03)}, 0.03)


def requirement():
    r = {}
    for k in rnd.sample(["id", "detail", "met"], rnd.randrange(0, 4)):
        r[k] = maybe(lambda: rnd.choice(["R1", "d", "it's", "é", "", True, False, 0, None]), 0.1)
    return maybe(lambda: r, 0.05)


def evaluation(stage):
    gate = {"plan": "plan_approval", "implementation": "technical_approval"}.get(stage if isinstance(stage, str) else "")
    e = {}
    for k in rnd.sample(["gate", "mode", "satisfiable", "bundle_id", "requirements"], rnd.randrange(2, 6)):
        if k == "gate":
            e[k] = maybe(lambda: rnd.choice([gate, gate, gate, "plan_approval", "technical_approval", "x", None]))
        elif k == "mode":
            e[k] = maybe(lambda: rnd.choice(["automatic", "automatic", "manual", "Automatic", None]))
        elif k == "satisfiable":
            e[k] = maybe(lambda: rnd.choice([True, True, False, 0, 1, "", "x", None]))
        elif k == "bundle_id":
            e[k] = bundle()
        else:
            e[k] = maybe(lambda: [requirement() for _ in range(rnd.randrange(0, 4))], 0.08)
    return maybe(lambda: e, 0.04)


def record():
    r = {"status": "CURRENT", "basis": "EXTERNAL_APPROVE", "reviewed_bundle_id": "b1",
         "approved_review_content_id": "c1", "review_content_manifest": [{"path": "a"}],
         "user_confirmation": "approve w implementation"}
    if rnd.random() < 0.3:
        k = rnd.choice(list(r))
        r[k] = value()
    return maybe(lambda: r, 0.04)


def make():
    wid = rnd.choice(["w", "w", "w", "it's", "é", ""])
    if fam == "confirm":
        i, s = an_id(), a_stage()
        return "validate_user_confirmation", [text(i, s)], {"work_item_id": i, "stage": s}
    if fam == "basis":
        i, s = an_id(), a_stage()
        kw = {"latest_round_status": maybe(lambda: rnd.choice(["APPROVE", "APPROVE", "REVISE", "BLOCK", "approve",
                                                              "Block", ""]), 0.06),
              "feedback_bundle_id": bundle() if rnd.random() < 0.85 else None,
              "current_bundle_id": bundle() if rnd.random() < 0.5 else "b1",
              "user_confirmation": text(i, s) if rnd.random() < 0.9 else None, "work_item_id": i, "stage": s}
        if rnd.random() < 0.6:
            kw["pinned_block"] = maybe(lambda: rnd.random() < 0.15, 0.1)
        return "resolve_approval_basis", [], kw
    if fam == "policy":
        s = rnd.choice(["plan", "plan", "implementation", "implementation", "implementation", "acceptance", None,
                        ["plan"], "Plan"])
        return "resolve_policy_approval_basis", [state(wid), wid, s, evaluation(s)], {}
    fn = rnd.choice(["record_technical_review_block_pin", "apply_technical_approval", "mark_technical_approval_stale"])
    if fn == "record_technical_review_block_pin":
        return fn, [state(wid), wid], {"bundle_id": rnd.choice(["b1", "b2", ""]), "review_content_id": "r",
                                       "now": rnd.choice(["t", "é"])}
    if fn == "apply_technical_approval":
        return fn, [state(wid), wid, record(), "t"], {}
    return fn, [state(wid), wid, "t"], {}


def py_frame(fn, args, kwargs):
    try:
        r = getattr(w, "ps11_" + fn)(*copy.deepcopy(args), **copy.deepcopy(kwargs))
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
    elif kind == "#str" and fam in ("confirm", "basis", "policy"):
        kind += " " + a.split(b"\n", 1)[1].decode()
    kinds[kind] = kinds.get(kind, 0) + 1
    if a != b:
        bad += 1
        if bad <= 8:
            print("MISMATCH", item[0], json.dumps(item[1:], ensure_ascii=True)[:600])
            print("  py:", a[:300])
            print("  rs:", b[:300])
print("family", fam, "n", N, "seed", seed, "mismatches", bad, "kinds", json.dumps(kinds, sort_keys=True))
