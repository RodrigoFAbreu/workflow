#!/usr/bin/env python3
"""Writes the `ps5k-*` function cases of slice 5k (the checkpoint transitions of
`workflow_state.py` and `_primitive_held`) into CASESDIR: `case.json` and, for the cases whose
`WFR-69` pre-flight reads a working tree, its `input/`; `parity.py record` writes `expected/`.
Deterministic: the same inputs give byte-identical cases. Reads nothing from the repository.
Usage: gen_cases.py CASESDIR [PINS_FILE]   (PINS_FILE: `<case id> <register id>` per line)"""
import json, pathlib, shutil, sys

SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CASES = {}
INPUTS = {}
DEFECTS = {}  # case id -> register id
SLUG = {"_primitive_held": "primitive-held", "transition_checkpoint_in_progress": "transition",
        "complete_checkpoint": "complete", "enter_self_reviewing_implementation": "enter"}


def add(fn, label, args=(), kwargs=None, files=None, defect=None, normalize=None):
    cid = "ps5k-" + SLUG[fn] + "-" + label
    assert cid not in CASES, cid
    case = {
        "id": cid, "kind": "function", "description": label,
        "function": {"python": "parity_wrappers.ps9_" + fn, "rust_op": "pure_state." + fn, "rust_shim": SHIM},
        "args": list(args), "kwargs": kwargs or {}, "env": {}, "normalize": normalize or [],
        "cwd_tree": bool(files),
    }
    if defect:
        case["defect"] = defect
        DEFECTS[cid] = defect
    CASES[cid] = case
    if files:
        INPUTS[cid] = files
    return cid


def nested(depth):
    v = "leaf"
    for _ in range(depth):
        v = [v]
    return v


# Values a hand edit can put where a dict, a list or a str is expected.
WRONG = [("none", None), ("int", 5), ("true", True), ("false", False), ("zero", 0), ("str", "abc"),
         ("empty-str", ""), ("list", ["a"]), ("empty-list", []), ("dict", {"a": 1}), ("empty-dict", {})]
REVISIONS = [("absent", None), ("one", 1), ("seven", 7), ("zero", 0), ("negative", -1), ("minus-two", -2),
             ("true", True), ("false", False), ("big", 10 ** 30), ("big-negative", -(10 ** 30)),
             ("int64-max", 2 ** 63 - 1), ("uint64-max", 2 ** 64 - 1), ("wrong-null", "@null"),
             ("wrong-str", "3"), ("wrong-empty-str", ""), ("wrong-list", [1]), ("wrong-empty-list", []),
             ("wrong-dict", {"a": 1}), ("wrong-empty-dict", {})]
IDS = [("plain", "w"), ("quote", "it's"), ("dquote", 'say "hi"'), ("both-quotes", "it's \"x\""),
       ("backslash", "a\\b"), ("newline", "a\nb"), ("tab", "a\tb"), ("unicode", "été"),
       ("nonprint", "\x7f "), ("astral", "\U0001f600"), ("empty", ""), ("space", " ")]


def with_revision(item, rev):
    item = dict(item)
    if rev == "@null":
        item["state_revision"] = None
    elif rev is not None:
        item["state_revision"] = rev
    return item


