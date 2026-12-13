#!/usr/bin/env python3
"""Bounded differential fuzz of the slice 5p functions that read only their arguments: Python in process
(through the same `ps14_*` parity wrappers as the cases), Rust through the shim. Families: `audit`
(local_review_audit with a canned effective policy and mode: stages, near misses of the stage and of
`distinct_reviewer_models`, governing versions, verdict texts and paths), `ledger` (_policy_ledger_inputs),
`evidence` (build_policy_evidence: evaluations and adoptions with each value mistyped or falsy at a
rate), `trailer` (gate_satisfied_by_trailer), `child` (create_remediation_child_work_item: parents,
children whose `parent_work_item_id` is the id, a near miss or a standin, configurations, collisions)
and `applied` (mark_pr_key_applied: applied lists, strings and dicts holding the key, near misses and
standins of it, broken evidence, revisions). The two functions that read the repository are covered
by the cases only. Nesting stays below the writer's limit (the `DIV-NESTING` pins), and no dict key
that is not a `str` reaches a result (`DIV-NONSTR-KEYS`). Needs the debug shim (`cargo build`, or
PARITY_RUST_TARGET); reads the frozen `scripts/` (the parity oracle). Prints the mismatch count and the
outcome kinds; N is at most 20,000; wrap the run in `timeout` and the D-013 cap.
Usage: fuzz.py FAMILY N SEED   (FAMILY: audit ledger evidence trailer child applied)"""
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

WS = [" ", "\t", "\n", "\r", "\x0b", "\x0c", "\x85", "\xa0", "　"]
ODD = ["\x00", "​", "é", "\U0001f600", "İ", "ß", "K"]


def rand_char():
    while True:
        c = rnd.randrange(0, 0x110000)
        if not 0xD800 <= c <= 0xDFFF:
            return chr(c)


def near(word):
    """A near miss of `word`: case, spaces, a newline, a NUL, a prefix, a suffix, or one edit."""
    if not word:
        return rnd.choice(["", " ", rand_char()])
    k = rnd.randrange(9)
    i = rnd.randrange(len(word))
    return [word.upper(), word.title(), " " + word, word + " ", word + "\n", word + "\x00", word[:-1],
            word + rnd.choice(["s", "0", "-x"]), word[:i] + rnd.choice(WS + ODD + [rand_char()]) + word[i + 1:]][k]


def scalar():
    return rnd.choice([None, 0, 1, -1, 5, True, False, "", "a", "é", 10 ** 30, 2 ** 63 - 1, 2 ** 64 - 1])


def value(depth=0):
    r = rnd.random()
    if depth > 3 or r < 0.55:
        return scalar()
    if r < 0.75:
        return [value(depth + 1) for _ in range(rnd.randrange(4))]
    return {rnd.choice(["a", "b", "id", "met", "detail", "é", ""]): value(depth + 1) for _ in range(rnd.randrange(4))}


def maybe(make, rate=0.08):
    """`make()`, or at `rate` a value of another type (falsy ones included)."""
    if rnd.random() < rate:
        return rnd.choice([None, 0, "", [], {}, False, True, 5, "abc", ["a"], {"a": 1}])
    return make()


def audit():
    stage = rnd.choice(["plan"] * 3 + ["implementation"] * 3 + ["acceptance", near("plan"), near("implementation")])
    gv = maybe(lambda: rnd.choice(["1", "2.1", "2.2", "2.10", near("2.1"), None, 22]), 0.05)
    req = maybe(lambda: rnd.choice([["distinct_reviewer_models"], [], ["x", "distinct_reviewer_models"],
                                    [near("distinct_reviewer_models")], "distinct_reviewer_models",
                                    {"distinct_reviewer_models": 1}]), 0.08)
    gate = maybe(lambda: {"human": maybe(lambda: rnd.random() < 0.3, 0.1), "require": req}, 0.05)
    seam = {"effective": maybe(lambda: {"policy": maybe(lambda: {"plan_approval": gate, "technical_approval": gate},
                                                        0.04)}, 0.03)}
    if rnd.random() < 0.15:
        seam["mode"] = rnd.choice(["automatic", "human"])
    state = maybe(lambda: {"work_items": maybe(lambda: {"w": maybe(lambda: {"governing_workflow_version": gv}, 0.05)},
                                                0.04)}, 0.03)
    text = rnd.choice(["Status: APPROVE\nReviewer model: anthropic/x\n", "Status: APPROVE\n", "",
                       "Reviewer model: " + near("openai/y") + "\n", "".join(rand_char() for _ in range(8))])
    path = rnd.choice(["x", "", "a b", "é\n", "\x00", ".ai-review/w/feedback/REVIEW_FEEDBACK.md"])
    return "local_review_audit", [".", state, "w", stage], {"feedback_text": text, "feedback_path": path, "seam": seam}


def ledger_entry():
    e = {}
    for k in ["bundle_id", "verdict", "round", "verdict_sha256", "run_ref", "reviewer_model", "extra"]:
        if rnd.random() < 0.7:
            e[k] = value(2)
    return e if rnd.random() < 0.9 else rnd.choice([None, 5, "abc", [], ["a"], 0, False, True])


def requirement():
    return maybe(lambda: rnd.choice([{"id": "x", "met": rnd.random() < 0.5, "detail": "d"},
                                     [["id", "x"], ["met", True]], ["ab", "cd"], [], "", [[1, 2, 3]],
                                     [{"a": 1, "b": 2}], {"z": value(2)}]), 0.12)


