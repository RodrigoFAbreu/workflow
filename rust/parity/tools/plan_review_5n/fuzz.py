#!/usr/bin/env python3
"""Bounded differential fuzz of the slice 5n functions: Python in process (through the same `ps12_*`
parity wrappers as the cases), Rust through the shim. Families: `bind` (bind_plan_review_bundle),
`withdraw` (withdraw_plan_review), `record` (record_local_plan_review), `marker`
(ensure_plan_review_binding_marker) and `checks` (validate_local_plan_review_preconditions,
assert_plan_review_entry_phase, _plan_review_binding_for_write, _assert_not_consumed,
_plan_amendment_is_open). States are drawn around the decision points: phases and their near misses,
the `plan_review_binding` record of each status with its facts mistyped or swapped at a rate, the
consumed history, the binding's ids and revisions (near misses of case, a trailing space or newline, a
prefix, `int`/`bool`/`str` revisions), the amendment history and the revision counters. Nesting stays
below the writer's limit (the `DIV-NESTING` pins). Needs the debug shim (`cargo build`, or
PARITY_RUST_TARGET); reads the frozen `scripts/` (the parity oracle). Prints the mismatch count and the
outcome kinds; N is at most 20,000; wrap the run in `timeout` and the D-013 cap, with TMPDIR outside
the repository.
Usage: fuzz.py FAMILY N SEED   (FAMILY: bind withdraw record marker checks)"""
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

A, B, C, D = ("a" * 64, "b" * 64, "c" * 64, "d" * 64)
IDS = [A, B, D]
PHASES = (["AWAITING_LOCAL_PLAN_REVIEW"] * 3 + ["AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL",
          "PLANNING", "REVISING_PLAN", "REVISING_PLAN", "AMENDING_PLAN", "AMENDING_PLAN", "IMPLEMENTING",
          "MILESTONE_COMPLETE", "SELF_REVIEWING_IMPLEMENTATION"])


def near(s):
    """A near miss of the string `s`."""
    k = rnd.randrange(7)
    if k == 0:
        return s.upper() if s != s.upper() else s.lower()
    if k == 1:
        return s + " "
    if k == 2:
        return s + "\n"
    if k == 3:
        return " " + s
    if k == 4:
        return s[:-1]
    if k == 5:
        return s.title()
    return s + s[-1:]


def scalar():
    return rnd.choice([None, True, False, 0, 1, 2, 3, -1, 10 ** 20, "", "3", "x", "it's", "é", [], {}, [3], {"a": 1}])


def maybe(plain, p=0.06):
    if rnd.random() < p:
        return scalar() if rnd.random() < 0.7 else (near(plain()) if isinstance(v := plain(), str) and v else v)
    return plain()


def an_id():
    r = rnd.random()
    if r < 0.1:
        return near(rnd.choice(IDS))
    if r < 0.14:
        return scalar()
    return rnd.choice(IDS)


def revision():
    r = rnd.random()
    if r < 0.08:
        return rnd.choice([True, False, 0, -1, "3", None, [3], 10 ** 20])
    return rnd.choice([1, 2, 3, 3, 3, 4])


def phase():
    r = rnd.random()
    if r < 0.06:
        return near(rnd.choice(PHASES))
    if r < 0.1:
        return scalar()
    if r < 0.11:
        return "@absent"
    return rnd.choice(PHASES)


def consumed_fact():
    legacy = rnd.random() < 0.4
    f = {"review_content_id": None if legacy else an_id(), "plan_revision": revision(), "legacy": legacy}
    if rnd.random() < 0.08:
        k = rnd.choice(list(f))
        f[k] = scalar() if rnd.random() < 0.7 else None
    return f


def pair(keys):
    f = {"review_content_id": an_id(), "plan_revision": revision()}
    if "bundle_id" in keys:
        f = {"review_content_id": f["review_content_id"], "bundle_id": rnd.choice([C, C, D, "x"]),
             "plan_revision": f["plan_revision"]}
    if rnd.random() < 0.05:
        f.pop(rnd.choice(list(f)))
    return f


def record():
    status = rnd.choice(["CONSUMED", "PUBLISHED", "PUBLISHED", "BOUND", "BOUND"])
    if rnd.random() < 0.05:
        status = near(status) if rnd.random() < 0.6 else scalar()
    r = {"status": status, "at": rnd.choice(["t", "t", "", 5]),
         "consumed": consumed_fact() if rnd.random() < 0.5 else None,
         "published": pair(()) if status in ("PUBLISHED", "BOUND") or rnd.random() < 0.1 else None,
         "bound": pair(("bundle_id",)) if status == "BOUND" or rnd.random() < 0.05 else None}
    if rnd.random() < 0.04:
        r.pop(rnd.choice(list(r)))
    if rnd.random() < 0.03:
        return scalar()
    return r