# =============================================================================== _primitive_held
P = "_primitive_held"
W5, W9, W1 = ["5", "/r/.git/wf/checkpoint-guard"], ["9", "/r/.git/wf/lifecycle.lock"], ["1", "/r/guard"]
add(P, "empty", [[]])
add(P, "plain", [[{"with": W5, "body": [{"snap": True}]}]])
add(P, "no-body", [[{"with": W5}, {"snap": True}]])
add(P, "held-before", [[{"note": W9}, {"with": W5, "body": [{"snap": True}]}]])
add(P, "held-before-and-after", [[{"note": W9}, {"with": W5, "body": [{"snap": True}]}, {"note": W1}, {"snap": True}]])
add(P, "nested-distinct", [[{"with": W9, "body": [{"with": W5, "body": [{"snap": True}]}, {"snap": True}]}]])
add(P, "nested-same", [[{"with": W5, "body": [{"snap": True}, {"with": W5, "body": [{"snap": True}]}, {"snap": True}]}]])
add(P, "nested-three", [[{"with": W9, "body": [{"with": W5, "body": [{"with": W1, "body": [{"snap": True}]}]}]}]])
add(P, "sequential", [[{"with": W5, "body": [{"snap": True}]}, {"with": W9, "body": [{"snap": True}]}, {"snap": True}]])
add(P, "raise-inside", [[{"with": W5, "body": [{"snap": True}, {"raise": "boom"}, {"snap": True}]}]])
add(P, "raise-nested", [[{"note": W1}, {"with": W9, "body": [{"with": W5, "body": [{"raise": "deep"}]}]}]])
add(P, "raise-after", [[{"with": W5, "body": []}, {"note": W9}, {"raise": "late"}]])
add(P, "raise-before", [[{"raise": "early"}, {"with": W5}]])
add(P, "raise-empty-text", [[{"with": W5, "body": [{"raise": ""}]}]])
add(P, "released-inside", [[{"with": W5, "body": [{"drop": W5}, {"snap": True}]}, {"snap": True}]])
add(P, "released-inside-then-raise", [[{"with": W5, "body": [{"drop": W5}, {"raise": "x"}]}]])
add(P, "release-unheld", [[{"drop": W5}, {"snap": True}]])
add(P, "release-unheld-identity", [[{"note": W5}, {"drop": ["5", "/other"]}, {"snap": True}]])
add(P, "release-unheld-primitive", [[{"note": W5}, {"drop": ["6", W5[1]]}, {"snap": True}]])
add(P, "noted-then-held", [[{"note": W5}, {"with": W5, "body": [{"snap": True}, {"drop": W5}, {"snap": True}]}, {"snap": True}]])
add(P, "first-match-removed", [[{"note": W5}, {"note": W9}, {"note": W5}, {"with": W1, "body": [{"drop": W5}, {"snap": True}]}]])
add(P, "duplicate-notes", [[{"note": W5}, {"note": W5}, {"drop": W5}, {"snap": True}]])
add(P, "empty-strings", [[{"with": ["", ""], "body": [{"snap": True}]}]])
add(P, "unicode-identity", [[{"with": ["9", "/r/é\U0001f600/lock"], "body": [{"snap": True}]}]])
add(P, "prefix-identity", [[{"with": ["5", "/r/a"], "body": [{"with": ["5", "/r/ab"], "body": [{"drop": ["5", "/r/a"]}, {"snap": True}]}]}]])
add(P, "case-differs", [[{"with": ["5", "/R/A"], "body": [{"drop": ["5", "/r/a"]}, {"snap": True}]}]])
add(P, "many", [[{"with": [str(i), "/id/%d" % i], "body": [{"snap": True}]} for i in range(12)]])


# ================================================================ transition_checkpoint_in_progress
T = "transition_checkpoint_in_progress"


def t_state(item, wid="w", others=None):
    items = dict(others or {})
    items[wid] = item
    return {"schema_version": 2, "work_items": items}


BASE = {"phase": "IMPLEMENTING", "checkpoints": {}}
for label, rev in REVISIONS:
    add(T, "revision-" + label, [t_state(with_revision(BASE, rev)), "w", "C1", "abc123", "2026-12-07T00:00:00Z"])
for label, wid in IDS:
    add(T, "id-" + label, [t_state(BASE, wid), wid, "C1", "s", "n"])
    add(T, "checkpoint-id-" + label, [t_state(BASE), "w", wid, "s", "n"])
    add(T, "start-commit-" + label, [t_state(BASE), "w", "C1", wid, "n"])
    add(T, "now-" + label, [t_state(BASE), "w", "C1", "s", wid])
    add(T, "wrong-phase-id-" + label, [t_state({"phase": "PLANNING"}, wid), wid, "C1", "s", "n"])
# phases
PHASES = [("planning", "PLANNING"), ("amending", "AMENDING_PLAN"), ("self-reviewing", "SELF_REVIEWING_IMPLEMENTATION"),
          ("lower", "implementing"), ("trailing-space", "IMPLEMENTING "), ("leading-space", " IMPLEMENTING"),
          ("empty", ""), ("quote", "it's"), ("unicode", "IMPLÉMENTING"), ("null", None), ("int", 1),
          ("true", True), ("false", False), ("zero", 0), ("big", 10 ** 25)]
for label, phase in PHASES:
    add(T, "phase-" + label, [t_state({"phase": phase, "checkpoints": {}}), "w", "C1", "s", "n"])
add(T, "phase-absent", [t_state({"checkpoints": {}}), "w", "C1", "s", "n"])
for label, phase in [("list", ["IMPLEMENTING"]), ("empty-list", []), ("dict", {"IMPLEMENTING": 1}), ("empty-dict", {})]:
    add(T, "wrong-phase-unhashable-" + label, [t_state({"phase": phase, "checkpoints": "x"}), "w", "C1", "s", "n"])
