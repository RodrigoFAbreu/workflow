#!/usr/bin/env python3
"""Bounded differential fuzz of the slice 5o functions: Python in process (through the same `ps13_*`
parity wrappers as the cases), Rust through the shim. Families: `bundle` (record_bundle_generation:
stages, outcomes and phases drawn from the members, their near misses and wrong types, with the
IMPLEMENTING exception's version, the functional-review marker and the revisions), `transitions`
(enter_applying_review_feedback and apply_implementation_provenance_recovery), `confirm`
(validate_implementation_provenance_recovery_confirmation: texts assembled from the id, the commit,
near misses, case variants, abbreviations, whitespace of every kind, other ids and commits and random
code points, with wrong-typed arguments at a rate) and `local` (record_local_implementation_review and
validate_local_implementation_review_preconditions: verdicts, versions, phases, ledgers, counts,
audits and verdict texts). Nesting stays below the writer's limit (the `DIV-NESTING` pins). Needs the
debug shim (`cargo build`, or PARITY_RUST_TARGET); reads the frozen `scripts/` (the parity oracle).
Prints the mismatch count and the outcome kinds; N is at most 20,000; wrap the run in `timeout` and the
D-013 cap, with TMPDIR outside the repository.
Usage: fuzz.py FAMILY N SEED   (FAMILY: bundle transitions confirm local)"""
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

PHASES = sorted(ws.KNOWN_PHASES)
WS = [" ", "\t", "\n", "\r", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e", "\x1f", "\x85", "\xa0", " ",
      " ", " ", " ", " ", " ", " ", " ", " ", "　"]
NOT_WS = ["​", "‌", "‍", "﻿", "᠎", "\x00", "\x7f", "⠀", "ㅤ", "\xad",
          "‎", "‏", "‮", "́", "İ", "ı", "K", "ﬁ", "\xdf"]
SHA = "0123456789abcdef0123456789abcdef01234567"
SHAS = [SHA, "fedcba9876543210fedcba9876543210fedcba98", SHA[:7], SHA[:12], SHA.upper(), "abc", "HEAD"]
IDS = ["milestone-8", "milestone-80", "w", "W", "it's", 'say "hi"', "café", "café", "\U0001f600",
       "", " ", "a\nb", "legacy-plan", "a.*b", "été", "K-1"]


def rand_char():
    while True:
        c = rnd.randrange(0, 0x110000)
        if not 0xD800 <= c <= 0xDFFF:
            return chr(c)


def mutate(word):
    """A near miss of `word`: case, a dropped, doubled or inserted character, a space or newline at an
    end, a NUL, a random code point, a prefix or an extension."""
    if not word:
        return rnd.choice(["", " ", rand_char()])
    k = rnd.randrange(10)
    i = rnd.randrange(len(word))
    if k == 0:
        return word.lower() if word != word.lower() else word.upper()
    if k == 1:
        return word[:i] + word[i + 1:]
    if k == 2:
        return word[:i] + word[i] + word[i:]
    if k == 3:
        return word[:i] + rnd.choice(NOT_WS + WS) + word[i:]
    if k == 4:
        return rnd.choice([" ", "\t"]) + word
    if k == 5:
        return word + rnd.choice([" ", "\n", "\x00", "\xa0"])
    if k == 6:
        return word[:i] + rand_char() + word[i + 1:]
    if k == 7:
        return word[:rnd.randrange(len(word))]
    if k == 8:
        return word[rnd.randrange(1, len(word) + 1):] if len(word) > 1 else word + "X"
    return word + rnd.choice(["X", "s", "_X", "-x"])


def scalar():
    return rnd.choice([None, True, False, 0, 1, -1, 7, 10 ** 20, 2 ** 64 - 1, "", "x", "1", "2.2", "it's", "é",
                       [], {}, ["x"], {"a": 1}])


def value(depth=0):
    r = rnd.random()
    if depth >= 2 or r < 0.6:
        return scalar()
    if r < 0.8:
        return [value(depth + 1) for _ in range(rnd.randrange(0, 4))]
    return {rnd.choice(["a", "status", "verdict", "x"]): value(depth + 1) for _ in range(rnd.randrange(0, 3))}


def maybe(plain, p=0.06):
    return value() if rnd.random() < p else plain()


def member_or_near(members, p_near=0.25):
    m = rnd.choice(members)
    return mutate(m) if rnd.random() < p_near else m


def a_phase(likely):
    r = rnd.random()
    if r < 0.5:
        return rnd.choice(likely)
    if r < 0.7:
        return rnd.choice(PHASES)
    if r < 0.9:
        return mutate(rnd.choice(likely))
    return value()


def a_version():
    return maybe(lambda: rnd.choice(["2.2", "2.2", "2.1", "1", "1", "2.3", None, "@absent", mutate("2.2"), mutate("1")]),
                 0.08)