def history():
    r = rnd.random()
    if r < 0.05:
        return scalar()
    ids = sorted(set(rnd.sample(IDS, rnd.randrange(0, 3))))
    if rnd.random() < 0.05:
        ids = list(reversed(ids)) + ([near(A)] if rnd.random() < 0.5 else [])
    return ids


def amendments():
    out = []
    for _ in range(rnd.randrange(0, 3)):
        e = {}
        if rnd.random() < 0.5:
            e["resolved_at_plan_revision"] = rnd.choice([None, None, 2, 0, False, ""])
        if rnd.random() < 0.7:
            e["superseded_plan_approval"] = maybe(lambda: {"approved_review_content_id": maybe(lambda: rnd.choice(IDS), 0.15)}, 0.1)
        if rnd.random() < 0.7:
            e["superseded_plan_revision"] = maybe(lambda: rnd.choice([1, 2, 3]), 0.15)
        out.append(e if rnd.random() > 0.03 else scalar())
    return maybe(lambda: out, 0.05)


def work_item(wid):
    it = {}
    keys = ["work_item_id", "governing_workflow_version", "phase", "plan_revision", "state_revision",
            "plan_review_binding", "consumed_plan_review_content_ids", "amendment_history", "review_round_counts",
            "current_bundle_id", "plan_review_stages", "last_transition", "z"]
    rnd.shuffle(keys)
    for k in keys:
        if k == "work_item_id":
            it[k] = wid if rnd.random() < 0.95 else scalar()
        elif k == "governing_workflow_version":
            if rnd.random() < 0.97:
                it[k] = rnd.choice(["2.2", "2.2", "2.1"]) if rnd.random() < 0.95 else maybe(lambda: "2.2", 1)
        elif k == "phase":
            p = phase()
            if p != "@absent":
                it[k] = p
        elif k == "plan_revision":
            if rnd.random() < 0.95:
                it[k] = revision()
        elif k == "state_revision":
            if rnd.random() < 0.8:
                it[k] = maybe(lambda: rnd.choice([1, 5, 7]), 0.1)
        elif k == "plan_review_binding":
            if rnd.random() < 0.75:
                it[k] = record()
        elif k == "consumed_plan_review_content_ids":
            if rnd.random() < 0.3:
                it[k] = history()
        elif k == "amendment_history":
            if rnd.random() < 0.35:
                it[k] = amendments()
        elif k == "review_round_counts":
            if rnd.random() < 0.3:
                it[k] = maybe(lambda: {"plan": {"local": 1, "external": 0}, "implementation": None}, 0.2)
        elif rnd.random() < 0.3:
            it[k] = scalar()
    return it if rnd.random() > 0.02 else scalar()


def state(wid):
    items = {wid: work_item(wid)}
    if rnd.random() < 0.3:
        items["v"] = work_item("v")
    if rnd.random() < 0.02:
        items.pop(wid)
    return {"schema_version": 2, "work_items": items} if rnd.random() > 0.02 else scalar()


def binding():
    b = {"review_content_id": an_id(), "bundle_id": rnd.choice([C, D, "x", None]), "plan_revision": revision()}
    if rnd.random() < 0.05:
        if rnd.random() < 0.5:
            b.pop(rnd.choice(list(b)))
        else:
            b["extra"] = 1
    if rnd.random() < 0.02:
        return scalar()
    return b


def published_state(wid):
    """A state likely to bind: a non-ready phase, a PUBLISHED record matching a binding."""
    b = {"review_content_id": an_id(), "bundle_id": C, "plan_revision": revision()}
    it = work_item(wid)
    if isinstance(it, dict) and rnd.random() < 0.6:
        it["phase"] = rnd.choice(["PLANNING", "REVISING_PLAN", "AMENDING_PLAN"])
        it["plan_revision"] = b["plan_revision"] if rnd.random() < 0.85 else revision()
        cons = consumed_fact() if rnd.random() < 0.5 else None
        it["plan_review_binding"] = {"status": "PUBLISHED", "at": "t", "consumed": cons,
                                     "published": {"review_content_id": b["review_content_id"] if rnd.random() < 0.85
                                                   else an_id(), "plan_revision": b["plan_revision"]},
                                     "bound": None}
    return {"schema_version": 2, "work_items": {wid: it}}, b