# shapes of the state, the work items and the work item
for label, v in WRONG:
    add(T, "wrong-state-" + label, [v, "w", "C1", "s", "n"])
    add(T, "wrong-work-items-" + label, [{"work_items": v}, "w", "C1", "s", "n"])
    add(T, "wrong-item-" + label, [t_state(v), "w", "C1", "s", "n"])
    add(T, "wrong-checkpoints-" + label, [t_state({"phase": "IMPLEMENTING", "checkpoints": v}), "w", "C1", "s", "n"])
    add(T, "wrong-checkpoints-wrong-phase-" + label, [t_state({"phase": "PLANNING", "checkpoints": v}), "w", "C1", "s", "n"])
    add(T, "wrong-revision-and-checkpoints-" + label, [t_state({"phase": "IMPLEMENTING", "checkpoints": v, "state_revision": "x"}), "w", "C1", "s", "n"])
    add(T, "existing-entry-" + label, [t_state({"phase": "IMPLEMENTING", "checkpoints": {"C0": 1, "C1": v, "C2": 2}}), "w", "C1", "s", "n"])
add(T, "wrong-state-missing-work-items", [{"schema_version": 2}, "w", "C1", "s", "n"])
add(T, "wrong-item-missing", [t_state(BASE, "other"), "w", "C1", "s", "n"])
add(T, "wrong-item-missing-case", [t_state(BASE, "W"), "w", "C1", "s", "n"])
add(T, "wrong-checkpoints-missing", [t_state({"phase": "IMPLEMENTING"}), "w", "C1", "s", "n"])
add(T, "wrong-checkpoints-missing-and-revision", [t_state({"phase": "IMPLEMENTING", "state_revision": "x"}), "w", "C1", "s", "n"])
add(T, "wrong-checkpoints-missing-wrong-phase", [t_state({"phase": "PLANNING"}), "w", "C1", "s", "n"])
add(T, "key-order-existing", [t_state({"last_transition": "old", "current_checkpoint_id": "C0", "state_revision": 3,
                                       "phase": "IMPLEMENTING", "z": 1, "checkpoints": {"C1": {"status": "COMPLETE", "x": 1}, "C0": {}}}),
                              "w", "C1", "s", "n"])
add(T, "key-order-new", [t_state({"z": 1, "phase": "IMPLEMENTING", "a": 2, "checkpoints": {"C9": {}}}), "w", "C1", "s", "n"])
add(T, "other-items-untouched", [t_state(BASE, "w", {"a": {"phase": "PLANNING", "state_revision": 9}, "z": [1, {"b": None}]}),
                                 "w", "C1", "s", "n"])
add(T, "item-last", [{"work_items": {"x": {"phase": "IMPLEMENTING"}, "w": dict(BASE)}, "active_work_item_id": "w"}, "w", "C1", "s", "n"])
add(T, "unicode-values", [t_state({"phase": "IMPLEMENTING", "checkpoints": {"é": "\U0001f600"}, "note": " \x00"}),
                          "w", "é", "s", "n"])
add(T, "deep-allowed", [t_state(dict(BASE, deep=nested(120))), "w", "C1", "s", "n"])
add(T, "pin-deep", [t_state(dict(BASE, deep=nested(200))), "w", "C1", "s", "n"], defect="DIV-NESTING")
add(T, "pin-deep-refused-phase", [t_state({"phase": "PLANNING", "deep": nested(200)}), "w", "C1", "s", "n"])
# `copy.deepcopy` (line 5265) meets the interpreter recursion limit between 400 and 600 levels, before the phase check
add(T, "pin-deepcopy-refused-phase-600", [t_state({"phase": "PLANNING", "deep": nested(600)}), "w", "C1", "s", "n"], defect="DIV-NESTING")
add(T, "pin-deepcopy-accepted-phase-600", [t_state(dict(BASE, deep=nested(600))), "w", "C1", "s", "n"], defect="DIV-NESTING")


# ======================================================================== complete_checkpoint
C = "complete_checkpoint"
REG2 = {"work_item_id": "w", "checkpoints": [{"id": "C1"}, {"id": "C2", "depends_on": ["C1"]}]}
IMPL = {"phase": "IMPLEMENTING", "current_checkpoint_id": "C1", "checkpoints": {"C1": {"status": "IN_PROGRESS", "start_commit": "s"}}}


def c_state(item, wid="w", others=None):
    return t_state(item, wid, others)


add(C, "first-of-two", [c_state(IMPL), "w", "C1", REG2, "n"])
add(C, "last-of-two", [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C1": {"status": "COMPLETE"}, "C2": {"status": "IN_PROGRESS"}}}),
                       "w", "C2", REG2, "n"])