def evaluation():
    e = {"policy_digest": maybe(lambda: "b" * 64, 0.05), "source": maybe(lambda: "default", 0.05),
         "digests": maybe(lambda: {"file": value(1), "adopted": maybe(lambda: rnd.choice([None, "a" * 64, "", 0, 1]), 0.1),
                                   "floor": value(1)}, 0.05),
         "requirements": maybe(lambda: [requirement() for _ in range(rnd.randrange(4))], 0.05),
         "evidence": maybe(lambda: {"review_content_id": value(1), "gate_status_digest": value(1),
                                    "ledger": maybe(lambda: {rnd.choice(["local", "manual", "é"]): ledger_entry()
                                                             for _ in range(rnd.randrange(3))}, 0.06)}, 0.05)}
    for k in list(e):
        if rnd.random() < 0.03:
            del e[k]
    for k in ["file", "adopted", "floor"]:
        if isinstance(e.get("digests"), dict) and rnd.random() < 0.03:
            e["digests"].pop(k, None)
    return e


def evidence():
    state = maybe(lambda: {"gate_policy_adoption": maybe(lambda: {"adopted_at": value(1)} if rnd.random() < 0.8 else {},
                                                         0.15)}, 0.05)
    return "build_policy_evidence", [".", state, maybe(evaluation, 0.03)], {"now": rnd.choice(["t", "é", ""])}


def trailer():
    d = rnd.choice(["b" * 64, "", "é" * 20, "\U0001f600" * 14, "é" * 10, near("b" * 13), [1, 2], list(range(15)),
                    {}, {"a": 1}, None, 5, 0, True, False])
    rec = maybe(lambda: {"policy_evidence": maybe(lambda: {"policy_digest": d} if rnd.random() < 0.95 else {}, 0.05)}, 0.05)
    return "gate_satisfied_by_trailer", [rec], {}


def child():
    pid = rnd.choice(["p"] * 6 + ["p-x", "1", "p" * 50] * 2 + ["P", "é", "p" * 51, "True", "a b", ""])
    items = {pid: maybe(lambda: {"work_item_type": maybe(lambda: rnd.choice(["process", "product", near("product")]), 0.06),
                                 "work_item_kind": maybe(lambda: rnd.choice(["process", "product", "synthetic",
                                                                             near("synthetic")]), 0.06)}, 0.04)}
    for i in range(rnd.randrange(4)):
        parent = rnd.choice([pid, pid, near(pid), 1, True, None, [pid], {pid: 1}, "q"])
        items[rnd.choice(["c%d" % i, "%s-remediation-%d" % (pid, i + 1), "%s-remediation-%d" % (pid, i + 2)])] = \
            maybe(lambda: {"parent_work_item_id": parent}, 0.04)
    if rnd.random() < 0.05:
        items.pop(pid)
    state = maybe(lambda: {"schema_version": 1, "work_items": maybe(lambda: items, 0.03)}, 0.03)
    gv = rnd.choice(["2.2"] * 5 + ["2.1", "1", near("2.1"), 2, True, None])
    config = maybe(lambda: {"default_workflow_version": gv,
                            "supported_versions": maybe(lambda: rnd.choice([[gv]] * 5 + [["2.2"], [], "2.2 2.1", {"2.2": 1}]),
                                                        0.05)}, 0.04)
    return "create_remediation_child_work_item", [state, config], {
        "parent_work_item_id": pid, "plan_path": rnd.choice(["p.md", "é", ""]), "registry_path": "r.json",
        "base_commit": rnd.choice(["abc", ""]), "now": rnd.choice(["t", "é"])}


KEY = "changes_requested:R1"


def applied():
    key = rnd.choice([KEY, KEY, near(KEY), "", "1", "True"])
    lst = maybe(lambda: rnd.choice([[], [KEY], ["a", KEY], [near(KEY)], [1], [True], [[KEY]], "x " + KEY,
                                    KEY, {KEY: 1}, {"x": 1}, "other"]), 0.08)
    pr_keys = maybe(lambda: {"reopened_for": [KEY], "applied": lst} if rnd.random() < 0.95 else {"reopened_for": []}, 0.05)
    ev = maybe(lambda: {k: v for k, v in [("functional", {}), ("pr", None), ("pr_reported", None), ("pr_keys", pr_keys),
                                          ("extra", 1)] if rnd.random() < 0.85}, 0.08)
    item = {"gate_evidence": ev}
    if rnd.random() < 0.7:
        item["state_revision"] = rnd.choice([1, 7, 0, -1, True, False, 10 ** 30, 2 ** 63 - 1, 2 ** 64 - 1, None, "3", [1]])
    if rnd.random() < 0.3:
        item = dict(reversed(list(dict(item, phase="X", z=1).items())))
    state = maybe(lambda: {"work_items": maybe(lambda: {"w": maybe(lambda: item, 0.04)}, 0.03)}, 0.03)
    return "mark_pr_key_applied", [state, "w", key, rnd.choice(["t", "é"])], {}


def make():
    return {"audit": audit, "ledger": lambda: ("policy_ledger_inputs", [ledger_entry()], {}), "evidence": evidence,
            "trailer": trailer, "child": child, "applied": applied}[fam]()


def py_frame(fn, args, kwargs):
    try:
        r = getattr(w, "ps14_" + fn)(*copy.deepcopy(args), **copy.deepcopy(kwargs))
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
            print("MISMATCH", item[0], json.dumps(item[1:], ensure_ascii=True)[:600])
            print("  py:", a[:300])
            print("  rs:", b[:300])
print("family", fam, "n", N, "seed", seed, "mismatches", bad, "kinds", json.dumps(kinds, sort_keys=True))