def a_revision():
    return maybe(lambda: rnd.choice(["@absent", 1, 2, 7, 0, -1, True, False, 10 ** 20, 2 ** 64 - 1, None, "3", ""]), 0.08)


def put(item, key, v):
    if v != "@absent":
        item[key] = v


def work_item(likely, extra=(), version=None):
    item = {}
    keys = ["work_item_id", "phase", "governing_workflow_version", "state_revision", "last_transition", "z",
            "technical_approval", "implementation_revision", "reviewed_implementation_head"] + list(extra)
    rnd.shuffle(keys)
    for k in keys:
        if rnd.random() < (0.05 if k in ("work_item_id", "governing_workflow_version") else 0.25) and k != "phase":
            continue
        if k == "work_item_id":
            put(item, k, maybe(lambda: rnd.choice(["w", "w", "it's", "\u00e9"]), 0.1))
        elif k == "phase":
            put(item, k, a_phase(likely) if rnd.random() < 0.95 else "@absent")
        elif k == "governing_workflow_version":
            put(item, k, version if version is not None and rnd.random() < 0.7 else a_version())
        elif k in ("state_revision", "implementation_revision"):
            put(item, k, a_revision())
        elif k == "technical_approval":
            put(item, k, maybe(lambda: rnd.choice([
                {"status": member_or_near(["STALE"], 0.3)}, {"status": "CURRENT"}, {}, None, {"basis": "x"},
                {"status": rnd.choice([None, True, 1, ["STALE"]])}]), 0.15))
        elif k == "implementation_review_stages":
            put(item, k, ledger())
        elif k == "review_round_counts":
            put(item, k, counts())
        elif k == "optional_findings":
            put(item, k, maybe(lambda: {}, 0.2))
        else:
            put(item, k, scalar())
    return maybe(lambda: item, 0.03)


def state(wid, likely, extra=(), version=None):
    items = {}
    for k in rnd.sample([wid, "v", "x"], rnd.randrange(1, 4)):
        items[k] = work_item(likely, extra, version)
    if rnd.random() < 0.92 and wid not in items:
        items[wid] = work_item(likely, extra, version)
    return maybe(lambda: {"schema_version": 2, "work_items": maybe(lambda: items, 0.03)}, 0.03)


def ledger():
    entry = lambda: maybe(lambda: {"bundle_id": "b0", "verdict": member_or_near(["APPROVE"], 0.2), "round": 1,
                                   "completed_at": "t"}, 0.1)
    led = {}
    for k in rnd.sample(["review_content_id", "LOCAL_MODEL_IMPLEMENTATION_REVIEW",
                         "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"], rnd.randrange(0, 4)):
        led[k] = "d" * 64 if k == "review_content_id" else rnd.choice([None, entry()])
    return maybe(lambda: rnd.choice([None, led, led]), 0.1)


def counts():
    pair = lambda: maybe(lambda: {"local": rnd.choice([0, 1, 5, True, -1]), "external": rnd.choice([0, 2])}, 0.1)
    return maybe(lambda: rnd.choice([None, {"plan": None, "implementation": pair()},
                                     {"plan": pair(), "implementation": pair()}, {"implementation": pair()}]), 0.08)


def an_id():
    r = rnd.random()
    if r < 0.04:
        return rnd.choice([None, 0, 5, True, False, [], ["w"], {}, {"w": 1}])
    if r < 0.2:
        return mutate(rnd.choice(IDS))
    return rnd.choice(IDS)


def a_commit():
    r = rnd.random()
    if r < 0.04:
        return rnd.choice([None, 0, 5, True, False, [], [SHA], {}, {SHA: 1}])
    if r < 0.2:
        return mutate(rnd.choice(SHAS))
    return rnd.choice(SHAS)


def piece(wid, commit):
    r = rnd.random()
    if r < 0.25 and isinstance(wid, str):
        return wid
    if r < 0.5 and isinstance(commit, str):
        return commit
    if r < 0.62:
        return mutate(wid if isinstance(wid, str) else "w")
    if r < 0.74:
        return mutate(commit if isinstance(commit, str) else SHA)
    if r < 0.8:
        return (commit if isinstance(commit, str) else SHA)[:rnd.randrange(0, 41)]
    if r < 0.86:
        return rnd.choice(IDS + SHAS)
    if r < 0.92:
        return "".join(rnd.choice(WS) for _ in range(rnd.randrange(1, 4)))
    if r < 0.96:
        return "".join(rand_char() for _ in range(rnd.randrange(1, 4)))
    return rnd.choice(["recover", "yes", "I confirm", ",", ".", "'", '"', "\\"])