add(C, "last-of-two-other-order", [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C2": {"status": "COMPLETE"}}}), "w", "C1", REG2, "n"])
add(C, "only-checkpoint", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", "C1", {"checkpoints": [{"id": "C1"}]}, "n"])
add(C, "registry-empty-list", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", "C1", {"checkpoints": []}, "n"])
add(C, "not-in-registry", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", "C9", REG2, "n"])
add(C, "not-in-registry-all-complete", [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C1": {"status": "COMPLETE"}, "C2": {"status": "COMPLETE"}}}),
                                        "w", "C9", REG2, "n"])
add(C, "already-complete", [c_state({"phase": "SELF_REVIEWING_IMPLEMENTATION", "checkpoints": {"C1": {"status": "COMPLETE"}}}),
                            "w", "C1", {"checkpoints": [{"id": "C1"}]}, "n"])
add(C, "phase-any", [c_state({"phase": "PLANNING", "checkpoints": {}}), "w", "C1", {"checkpoints": [{"id": "C1"}]}, "n"])
add(C, "phase-absent-appended", [c_state({"checkpoints": {}, "z": 1}), "w", "C1", {"checkpoints": [{"id": "C1"}]}, "n"])
add(C, "phase-kept-in-place", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}, "z": 1}), "w", "C1", {"checkpoints": [{"id": "C1"}]}, "n"])
add(C, "key-order-existing", [c_state({"last_transition": "o", "state_revision": 2, "last_completed_checkpoint_id": "C0",
                                       "current_checkpoint_id": "C1", "phase": "IMPLEMENTING",
                                       "checkpoints": {"C2": {}, "C1": {"start_commit": "s", "status": "IN_PROGRESS", "x": 1}}}),
                              "w", "C1", REG2, "n"])
add(C, "entry-without-status", [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C1": {"start_commit": "s"}}}), "w", "C1", REG2, "n"])
add(C, "other-items-untouched", [c_state(IMPL, "w", {"a": {"phase": "PLANNING"}, "b": []}), "w", "C1", REG2, "n"])
for label, rev in REVISIONS:
    add(C, "revision-" + label, [c_state(with_revision(IMPL, rev)), "w", "C1", REG2, "n"])
for label, wid in IDS:
    add(C, "id-" + label, [c_state(IMPL, wid), wid, "C1", REG2, "n"])
    add(C, "checkpoint-id-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", wid,
                                      {"checkpoints": [{"id": wid}]}, "n"])
    add(C, "now-" + label, [c_state(IMPL), "w", "C1", REG2, wid])
# statuses of the other checkpoints
STATUSES = [("complete", {"status": "COMPLETE"}), ("lower", {"status": "complete"}), ("space", {"status": "COMPLETE "}),
            ("in-progress", {"status": "IN_PROGRESS"}), ("no-status", {}), ("null-status", {"status": None}),
            ("int-status", {"status": 1}), ("list-status", {"status": ["COMPLETE"]})]
for label, other in STATUSES:
    add(C, "other-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C1": other}}), "w", "C2", REG2, "n"])
for label, v in WRONG:
    if isinstance(v, dict):
        continue
    add(C, "wrong-other-entry-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C1": v}}), "w", "C2", REG2, "n"])
    add(C, "wrong-other-entry-after-incomplete-" + label,
        [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C2": v}}), "w", "C9",
         {"checkpoints": [{"id": "C1"}, {"id": "C2"}]}, "n"])
# shapes
for label, v in WRONG:
    add(C, "wrong-state-" + label, [v, "w", "C1", REG2, "n"])
    add(C, "wrong-work-items-" + label, [{"work_items": v}, "w", "C1", REG2, "n"])
    add(C, "wrong-item-" + label, [c_state(v), "w", "C1", REG2, "n"])
    add(C, "wrong-checkpoints-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": v}), "w", "C1", REG2, "n"])
    add(C, "existing-entry-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C0": 1, "C1": v, "C2": 2}}), "w", "C1", REG2, "n"])
    add(C, "wrong-registry-" + label, [c_state(IMPL), "w", "C1", v, "n"])
    add(C, "wrong-registry-checkpoints-" + label, [c_state(IMPL), "w", "C1", {"checkpoints": v}, "n"])
    add(C, "wrong-registry-entry-first-" + label, [c_state(IMPL), "w", "C1", {"checkpoints": [v, {"id": "C1"}]}, "n"])
    add(C, "wrong-registry-entry-after-" + label, [c_state(IMPL), "w", "C1", {"checkpoints": [{"id": "C1"}, v]}, "n"])
    add(C, "registry-id-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", "C1",
                                   {"checkpoints": [{"id": "C1"}, {"id": v}]}, "n"])
    add(C, "registry-id-first-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", "C1",
                                         {"checkpoints": [{"id": v}, {"id": "C1"}]}, "n"])
    add(C, "registry-id-after-complete-" + label,
        [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C0": {"status": "COMPLETE"}}}), "w", "C1",
         {"checkpoints": [{"id": "C0"}, {"id": "C1"}, {"id": v}]}, "n"])
