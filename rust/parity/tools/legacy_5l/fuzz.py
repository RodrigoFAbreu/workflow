#!/usr/bin/env python3
"""Bounded differential fuzz of the slice 5l functions: Python in process (through the same `ps10_*`
parity wrappers as the cases, one call at a time), Rust through the shim. Families: `import`
(import_legacy_work_item), `retire` (retire_legacy_work_item) and `migrate`
(migrate_plan_review_stage_keys). States are drawn plausible and, at a rate, mistyped anywhere.
Nesting stays below the writer's limit (the `DIV-NESTING` pins). Needs the debug shim (`cargo build`,
or PARITY_RUST_TARGET); reads the frozen `scripts/` (the parity oracle). Prints the mismatch count and
the outcome kinds; N is at most 20,000; wrap the run in `timeout` and the D-013 cap, with TMPDIR
outside the repository.
Usage: fuzz.py FAMILY N SEED   (FAMILY: import retire migrate)"""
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

IDS = ["w", "legacy-1", "old", "a", "b"] * 6 + ["it's", 'say "hi"', "é", "A", "", " ", "a\nb", "x" * 64, "x" * 65, "ok\n"]
PHASES = ["LEGACY_READY", "LEGACY_READY", "MILESTONE_COMPLETE", "PLANNING", "IMPLEMENTING", "legacy_ready", "", "LEGACY_READY "]
LOW, UP = ["local_model_plan_review", "manual_external_plan_review"], ["LOCAL_MODEL_PLAN_REVIEW", "MANUAL_EXTERNAL_PLAN_REVIEW"]


def scalar():
    return rnd.choice([None, True, False, 0, 1, -1, 7, 10 ** 20, rnd.choice(IDS), rnd.choice(PHASES)])


def value(depth=0):
    r = rnd.random()
    if depth >= 2 or r < 0.6:
        return scalar()
    if r < 0.8:
        return [value(depth + 1) for _ in range(rnd.randrange(0, 4))]
    return {rnd.choice(IDS): value(depth + 1) for _ in range(rnd.randrange(0, 3))}


def maybe(plain, p=0.08):
    return value() if rnd.random() < p else plain()


def stages():
    out = {}
    for _ in range(rnd.randrange(0, 5)):
        key = rnd.choice(LOW + UP + ["review_content_id", "other"])
        out[key] = rnd.choice([1, 2, True, None, "x", {"a": 1}, {"a": True}, [1]])
    return out


def item(kind):
    it = {}
    keys = ["phase", "current_checkpoint_id", "state_revision", "last_transition", "plan_review_stages",
            "parent_work_item_id", "z"]
    rnd.shuffle(keys)
    for k in keys:
        if rnd.random() < 0.8:
            if k == "phase":
                it[k] = maybe(lambda: rnd.choice(PHASES) if kind != "retire" else rnd.choice(PHASES[:2] * 3 + PHASES), 0.06)
            elif k == "state_revision":
                it[k] = maybe(lambda: rnd.choice([1, 2, 41, 0, True, 10 ** 25]), 0.1)
            elif k == "plan_review_stages":
                it[k] = maybe(lambda: rnd.choice([None, stages(), stages()]), 0.1)
            elif k == "parent_work_item_id":
                it[k] = maybe(lambda: rnd.choice([None, "old", "w", "a"]), 0.1)
            else:
                it[k] = value()
    return maybe(lambda: it, 0.04)


def state(kind, wid):
    items = {}
    for k in rnd.sample(["a", "b", wid, "old"], rnd.randrange(0, 4)):
        items[k] = item(kind)
    s = {"schema_version": 2, "work_items": maybe(lambda: items, 0.04)}
    if rnd.random() < 0.6:
        s["active_work_item_id"] = maybe(lambda: rnd.choice([None, "a", "b", wid]), 0.1)
    return maybe(lambda: s, 0.03)


# Confirmations: truthy and falsy values of every JSON type but a float (D-007), blank strings, case-folded text.
BLANK = [" ", "\t", "\n", " \n ", "\u00a0", "\u2003", "\r\n"]
NON_STR = [0, 1, -1, 2 ** 70, True, False, None, [], [0], ["x"], [[]], {}, {"a": 1}, {"": ""}]
FOLDED = ["I CONFIRM", "i confirm", "I Confirm", "\u0131 confirm", "\u0130 confirm", "ſ", "K", "\u212a", "ß", "SS", "ss"]
IMPORT_CONFIRMATIONS = ["I confirm", "c", ""] + BLANK + NON_STR + FOLDED


def retire_confirmation(rid):
    ok = "retirement of %s" % rid
    fold = [ok.upper(), ok.title(), ok.replace("i", "\u0131"), ok.replace("i", "\u0130"), ok.replace("s", "\u017f"),
            ok.replace("k", "\u212a"), ok + " ", " " + ok, ok + "\n", "retirement of %s" % rid.upper(),
            "retirement of %s" % rid.lower(), "retirement  of %s" % rid]
    return rnd.choice([ok] * 12 + ["retire %s" % rid, "retirement", ""] + fold + BLANK + NON_STR)


def make():
    wid = rnd.choice(IDS)
    if fam == "import":
        kw = {k: maybe(lambda: rnd.choice(["x", "y", None, ""]), 0.15) for k in
              ["plan_path", "registry_path", "base_commit", "reviewed_content_commit", "approved_review_content_id",
               "legacy_evidence", "now"]}
        kw["user_confirmation"] = maybe(lambda: rnd.choice(IMPORT_CONFIRMATIONS), 0.15)
        kw["work_item_id"] = maybe(lambda: wid, 0.04)
        return "import_legacy_work_item", [state("import", wid)], kw
    if fam == "retire":
        rid = rnd.choice(["old", "old", "old", "a", "it's", "é"])
        conf = retire_confirmation(rid)
        st = state("retire", rid)
        if isinstance(st, dict) and isinstance(st.get("work_items"), dict) and rnd.random() < 0.8:
            st["work_items"][rid] = {"phase": "LEGACY_READY", "state_revision": maybe(lambda: rnd.choice([1, 5]), 0.1)}
        return "retire_legacy_work_item", [st, maybe(lambda: rid, 0.03), maybe(lambda: "t", 0.1), conf], {}
    return "migrate_plan_review_stage_keys", [state("migrate", wid)], {}


def py_frame(fn, args, kwargs):
    try:
        r = getattr(w, "ps10_" + fn)(*copy.deepcopy(args), **kwargs)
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
    kinds[kind] = kinds.get(kind, 0) + 1
    if a != b:
        bad += 1
        if bad <= 8:
            print("MISMATCH", item[0], json.dumps(item[1], ensure_ascii=True)[:600], json.dumps(item[2], ensure_ascii=True)[:300])
            print("  py:", a[:300])
            print("  rs:", b[:300])
print("family", fam, "n", N, "seed", seed, "mismatches", bad, "kinds", dict(sorted(kinds.items())))