def text(wid, commit):
    r = rnd.random()
    if r < 0.04:
        return rnd.choice([None, 0, False, True, 5, [], ["x"], {}, {"a": 1}])
    if r < 0.12:
        return "".join(rnd.choice(WS + NOT_WS) for _ in range(rnd.randrange(0, 4)))
    sep = rnd.choice(["", " ", " ", " ", rnd.choice(WS), rnd.choice(NOT_WS)])
    if r < 0.45 and isinstance(wid, str) and isinstance(commit, str):
        parts = [wid, commit] + [piece(wid, commit) for _ in range(rnd.randrange(0, 3))]
        rnd.shuffle(parts)
        return sep.join(parts)
    return sep.join(piece(wid, commit) for _ in range(rnd.randrange(1, 5)))


FINDINGS = ["## Optional findings\n\n- O1: rename the helper\n- O2: add a test\n", "## Optional findings\n- None.\n",
            "## Findings\n- B1: x\n", "", "## Optional findings\n### O1 a\nbody\n"]


def audit():
    a = {}
    for k in rnd.sample(["verdict_sha256", "run_ref", "reviewer_model"], rnd.randrange(0, 4)):
        a[k] = maybe(lambda: rnd.choice({"verdict_sha256": ["a" * 64, "a" * 64, "A" * 64, "a" * 63, None],
                                         "run_ref": ["r", None, 5, ""], "reviewer_model": ["m", None, "", " "]}[k]), 0.05)
    return maybe(lambda: rnd.choice([None, a, a]), 0.05)


def make():
    wid = rnd.choice(["w", "w", "w", "it's", "é", ""])
    now = rnd.choice(["t", "2026-12-07T00:00:00Z", "é", ""])
    if fam == "bundle":
        kw = {"stage": maybe(lambda: member_or_near(["implementation", "post-fix"], 0.15), 0.06),
              "head": maybe(lambda: rnd.choice(["h", SHA, ""]), 0.1), "now": now}
        if rnd.random() < 0.7:
            kw["outcome"] = maybe(lambda: member_or_near(["ordinary", "same_content"], 0.15), 0.06)
        stage = kw["stage"]
        likely = {"implementation": ["SELF_REVIEWING_IMPLEMENTATION", "IMPLEMENTING"],
                  "post-fix": ["APPLYING_REVIEW_FEEDBACK", "AWAITING_FUNCTIONAL_REVIEW"]}.get(
            stage if isinstance(stage, str) else "", ["SELF_REVIEWING_IMPLEMENTATION", "APPLYING_REVIEW_FEEDBACK"])
        return "record_bundle_generation", [state(wid, likely, (), rnd.choice(["1", "2.2", "2.1"])), wid], kw
    if fam == "transitions":
        if rnd.random() < 0.5:
            return "enter_applying_review_feedback", [state(wid, ["AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"]), wid,
                                                      now], {}
        likely = ["AWAITING_LOCAL_IMPLEMENTATION_REVIEW", "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
                  "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"]
        return "apply_implementation_provenance_recovery", [state(wid, likely), wid, now], {}
    if fam == "confirm":
        i, c = an_id(), a_commit()
        return ("validate_implementation_provenance_recovery_confirmation", [text(i, c)],
                {"work_item_id": i, "superseded_commit": c})
    extra = ("implementation_review_stages", "review_round_counts", "optional_findings")
    likely = ["AWAITING_LOCAL_IMPLEMENTATION_REVIEW"]
    if rnd.random() < 0.2:
        return "validate_local_implementation_review_preconditions", [work_item(likely, extra, "2.2")], {}
    kw = {"verdict": maybe(lambda: member_or_near(["APPROVE", "REVISE", "BLOCK"], 0.15), 0.06),
          "bundle_id": maybe(lambda: rnd.choice(["b1", ""]), 0.1), "review_content_id": rnd.choice(["c" * 64, "", "c"]),
          "round": maybe(lambda: rnd.choice([1, 2, None]), 0.1), "now": now}
    if rnd.random() < 0.5:
        kw["audit"] = audit()
    if rnd.random() < 0.5:
        kw["verdict_text"] = rnd.choice(FINDINGS + [None])
    return "record_local_implementation_review", [state(wid, likely, extra, "2.2"), wid], kw


def py_frame(fn, args, kwargs):
    try:
        r = getattr(w, "ps13_" + fn)(*copy.deepcopy(args), **copy.deepcopy(kwargs))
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
    elif kind == "#json" and item[0] == "record_local_implementation_review":
        kind += " same" if b'"same":true' in a else " new"
    kinds[kind] = kinds.get(kind, 0) + 1
    if a != b:
        bad += 1
        if bad <= 8:
            print("MISMATCH", item[0], json.dumps(item[1:], ensure_ascii=True)[:600])
            print("  py:", a[:300])
            print("  rs:", b[:300])
print("family", fam, "n", N, "seed", seed, "mismatches", bad, "kinds", json.dumps(kinds, sort_keys=True))