add(C, "wrong-state-missing-work-items", [{"schema_version": 2}, "w", "C1", REG2, "n"])
add(C, "wrong-item-missing", [c_state(IMPL, "other"), "w", "C1", REG2, "n"])
add(C, "wrong-checkpoints-missing", [c_state({"phase": "IMPLEMENTING"}), "w", "C1", REG2, "n"])
add(C, "wrong-registry-missing-checkpoints", [c_state(IMPL), "w", "C1", {"work_item_id": "w"}, "n"])
add(C, "wrong-registry-entry-missing-id", [c_state(IMPL), "w", "C1", {"checkpoints": [{"name": "C1"}]}, "n"])
add(C, "wrong-registry-entry-missing-id-after", [c_state(IMPL), "w", "C1", {"checkpoints": [{"id": "C1"}, {"name": "x"}]}, "n"])
# the id list is built for every entry before `all(...)` runs, so a bad entry after an incomplete id still raises
add(C, "wrong-registry-entry-after-incomplete-missing-id", [c_state(IMPL), "w", "C1", {"checkpoints": [{"id": "C1"}, {"id": "C2"}, {"noid": 1}]}, "n"])
add(C, "wrong-registry-entry-after-incomplete-int", [c_state(IMPL), "w", "C1", {"checkpoints": [{"id": "C1"}, {"id": "C2"}, 5]}, "n"])
add(C, "wrong-registry-entry-and-item", [c_state(None), "w", "C1", {"checkpoints": [{"name": "C1"}]}, "n"])
add(C, "wrong-registry-and-revision", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}, "state_revision": "x"}),
                                       "w", "C1", {"checkpoints": 5}, "n"])
add(C, "registry-int-id-matches-nothing", [c_state({"phase": "IMPLEMENTING", "checkpoints": {"1": {"status": "COMPLETE"}}}),
                                           "w", "C1", {"checkpoints": [{"id": "C1"}, {"id": 1}]}, "n"])
add(C, "registry-true-id-str-key", [c_state({"phase": "IMPLEMENTING", "checkpoints": {"True": {"status": "COMPLETE"}}}),
                            "w", "C1", {"checkpoints": [{"id": "C1"}, {"id": True}]}, "n"])
add(C, "registry-duplicate-ids", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", "C1",
                                  {"checkpoints": [{"id": "C1"}, {"id": "C1", "completion_obligations": ["X"]}]}, "n"])
add(C, "registry-str-checkpoints", [c_state(IMPL), "w", "C1", {"checkpoints": "C1"}, "n"])
add(C, "registry-dict-checkpoints", [c_state(IMPL), "w", "C1", {"checkpoints": {"C1": {"id": "C1"}}}, "n"])
add(C, "registry-dict-checkpoints-empty", [c_state(IMPL), "w", "C1", {"checkpoints": {}}, "n"])
add(C, "registry-str-checkpoints-empty", [c_state(IMPL), "w", "C1", {"checkpoints": ""}, "n"])
add(C, "unicode-values", [c_state({"phase": "IMPLEMENTING", "checkpoints": {"é": {"status": "COMPLETE"}}, "n": " "}),
                          "w", "\U0001f600", {"checkpoints": [{"id": "é"}, {"id": "\U0001f600"}]}, "é"])
add(C, "deep-allowed", [c_state(dict(IMPL, deep=nested(120))), "w", "C1", REG2, "n"])
add(C, "pin-deep", [c_state(dict(IMPL, deep=nested(200))), "w", "C1", REG2, "n"], defect="DIV-NESTING")
add(C, "pin-deepcopy-accepted-phase-600", [c_state(dict(IMPL, deep=nested(600))), "w", "C1", REG2, "n"], defect="DIV-NESTING")
add(C, "pin-deep-registry", [c_state(IMPL), "w", "C1", dict(REG2, deep=nested(200)), "n"])