def make():
    wid = rnd.choice(["w", "w", "w", "it's", "é"])
    now = rnd.choice(["t", "é", ""])
    if fam == "bind":
        if rnd.random() < 0.5:
            s, b = published_state(wid)
            if rnd.random() < 0.1:
                b = binding()
        else:
            s, b = state(wid), binding()
        return "bind_plan_review_bundle", [s, wid], {"binding": b, "now": now}
    if fam == "withdraw":
        s = state(wid)
        if rnd.random() < 0.6 and isinstance(s, dict) and isinstance(s.get("work_items"), dict) and isinstance(s["work_items"].get(wid), dict):
            s["work_items"][wid]["phase"] = rnd.choice(["AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
                                                        "AWAITING_PLAN_APPROVAL"])
        return "withdraw_plan_review", [s, wid, now], {}
    if fam == "record":
        s = state(wid)
        if rnd.random() < 0.6 and isinstance(s, dict) and isinstance(s.get("work_items"), dict) and isinstance(s["work_items"].get(wid), dict):
            s["work_items"][wid]["phase"] = "AWAITING_LOCAL_PLAN_REVIEW"
        verdict = rnd.choice(["APPROVE", "APPROVE", "REVISE", "REVISE", "BLOCK"])
        if rnd.random() < 0.05:
            verdict = near(verdict)
        kw = {"verdict": verdict, "bundle_id": rnd.choice([C, "", None, 5]), "review_content_id": rnd.choice(IDS),
              "round": rnd.choice([1, 2, 0, None, True]), "now": now}
        if rnd.random() < 0.3:
            kw["audit"] = rnd.choice([None, {"verdict_sha256": "f" * 64, "run_ref": "r"},
                                      {"verdict_sha256": "f" * 64, "run_ref": None, "reviewer_model": "m"}, {}, "x"])
        if rnd.random() < 0.3:
            kw["verdict_text"] = rnd.choice([None, "", "## Optional findings\n\n- O1: a\n- O2: b\n", "Status: x\n"])
        return "record_local_plan_review", [s, wid], kw
    if fam == "marker":
        s = state(wid)
        if rnd.random() < 0.6 and isinstance(s, dict) and isinstance(s.get("work_items"), dict) and isinstance(s["work_items"].get(wid), dict):
            it = s["work_items"][wid]
            it["phase"] = rnd.choice(["REVISING_PLAN", "AMENDING_PLAN", "AMENDING_PLAN"])
            if rnd.random() < 0.7:
                it.pop("plan_review_binding", None)
        return "ensure_plan_review_binding_marker", [s, wid, now], {}
    # checks
    it = work_item(wid)
    fn = rnd.choice(["validate_local_plan_review_preconditions", "assert_plan_review_entry_phase",
                     "_plan_review_binding_for_write", "_assert_not_consumed", "_plan_amendment_is_open"])
    if fn == "validate_local_plan_review_preconditions":
        return fn, [it], {}
    if fn == "assert_plan_review_entry_phase":
        return fn, [it, wid], {"command": rnd.choice(["/milestone-plan", "/apply-plan-review"])}
    if fn == "_plan_review_binding_for_write":
        return fn, [it, wid], {}
    if fn == "_assert_not_consumed":
        rec = (it.get("plan_review_binding") if isinstance(it, dict) and rnd.random() < 0.8 else
               rnd.choice([None, record(), {"consumed": consumed_fact()}]))
        return fn, [it, rec, wid, an_id(), revision()], {}
    return fn, [it], {}


def py_frame(fn, args, kwargs):
    try:
        r = getattr(w, "ps12_" + fn)(*copy.deepcopy(args), **copy.deepcopy(kwargs))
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
    elif kind == "#json" and item[0] in ("bind_plan_review_bundle", "record_local_plan_review",
                                         "ensure_plan_review_binding_marker"):
        kind += " same" if b'"same":true' in a else " new"
    kinds[kind] = kinds.get(kind, 0) + 1
    if a != b:
        bad += 1
        if bad <= 8:
            print("MISMATCH", item[0], json.dumps(item[1:], ensure_ascii=True)[:700])
            print("  py:", a[:300])
            print("  rs:", b[:300])
print("family", fam, "n", N, "seed", seed, "mismatches", bad, "kinds", json.dumps(kinds, sort_keys=True))