# completion obligations without a pre-flight bound (no IO)
OBLIGATIONS = [
    ("empty-list", []), ("empty-str", ""), ("zero", 0), ("false", False), ("null", None), ("empty-dict", {}),
    ("one-unbound", ["X"]), ("two-unbound", ["X", "Y"]), ("duplicate", ["X", "X"]), ("dup-around", ["X", "Y", "X"]),
    ("str", "AB"), ("str-one", "Z"), ("dict", {"X": 1, "Y": None}), ("int-ids", [1, 2]), ("bool-ids", [True, False]),
    ("one-then-true", [1, True]), ("true-then-one", [True, 1]), ("zero-then-false", [0, False]),
    ("false-then-zero", [False, 0]), ("null-id", [None]), ("big-id", [10 ** 30]), ("negative-id", [-1]),
    ("quote-id", ["it's"]), ("dquote-id", ['say "hi"']), ("unicode-id", ["é\U0001f600"]), ("newline-id", ["a\nb"]),
    ("empty-id", [""]), ("lower-ledger", ["wfo-ledger-coverage"]), ("space-ledger", ["WFO-LEDGER-COVERAGE "]),
    ("str-ledger", "WFO-LEDGER-COVERAGE"),
    ("wrong-int", 5), ("wrong-true", True), ("wrong-negative", -3),
    ("wrong-unhashable-list", [["X"]]), ("wrong-unhashable-dict", [{"X": 1}]), ("wrong-unhashable-after", ["X", []]),
    ("wrong-unhashable-empty-dict", [{}]),
]
for label, obl in OBLIGATIONS:
    reg = {"checkpoints": [{"id": "C1", "completion_obligations": obl}, {"id": "C2"}]}
    add(C, "obligations-" + label, [c_state(IMPL), "w", "C1", reg, "n"])
add(C, "obligations-other-entry", [c_state(IMPL), "w", "C1",
                                   {"checkpoints": [{"id": "C1"}, {"id": "C2", "completion_obligations": ["X"]}]}, "n"])
add(C, "obligations-quote-checkpoint", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", "it's",
                                        {"checkpoints": [{"id": "it's", "completion_obligations": ["X"]}]}, "n"])
add(C, "obligations-before-state-errors", [None, "w", "C1", {"checkpoints": [{"id": "C1", "completion_obligations": ["X"]}]}, "n"])
add(C, "obligations-after-bad-entry", [c_state(IMPL), "w", "C1",
                                       {"checkpoints": [{"id": "C1", "completion_obligations": ["X"]}, 5]}, "n"])
add(C, "obligations-null-entry-later", [c_state(IMPL), "w", "C1",
                                        {"checkpoints": [{"id": "C1", "completion_obligations": []}, None]}, "n"])

# completion obligations with the WFO-LEDGER-COVERAGE pre-flight: a working tree (cwd_tree)
PLAN = "docs/ai-workflow/WORKFLOW_V2_PLAN.md"


def plan(rows):
    head = "# Plan\n\n### Reconciliation table\n\n| Items | Topic | Status | Owner | Evidence / rationale |\n|---|---|---|---|---|\n"
    return head + "".join("| %s | T | %s | %s | e |\n" % r for r in rows) + "\n"


def ledger(entries):
    return json.dumps({"entries": [{"item": i, "status": "IMPLEMENTED", "owner_checkpoint": "WF8b", "evidence": ev}
                                   for i, ev in entries]}, indent=2) + "\n"


TEST_EV = ("import unittest\n\nclass T(unittest.TestCase):\n    def test_ok(self):\n        pass\n"
           "    def test_bad(self):\n        self.fail('nope')\n")
TREES = {
    "superseded-only": {PLAN: plan([("1-2", "SUPERSEDED", "none")])},
    "empty-table": {PLAN: plan([])},
    "no-table": {PLAN: "# Plan\n\nnothing\n"},
    "unevidenced": {PLAN: plan([("1-3", "IMPLEMENTED", "WF8b"), ("4", "SUPERSEDED", "none")])},
    "evidenced": {PLAN: plan([("1-2", "IMPLEMENTED", "WF8b")]),
                  "scripts/test_ev.py": TEST_EV,
                  "docs/ai-workflow/registry/w1-ledger-status.json": ledger([(1, "test_ev.T.test_ok"), (2, "test_ev.T.test_bad")])},
    "evidence-unresolvable": {PLAN: plan([("1", "IMPLEMENTED", "WF8b")]),
                              "docs/ai-workflow/registry/w1-ledger-status.json": ledger([(1, "nope.T.test")])},
    "no-plan": {"README.md": "x\n"},
    "plan-not-utf8": {PLAN: b"\xff\xfe"},
}
SPEC = lambda obl: {"checkpoints": [{"id": "C1", "completion_obligations": obl}]}
W1_STATE = c_state({"phase": "IMPLEMENTING", "checkpoints": {}}, "w1")
TMPN = [{"name": "tmp-paths", "where": "stdout:re:.*"}]
for tree, files in TREES.items():
    for label, obl in [("ledger", ["WFO-LEDGER-COVERAGE"]), ("ledger-and-unbound", ["X", "WFO-LEDGER-COVERAGE"]),
                       ("ledger-twice", ["WFO-LEDGER-COVERAGE", "WFO-LEDGER-COVERAGE"]),
                       ("ledger-dict", {"WFO-LEDGER-COVERAGE": 1})]:
        norm = TMPN if tree in ("no-plan", "evidence-unresolvable") else None
        add(C, "pre-flight-%s-%s" % (tree, label), [W1_STATE, "w1", "C1", SPEC(obl), "n"], files=files, normalize=norm)
add(C, "pre-flight-sub-root", [W1_STATE, "w1", "C1", SPEC(["WFO-LEDGER-COVERAGE"]), "n"], {"repo_root": "sub"},
    files={"sub/" + k: v for k, v in TREES["unevidenced"].items()})
add(C, "pre-flight-sub-root-dotted", [W1_STATE, "w1", "C1", SPEC(["WFO-LEDGER-COVERAGE"]), "n"], {"repo_root": "sub/../sub/."},
    files={"sub/" + k: v for k, v in TREES["superseded-only"].items()})
add(C, "pre-flight-empty-root", [W1_STATE, "w1", "C1", SPEC(["WFO-LEDGER-COVERAGE"]), "n"], {"repo_root": ""},
    files=TREES["superseded-only"])
add(C, "pre-flight-missing-root", [W1_STATE, "w1", "C1", SPEC(["WFO-LEDGER-COVERAGE"]), "n"], {"repo_root": "missing"},
    files=TREES["superseded-only"], normalize=TMPN)
add(C, "pre-flight-symlink-root", [W1_STATE, "w1", "C1", SPEC(["WFO-LEDGER-COVERAGE"]), "n"], {"repo_root": "link"},
    files=dict({"real/" + k: v for k, v in TREES["superseded-only"].items()}, link={"symlink": "real"}))
add(C, "pre-flight-nul-root", [W1_STATE, "w1", "C1", SPEC(["X"]), "n"], {"repo_root": "a\x00b"})
add(C, "nul-root-no-obligations", [W1_STATE, "w1", "C1", SPEC([]), "n"], {"repo_root": "a\x00b"})
add(C, "pre-flight-bad-work-item-id", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}, "../x"), "../x", "C1",
                                       SPEC(["WFO-LEDGER-COVERAGE"]), "n"], files=TREES["unevidenced"])
add(C, "pre-flight-empty-work-item-id", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}, ""), "", "C1",
                                         SPEC(["WFO-LEDGER-COVERAGE"]), "n"], files=TREES["unevidenced"])
add(C, "pre-flight-unhashable-after", [W1_STATE, "w1", "C1", SPEC(["WFO-LEDGER-COVERAGE", ["X"]]), "n"], files=TREES["unevidenced"])
add(C, "pre-flight-then-wrong-state", [None, "w1", "C1", SPEC(["WFO-LEDGER-COVERAGE"]), "n"], files=TREES["superseded-only"])
add(C, "pre-flight-pass-then-unbound", [W1_STATE, "w1", "C1", SPEC(["WFO-LEDGER-COVERAGE", "X"]), "n"], files=TREES["superseded-only"])


# ================================================================ enter_self_reviewing_implementation
E = "enter_self_reviewing_implementation"
DONE = {"phase": "IMPLEMENTING", "checkpoints": {"C1": {"status": "COMPLETE"}, "C2": {"status": "COMPLETE"}}}
add(E, "no-op", [c_state({"phase": "SELF_REVIEWING_IMPLEMENTATION", "state_revision": 3}), "w", REG2, "n"])
add(E, "no-op-ignores-registry", [c_state({"phase": "SELF_REVIEWING_IMPLEMENTATION"}), "w", None, "n"])
add(E, "no-op-other-fields", [c_state({"phase": "SELF_REVIEWING_IMPLEMENTATION", "checkpoints": 5, "state_revision": "x"}), "w", 5, "n"])
add(E, "all-complete", [c_state(DONE), "w", REG2, "n"])
add(E, "registry-empty", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", {"checkpoints": []}, "n"])
add(E, "key-order", [c_state({"state_revision": 1, "last_transition": "o", "phase": "IMPLEMENTING", "z": 1,
                              "checkpoints": {"C1": {"status": "COMPLETE"}}}), "w", {"checkpoints": [{"id": "C1"}]}, "n"])
add(E, "phase-absent", [c_state({"checkpoints": {}}), "w", REG2, "n"])
for label, rev in REVISIONS:
    add(E, "revision-" + label, [c_state(with_revision(DONE, rev)), "w", REG2, "n"])
for label, wid in IDS:
    add(E, "id-" + label, [c_state(DONE, wid), wid, REG2, "n"])
    add(E, "wrong-phase-id-" + label, [c_state({"phase": "PLANNING"}, wid), wid, REG2, "n"])
    add(E, "outstanding-id-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}, wid), wid, REG2, "n"])
    add(E, "now-" + label, [c_state(DONE), "w", REG2, wid])
for label, phase in PHASES + [("list", ["IMPLEMENTING"]), ("dict", {"a": 1}), ("empty-list", [])]:
    add(E, "phase-" + label, [c_state({"phase": phase, "checkpoints": {}}), "w", REG2, "n"])
# outstanding checkpoints
add(E, "outstanding-first", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", REG2, "n"])
add(E, "outstanding-second", [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C1": {"status": "COMPLETE"}}}), "w", REG2, "n"])
add(E, "outstanding-in-progress", [c_state({"phase": "IMPLEMENTING", "current_checkpoint_id": "C2",
                                            "checkpoints": {"C2": {"status": "IN_PROGRESS"}}}), "w", REG2, "n"])
add(E, "outstanding-blocked", [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C2": {"status": "IN_PROGRESS"}}}), "w",
                               {"checkpoints": [{"id": "C2", "depends_on": ["C9"]}]}, "n"])
add(E, "outstanding-blocked-int-id", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w",
                                      {"checkpoints": [{"id": 7, "depends_on": ["C9"]}]}, "n"])
for label, v in [("int", 7), ("true", True), ("zero", 0), ("list", ["C1"]), ("dict", {"a": 1}), ("quote", "it's"),
                 ("unicode", "é"), ("empty", ""), ("big", 10 ** 30)]:
    add(E, "outstanding-registry-id-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w",
                                                {"checkpoints": [{"id": v}]}, "n"])
add(E, "outstanding-null-id-terminal", [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", {"checkpoints": [{"id": None}]}, "n"])
add(E, "status-lower", [c_state({"phase": "IMPLEMENTING", "checkpoints": {"C1": {"status": "complete"}}}), "w",
                        {"checkpoints": [{"id": "C1"}]}, "n"])
# shapes
for label, v in WRONG:
    add(E, "wrong-state-" + label, [v, "w", REG2, "n"])
    add(E, "wrong-work-items-" + label, [{"work_items": v}, "w", REG2, "n"])
    add(E, "wrong-item-" + label, [c_state(v), "w", REG2, "n"])
    add(E, "wrong-registry-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", v, "n"])
    add(E, "wrong-registry-checkpoints-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": {}}), "w", {"checkpoints": v}, "n"])
    add(E, "wrong-checkpoints-" + label, [c_state({"phase": "IMPLEMENTING", "checkpoints": v}), "w", REG2, "n"])
    add(E, "wrong-registry-done-" + label, [c_state(DONE), "w", v, "n"])
add(E, "wrong-state-missing-work-items", [{"schema_version": 2}, "w", REG2, "n"])
add(E, "wrong-item-missing", [c_state(DONE, "other"), "w", REG2, "n"])
add(E, "wrong-registry-missing-checkpoints", [c_state(DONE), "w", {"work_item_id": "w"}, "n"])
add(E, "unicode-values", [c_state({"phase": "IMPLEMENTING", "checkpoints": {"é": {"status": "COMPLETE"}}, "x": " "}),
                          "w", {"checkpoints": [{"id": "é"}]}, "\U0001f600"])
add(E, "deep-allowed", [c_state(dict(DONE, deep=nested(120))), "w", REG2, "n"])
add(E, "pin-deep", [c_state(dict(DONE, deep=nested(200))), "w", REG2, "n"], defect="DIV-NESTING")
add(E, "pin-deepcopy-accepted-phase-600", [c_state(dict(DONE, deep=nested(600))), "w", REG2, "n"], defect="DIV-NESTING")
add(E, "pin-deep-no-op", [c_state({"phase": "SELF_REVIEWING_IMPLEMENTATION", "deep": nested(200)}), "w", REG2, "n"], defect="DIV-NESTING")


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("ps5k-*"):
        if old.name not in CASES:
            shutil.rmtree(old)
    for cid, case in CASES.items():
        d = out / cid
        d.mkdir(exist_ok=True)
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        tree = d / "input"
        if tree.exists():
            shutil.rmtree(tree)
        for rel, content in INPUTS.get(cid, {}).items():
            path = tree / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(content, dict) and "symlink" in content:
                path.symlink_to(content["symlink"])
            elif isinstance(content, bytes):
                path.write_bytes(content)
            else:
                with open(path, "w", encoding="utf-8", newline="") as handle:
                    handle.write(content)
    pins = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else None
    if pins:
        pins.write_text("".join(f"{c} {d}\n" for c, d in sorted(DEFECTS.items())))
    print(len(CASES), "cases,", len(DEFECTS), "pins declared up front")


if __name__ == "__main__":
    main()
