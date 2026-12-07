#!/usr/bin/env python3
"""Writes the `ps5l-*` function cases of slice 5l (`import_legacy_work_item`,
`retire_legacy_work_item` and `migrate_plan_review_stage_keys` of `workflow_state.py`) into
CASESDIR: `case.json`; `parity.py record` writes `expected/`. Deterministic: the same inputs give
byte-identical cases. Reads nothing from the repository.
Usage: gen_cases.py CASESDIR [PINS_FILE]   (PINS_FILE: `<case id> <register id>` per line)"""
import json, pathlib, shutil, sys

SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CASES = {}
DEFECTS = {}  # case id -> register id
SLUG = {"import_legacy_work_item": "import", "retire_legacy_work_item": "retire",
        "migrate_plan_review_stage_keys": "migrate"}


def add(fn, label, args=(), kwargs=None, defect=None):
    cid = "ps5l-" + SLUG[fn] + "-" + label
    assert cid not in CASES, cid
    case = {
        "id": cid, "kind": "function", "description": label,
        "function": {"python": "parity_wrappers.ps10_" + fn, "rust_op": "pure_state." + fn, "rust_shim": SHIM},
        "args": list(args), "kwargs": kwargs or {}, "env": {}, "normalize": [], "cwd_tree": False,
    }
    if defect:
        case["defect"] = defect
        DEFECTS[cid] = defect
    CASES[cid] = case
    return cid


def nested(depth):
    v = "leaf"
    for _ in range(depth):
        v = [v]
    return v


# Values a hand edit can put where a dict, a list or a str is expected.
WRONG = [("none", None), ("int", 5), ("true", True), ("false", False), ("zero", 0), ("str", "abc"),
         ("empty-str", ""), ("list", ["a"]), ("empty-list", []), ("dict", {"a": 1}), ("empty-dict", {})]
REVISIONS = [("absent", None), ("one", 1), ("seven", 7), ("zero", 0), ("negative", -1), ("true", True),
             ("false", False), ("big", 10 ** 30), ("big-negative", -(10 ** 30)), ("int64-max", 2 ** 63 - 1),
             ("uint64-max", 2 ** 64 - 1), ("wrong-null", "@null"), ("wrong-str", "3"), ("wrong-empty-str", ""),
             ("wrong-list", [1]), ("wrong-empty-list", []), ("wrong-dict", {"a": 1}), ("wrong-empty-dict", {})]
# Values the functions only store.
STORED = [("null", None), ("int", 5), ("zero", 0), ("true", True), ("false", False), ("str", "abc"),
          ("empty-str", ""), ("quote", "it's"), ("dquote", 'say "hi"'), ("backslash", "a\\b"),
          ("newline", "a\nb"), ("unicode", "été"), ("astral", "\U0001f600"), ("nonprint", "\x7f "),
          ("list", ["a", 1, None]), ("empty-list", []), ("dict", {"b": 1, "a": [2]}), ("empty-dict", {}),
          ("big", 10 ** 30), ("negative", -7)]


def with_revision(item, rev):
    item = dict(item)
    if rev == "@null":
        item["state_revision"] = None
    elif rev is not None:
        item["state_revision"] = rev
    return item


# ===================================================================== import_legacy_work_item
I = "import_legacy_work_item"
KW = dict(plan_path="docs/plan.md", registry_path="docs/registry.json", base_commit="abc123",
          reviewed_content_commit="def456", approved_review_content_id="rcid-1", legacy_evidence="evidence",
          user_confirmation="I confirm the legacy import", now="2026-12-07T00:00:00Z")


def imp(label, state, wid="legacy-1", defect=None, **over):
    kw = dict(KW, work_item_id=wid)
    kw.update(over)
    return add(I, label, [state], kw, defect=defect)


BASE = {"schema_version": 2, "work_items": {"a": {"phase": "IMPLEMENTING", "state_revision": 3}},
        "active_work_item_id": "a"}
imp("plain", BASE)
imp("empty-work-items", {"work_items": {}})
imp("no-work-items-key", {"schema_version": 2})
imp("empty-state", {})
imp("active-untouched", {"active_work_item_id": "a", "work_items": {"a": {}}})
imp("key-order-appended-last", {"z": 1, "work_items": {"b": {}, "a": {}}, "y": 2})
imp("key-order-work-items-created-last", {"z": 1, "y": 2})
imp("other-items-untouched", {"work_items": {"b": [1, {"c": None}], "a": "x"}})
for label, wid in [("slug", "legacy-1"), ("digit-first", "0x"), ("underscore", "a_b"), ("single", "a"),
                   ("exact-64", "a" * 64), ("trailing-newline", "ok\n")]:
    imp("id-" + label, BASE, wid)
for label, wid in [("empty", ""), ("upper", "A"), ("lead-dash", "-a"), ("lead-underscore", "_a"),
                   ("too-long-65", "a" * 65), ("space", "a b"), ("unicode", "é"), ("dot", "a.b"),
                   ("slash", "a/b"), ("lead-space", " a"), ("double-newline", "ok\n\n"), ("quote", "it's"),
                   ("dquote", 'say "hi"'), ("backslash", "a\\b"), ("tab", "a\tb"), ("astral", "\U0001f600"),
                   ("nonprint", "\x7f"), ("null-byte", "a\x00b"), ("newline-first", "\na"),
                   ("wrong-null", None), ("wrong-int", 5), ("wrong-true", True), ("wrong-false", False),
                   ("wrong-list", ["a"]), ("wrong-dict", {"a": 1}), ("wrong-big", 10 ** 30)]:
    imp("wrong-id-" + label, BASE, wid)
    imp("wrong-id-bad-state-" + label, ["not a dict"], wid)
    imp("wrong-id-existing-" + label, {"work_items": {"": {}}}, wid)
imp("wrong-id-empty-confirmation", BASE, "A", user_confirmation="")
# an id already in `work_items`
imp("exists", {"work_items": {"legacy-1": {"phase": "LEGACY_READY"}}})
imp("exists-last", {"work_items": {"a": {}, "legacy-1": {}}})
imp("exists-empty-confirmation", {"work_items": {"legacy-1": {}}}, user_confirmation="")
imp("exists-null-confirmation", {"work_items": {"legacy-1": {}}}, user_confirmation=None)
imp("exists-newline-id", {"work_items": {"ok\n": {}}}, "ok\n")
imp("exists-prefix-is-not-exists", {"work_items": {"legacy-10": {}}})
imp("exists-case-is-not-exists", {"work_items": {"LEGACY-1": {}}})
imp("exists-in-list", {"work_items": ["legacy-1"]})
imp("absent-in-list", {"work_items": ["a", 1, None]})
imp("absent-in-empty-list", {"work_items": []})
imp("exists-in-list-empty-confirmation", {"work_items": ["legacy-1"]}, user_confirmation="")
imp("absent-in-list-empty-confirmation", {"work_items": ["a"]}, user_confirmation="")
imp("substring-in-str", {"work_items": "xxlegacy-1xx"})
imp("exact-str", {"work_items": "legacy-1"})
imp("not-substring-str", {"work_items": "xyz"})
imp("empty-str-work-items", {"work_items": ""})
imp("str-empty-confirmation", {"work_items": "xyz"}, user_confirmation="")
imp("str-substring-empty-confirmation", {"work_items": "legacy-1"}, user_confirmation="")
for label, v in WRONG:
    imp("wrong-state-" + label, v)
    imp("wrong-work-items-" + label, {"work_items": v})
    imp("wrong-work-items-empty-confirmation-" + label, {"work_items": v}, user_confirmation="")
    imp("wrong-state-empty-confirmation-" + label, v, user_confirmation="")
imp("wrong-work-items-float-like-int", {"work_items": 1})
# the approval record: a falsy confirmation is refused, any truthy value is stored
for label, v in [("null", None), ("empty-str", ""), ("zero", 0), ("false", False), ("empty-list", []),
                 ("empty-dict", {}), ("space", " "), ("one", 1), ("true", True), ("negative", -1),
                 ("list", ["x"]), ("dict", {"a": 1}), ("str", "abc"), ("unicode", "é\U0001f600"),
                 ("newline", "\n"), ("big", 10 ** 30)]:
    imp("confirmation-" + label, BASE, user_confirmation=v)
for label, v in STORED:
    imp("plan-path-" + label, BASE, plan_path=v)
    imp("registry-path-" + label, BASE, registry_path=v)
    imp("base-commit-" + label, BASE, base_commit=v)
    imp("reviewed-commit-" + label, BASE, reviewed_content_commit=v)
    imp("content-id-" + label, BASE, approved_review_content_id=v)
    imp("evidence-" + label, BASE, legacy_evidence=v)
    imp("now-" + label, BASE, now=v)
imp("all-stored-null", BASE, plan_path=None, registry_path=None, base_commit=None, reviewed_content_commit=None,
    approved_review_content_id=None, legacy_evidence=None, now=None)
imp("unicode-values", {"work_items": {"é": {"x": "\U0001f600"}}}, plan_path="é", base_commit="\U0001f600")
# the order of the refusals: id, then the `work_items` read and the `in`, then the record
imp("order-id-before-state", 5, "A")
imp("order-state-before-record", ["x"], "legacy-1", user_confirmation="")
imp("order-exists-before-record", {"work_items": {"legacy-1": 1}}, user_confirmation="")
imp("order-record-before-assignment", {"work_items": "xyz"}, user_confirmation="")
imp("order-record-before-assignment-list", {"work_items": ["a"]}, user_confirmation="")
# deep values: the writer refuses more than 127 levels; `copy.deepcopy` stops at 400 to 600
imp("deep-allowed", dict(BASE, deep=nested(100)))
imp("deep-evidence-allowed", BASE, legacy_evidence=nested(100))
imp("pin-deep-state", dict(BASE, deep=nested(200)), defect="DIV-NESTING")
imp("pin-deep-evidence", BASE, legacy_evidence=nested(200), defect="DIV-NESTING")
imp("pin-deepcopy-600", dict(BASE, deep=nested(600)), defect="DIV-NESTING")
imp("pin-deepcopy-600-exists", {"work_items": {"legacy-1": 1}, "deep": nested(600)}, defect="DIV-NESTING")
imp("pin-deepcopy-600-bad-work-items", {"work_items": 5, "deep": nested(600)}, defect="DIV-NESTING")
imp("pin-deepcopy-600-empty-confirmation", dict(BASE, deep=nested(600)), user_confirmation="", defect="DIV-NESTING")
imp("deepcopy-600-id-refused-first", dict(BASE, deep=nested(600)), "A")


# ==================================================================== retire_legacy_work_item
R = "retire_legacy_work_item"


def conf(wid):
    return "retirement of " + wid


LEG = {"phase": "LEGACY_READY", "current_checkpoint_id": "C1", "state_revision": 4, "last_transition": "then",
       "technical_approval": {"basis": "LEGACY_V1"}}


def rs(items=None, active="other", **extra):
    items = {"old": dict(LEG), "other": {"phase": "IMPLEMENTING"}} if items is None else items
    return dict({"schema_version": 2, "work_items": items, "active_work_item_id": active}, **extra)


def ret(label, state, wid="old", now="2026-12-07", confirmation="@conf", defect=None):
    if confirmation == "@conf":
        confirmation = conf(wid) if isinstance(wid, str) else "retirement of x"
    return add(R, label, [state, wid, now, confirmation], defect=defect)


ret("plain", rs())
ret("bare-item", rs({"old": {"phase": "LEGACY_READY"}}, None))
ret("no-active-key", {"work_items": {"old": {"phase": "LEGACY_READY"}}})
ret("key-order-existing", rs({"old": {"last_transition": "t", "state_revision": 2, "current_checkpoint_id": None,
                                      "z": 1, "phase": "LEGACY_READY"}}))
ret("key-order-appended", rs({"old": {"z": 1, "phase": "LEGACY_READY"}}))
ret("only-revision-missing", rs({"old": {"phase": "LEGACY_READY", "current_checkpoint_id": "C", "last_transition": "t"}}))
ret("only-checkpoint-missing", rs({"old": {"phase": "LEGACY_READY", "state_revision": 5, "last_transition": "t"}}))
ret("only-transition-missing", rs({"old": {"phase": "LEGACY_READY", "state_revision": 5, "current_checkpoint_id": "C"}}))
ret("other-items-untouched", rs({"old": dict(LEG), "b": [1, {"c": None}], "a": "x", "c": {"phase": "LEGACY_READY"}}))
ret("item-last", rs({"a": {}, "old": dict(LEG)}))
ret("fields-kept", rs({"old": dict(LEG, plan_path="p", checkpoints={"C1": {"status": "COMPLETE"}},
                                   governing_workflow_version="1", completion_obligations_accepted=None)}))
for label, rev in REVISIONS:
    ret("revision-" + label, rs({"old": with_revision(LEG, rev)}))
for label, v in STORED:
    ret("now-" + label, rs(), now=v)
for label, wid in [("slug", "old"), ("quote", "it's"), ("dquote", 'say "hi"'), ("backslash", "a\\b"),
                   ("unicode", "été"), ("astral", "\U0001f600"), ("dash", "a-b"), ("digits", "12"),
                   ("upper", "OLD"), ("dot", "a.b"), ("regex-meta", "a+b(c)")]:
    ret("id-" + label, rs({wid: dict(LEG), "other": {}}), wid)
# `retire` does not validate the id as a slug, only the confirmation names it
ret("id-empty", rs({"": dict(LEG)}), "", confirmation="retirement of ")
ret("id-space", rs({" ": dict(LEG)}), " ", confirmation="retirement of  ")
ret("id-newline", rs({"a\nb": dict(LEG)}), "a\nb", confirmation="retirement of a\nb")
# the confirmation, judged before the state is read
for label, v in [("empty", ""), ("space", "  "), ("null", None), ("int", 5), ("list", ["retirement of old"]),
                 ("dict", {"a": 1}), ("true", True), ("zero", 0), ("no-id", "retirement"), ("no-word", "old"),
                 ("other-id", "retirement of other"), ("prefix-id", "retirement of old-2"),
                 ("suffix-id", "retirement of gold"), ("id-glued", "retirement of old_x"),
                 ("word-glued", "retirements of old"), ("upper", "RETIREMENT OF OLD"),
                 ("mixed", "Retirement Of Old."), ("punct", "(old) retirement!"), ("id-is-word-only", "retirement"),
                 ("two-words", "retirement retirement old"), ("newline", "retirement\nof\nold"),
                 ("unicode", "retirement of old é\U0001f600")]:
    ret("confirmation-" + label, rs(), confirmation=v)
    ret("confirmation-bad-state-" + label, 5, confirmation=v)
ret("confirmation-word-inside-id", rs({"retirement": dict(LEG)}), "retirement", confirmation="retirement of retirement")
ret("confirmation-word-only-in-id", rs({"retirement": dict(LEG)}), "retirement", confirmation="old retirement")
ret("confirmation-id-is-word-once", rs({"retirement": dict(LEG)}), "retirement", confirmation="retirement")
ret("confirmation-id-is-word-twice", rs({"retirement": dict(LEG)}), "retirement", confirmation="retirement retirement")
for label, wid in [("null", None), ("int", 5), ("true", True), ("list", ["old"]), ("dict", {"a": 1}), ("float-like", 1)]:
    ret("wrong-id-" + label, rs(), wid)
    ret("wrong-id-empty-confirmation-" + label, rs(), wid, confirmation="")
# shapes of the state, the work items and the work item
for label, v in WRONG:
    ret("wrong-state-" + label, v)
    ret("wrong-work-items-" + label, {"work_items": v})
    ret("wrong-work-items-active-" + label, {"work_items": v, "active_work_item_id": "old"})
    ret("wrong-item-" + label, rs({"old": v}))
    ret("wrong-phase-" + label, rs({"old": dict(LEG, phase=v)}))
    ret("wrong-active-" + label, rs(active=v))
    ret("wrong-checkpoint-id-" + label, rs({"old": dict(LEG, current_checkpoint_id=v)}))
    ret("wrong-parent-" + label, rs({"old": dict(LEG), "kid": {"parent_work_item_id": v, "phase": "PLANNING"}}))
    ret("wrong-child-" + label, rs({"old": dict(LEG), "kid": v}))
    ret("wrong-child-phase-" + label, rs({"old": dict(LEG), "kid": {"parent_work_item_id": "old", "phase": v}}))
ret("wrong-state-missing-work-items", {"schema_version": 2})
ret("wrong-item-missing", rs({"other": {"phase": "LEGACY_READY"}}))
ret("wrong-item-missing-case", rs({"OLD": dict(LEG)}))
ret("wrong-item-missing-prefix", rs({"old-2": dict(LEG)}))
ret("wrong-item-missing-empty-work-items", rs({}))
ret("wrong-work-items-active-missing-item", rs({"other": {}}, "old"))
# the phase
for label, phase in [("absent", "@absent"), ("implementing", "IMPLEMENTING"), ("complete", "MILESTONE_COMPLETE"),
                     ("planning", "PLANNING"), ("lower", "legacy_ready"), ("trailing", "LEGACY_READY "),
                     ("leading", " LEGACY_READY"), ("empty", ""), ("quote", "it's"), ("unicode", "LEGACY_REÀDY"),
                     ("astral", "\U0001f600")]:
    item = dict(LEG)
    if phase == "@absent":
        del item["phase"]
    else:
        item["phase"] = phase
    ret("phase-" + label, rs({"old": item}))
# the active item and the children
ret("active-is-item", rs(active="old"))
ret("active-is-item-and-children", rs({"old": dict(LEG), "kid": {"parent_work_item_id": "old", "phase": "PLANNING"}}, "old"))
ret("active-other-case", rs(active="OLD"))
ret("active-prefix", rs(active="old-2"))
ret("active-bool-not-id", rs(active=True))
ret("child-planning", rs({"old": dict(LEG), "kid": {"parent_work_item_id": "old", "phase": "PLANNING"}}))
ret("child-complete", rs({"old": dict(LEG), "kid": {"parent_work_item_id": "old", "phase": "MILESTONE_COMPLETE"}}))
ret("child-phase-absent", rs({"old": dict(LEG), "kid": {"parent_work_item_id": "old"}}))
ret("child-phase-lower-complete", rs({"old": dict(LEG), "kid": {"parent_work_item_id": "old", "phase": "milestone_complete"}}))
ret("child-of-other", rs({"old": dict(LEG), "kid": {"parent_work_item_id": "other", "phase": "PLANNING"}}))
ret("child-no-parent", rs({"old": dict(LEG), "kid": {"phase": "PLANNING"}}))
ret("children-two", rs({"old": dict(LEG), "k2": {"parent_work_item_id": "old", "phase": "A"},
                        "k1": {"parent_work_item_id": "old", "phase": "B"}}))
ret("children-listing-quotes", rs({"old": dict(LEG), "it's": {"parent_work_item_id": "old", "phase": "A"},
                                   'say "hi"': {"parent_work_item_id": "old", "phase": "B"},
                                   "é": {"parent_work_item_id": "old", "phase": "C"}}))
ret("children-mixed", rs({"old": dict(LEG), "done": {"parent_work_item_id": "old", "phase": "MILESTONE_COMPLETE"},
                          "open": {"parent_work_item_id": "old", "phase": "IMPLEMENTING"}}))
ret("children-bool-parent", rs({"old": dict(LEG), "kid": {"parent_work_item_id": True, "phase": "PLANNING"}}))
ret("children-terminal-then-bad-phase", rs({"old": dict(LEG), "a": {"parent_work_item_id": "old", "phase": "MILESTONE_COMPLETE"},
                                            "b": {"parent_work_item_id": "old", "phase": ["x"]}}))
ret("children-open-then-bad-phase", rs({"old": dict(LEG), "a": {"parent_work_item_id": "old", "phase": "PLANNING"},
                                        "b": {"parent_work_item_id": "old", "phase": ["x"]}}))
ret("children-bad-phase-then-open", rs({"old": dict(LEG), "b": {"parent_work_item_id": "old", "phase": ["x"]},
                                        "a": {"parent_work_item_id": "old", "phase": "PLANNING"}}))
ret("children-non-dict-then-open", rs({"old": dict(LEG), "b": 5, "a": {"parent_work_item_id": "old", "phase": "PLANNING"}}))
ret("children-open-then-non-dict", rs({"old": dict(LEG), "a": {"parent_work_item_id": "old", "phase": "PLANNING"}, "b": 5}))
ret("children-bad-parent-after-open-parent", rs({"old": dict(LEG), "a": {"parent_work_item_id": ["x"], "phase": "PLANNING"}}))
ret("children-itself", rs({"old": dict(LEG, parent_work_item_id="old")}))
# the order of the refusals
ret("order-phase-before-active", rs({"old": dict(LEG, phase="PLANNING")}, "old"))
ret("order-phase-before-children", rs({"old": dict(LEG, phase="PLANNING"), "kid": {"parent_work_item_id": "old", "phase": "A"}}))
ret("order-active-before-children", rs({"old": dict(LEG), "kid": {"parent_work_item_id": "old", "phase": "A"}}, "old"))
ret("order-children-before-revision", rs({"old": dict(LEG, state_revision="x"), "kid": {"parent_work_item_id": "old", "phase": "A"}}))
ret("order-no-item-before-active", rs({"other": {}}, "old"))
# deep values: the writer refuses more than 127 levels; `copy.deepcopy` stops at 400 to 600
ret("deep-allowed", rs(deep=nested(100)))
ret("pin-deep", rs(deep=nested(200)), defect="DIV-NESTING")
ret("pin-deep-in-item", rs({"old": dict(LEG, deep=nested(200))}), defect="DIV-NESTING")
ret("pin-deepcopy-600", rs(deep=nested(600)), defect="DIV-NESTING")
ret("pin-deepcopy-600-in-item", rs({"old": dict(LEG, deep=nested(600))}), defect="DIV-NESTING")
ret("deepcopy-600-wrong-phase", rs({"old": dict(LEG, phase="PLANNING")}, deep=nested(600)))
ret("deepcopy-600-active", rs(active="old", deep=nested(600)))
ret("deepcopy-600-children", rs({"old": dict(LEG), "kid": {"parent_work_item_id": "old", "phase": "A"}}, deep=nested(600)))
ret("deepcopy-600-bad-confirmation", rs(deep=nested(600)), confirmation="")
ret("pin-deepcopy-600-bad-revision", rs({"old": dict(LEG, state_revision="x")}, deep=nested(600)), defect="DIV-NESTING")


# ============================================================ migrate_plan_review_stage_keys
M = "migrate_plan_review_stage_keys"


def mig(label, state, defect=None):
    return add(M, label, [state], defect=defect)


def ms(items, **extra):
    return dict({"schema_version": 2, "work_items": items}, **extra)


LOW_L, LOW_M = "local_model_plan_review", "manual_external_plan_review"
UP_L, UP_M = "LOCAL_MODEL_PLAN_REVIEW", "MANUAL_EXTERNAL_PLAN_REVIEW"
mig("legacy-local", ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_L: {"a": 1}}}}))
mig("legacy-manual", ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_M: {"a": 1}}}}))
mig("legacy-both", ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_M: 1, LOW_L: 2}}}))
mig("canonical-unchanged", ms({"w": {"phase": "PLANNING", "plan_review_stages": {UP_L: {"a": 1}, UP_M: 2}}}))
mig("review-content-id-passes", ms({"w": {"phase": "PLANNING", "plan_review_stages": {"review_content_id": "r", LOW_L: 1}}}))
mig("review-content-id-last", ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_L: 1, "review_content_id": "r"}}}))
mig("mixed-keys-order", ms({"w": {"phase": "PLANNING", "plan_review_stages": {
    "x": 1, "review_content_id": None, UP_L: 2, LOW_M: 3, "y": [4]}}}))
mig("unknown-keys-pass", ms({"w": {"phase": "PLANNING", "plan_review_stages": {"other": 1, "": 2, "é": 3, "LOCAL": 4}}}))
mig("case-variants-are-not-aliases", ms({"w": {"phase": "PLANNING", "plan_review_stages": {
    "Local_Model_Plan_Review": 1, "local_model_plan_review ": 2, " local_model_plan_review": 3}}}))
mig("empty-stages", ms({"w": {"phase": "PLANNING", "plan_review_stages": {}}}))
mig("null-stages", ms({"w": {"phase": "PLANNING", "plan_review_stages": None}}))
mig("absent-stages", ms({"w": {"phase": "PLANNING"}}))
mig("canonical-position-of-first-raw", ms({"w": {"phase": "PLANNING", "plan_review_stages": {
    "a": 0, LOW_L: 1, "b": 2, UP_L: 1, "c": 3}}}))
mig("canonical-first-then-legacy", ms({"w": {"phase": "PLANNING", "plan_review_stages": {UP_L: 1, "b": 2, LOW_L: 1}}}))
# a duplicate collapses only when the values are equal
for label, a, b in [("ints", 1, 1), ("int-bool", 1, True), ("zero-false", 0, False), ("dicts", {"a": 1, "b": [2]}, {"b": [2], "a": 1}),
                    ("dict-int-bool", {"a": 1}, {"a": True}), ("lists", [1, 2], [1, 2]), ("none", None, None),
                    ("strs", "x", "x"), ("nested", {"a": {"b": [None]}}, {"a": {"b": [None]}})]:
    mig("same-" + label, ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_L: a, UP_L: b}}}))
    mig("same-reversed-" + label, ms({"w": {"phase": "PLANNING", "plan_review_stages": {UP_L: a, LOW_L: b}}}))
for label, a, b in [("ints", 1, 2), ("int-str", 1, "1"), ("none-zero", None, 0), ("list-order", [1, 2], [2, 1]),
                    ("dict-keys", {"a": 1}, {"b": 1}), ("str-case", "x", "X"), ("empty-str-none", "", None),
                    ("quotes", "it's", 'say "hi"'), ("unicode", "é", "e"), ("list-dict", [], {}), ("true-two", True, 2),
                    ("big", 10 ** 30, 10 ** 30 + 1)]:
    mig("conflict-" + label, ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_L: a, UP_L: b}}}))
    mig("conflict-reversed-" + label, ms({"w": {"phase": "PLANNING", "plan_review_stages": {UP_L: a, LOW_L: b}}}))
mig("conflict-manual", ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_M: 1, UP_M: 2}}}))
mig("conflict-between-others-first", ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_M: 1, LOW_L: 5, UP_L: 6, UP_M: 2}}}))
mig("conflict-third-raw-key", ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_L: 1, UP_L: 1, "x": 0}}}))
# the phase
for label, phase in [("planning", "PLANNING"), ("implementing", "IMPLEMENTING"), ("legacy", "LEGACY_READY"),
                     ("lower-complete", "milestone_complete"), ("trailing", "MILESTONE_COMPLETE "),
                     ("empty", ""), ("unicode", "é"), ("null", None), ("int", 1), ("true", True), ("false", False),
                     ("zero", 0), ("big", 10 ** 30), ("absent", "@absent")]:
    item = {"plan_review_stages": {LOW_L: 1}}
    if phase != "@absent":
        item["phase"] = phase
    mig("phase-" + label, ms({"w": item}))
for label, phase in [("list", ["MILESTONE_COMPLETE"]), ("empty-list", []), ("dict", {"a": 1}), ("empty-dict", {})]:
    mig("wrong-phase-unhashable-" + label, ms({"w": {"phase": phase, "plan_review_stages": {LOW_L: 1}}}))
    mig("wrong-phase-unhashable-null-stages-" + label, ms({"w": {"phase": phase, "plan_review_stages": None}}))
    mig("wrong-phase-unhashable-absent-stages-" + label, ms({"w": {"phase": phase}}))
# terminal records are not read at all
TERM = "MILESTONE_COMPLETE"
mig("terminal-skipped", ms({"w": {"phase": TERM, "plan_review_stages": {LOW_L: 1}}}))
mig("terminal-skipped-ambiguous", ms({"w": {"phase": TERM, "plan_review_stages": {LOW_L: 1, UP_L: 2}}}))
for label, v in WRONG:
    mig("terminal-skipped-wrong-stages-" + label, ms({"w": {"phase": TERM, "plan_review_stages": v}}))
    mig("wrong-stages-" + label, ms({"w": {"phase": "PLANNING", "plan_review_stages": v}}))
# shapes of the state and the work items
for label, v in WRONG:
    mig("wrong-state-" + label, v)
    mig("wrong-work-items-" + label, {"work_items": v})
    mig("wrong-item-" + label, ms({"w": v}))
    mig("wrong-item-after-ok-" + label, ms({"a": {"phase": "PLANNING", "plan_review_stages": {LOW_L: 1}}, "w": v}))
mig("empty-state", {})
mig("no-work-items", {"schema_version": 2})
mig("empty-work-items", ms({}))
mig("work-items-null", {"work_items": None})
mig("other-top-level-kept", ms({"w": {"phase": "PLANNING"}}, active_work_item_id="w", z=[1, 2]))
mig("key-order-kept", ms({"w": {"z": 1, "plan_review_stages": {LOW_L: 1}, "phase": "PLANNING", "a": 2}}))
mig("other-item-fields-kept", ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_L: 1}, "checkpoints": {"C": {}},
                                        "implementation_review_stages": {LOW_L: 1}, "review_round_counts": None}}))
mig("implementation-stages-not-migrated", ms({"w": {"phase": "PLANNING", "implementation_review_stages": {LOW_L: 1, UP_L: 2}}}))
for label, v in WRONG:
    mig("implementation-stages-wrong-" + label, ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_L: 1}, "implementation_review_stages": v}}))
mig("several-items", ms({"a": {"phase": "PLANNING", "plan_review_stages": {LOW_L: 1}}, "b": {"phase": TERM, "plan_review_stages": {LOW_L: 2}},
                         "c": {"phase": "IMPLEMENTING", "plan_review_stages": {LOW_M: 3, "review_content_id": "r"}},
                         "d": {"phase": "AMENDING_PLAN"}, "e": {"phase": "PLANNING", "plan_review_stages": None}}))
mig("unicode-values", ms({"é": {"phase": "PLANNING", "note": "\U0001f600", "plan_review_stages": {LOW_L: "é"}}}))
# the first failure ends the run, in the order the items are read
AMB = {"phase": "PLANNING", "plan_review_stages": {LOW_L: 1, UP_L: 2}}
AMB2 = {"phase": "PLANNING", "plan_review_stages": {LOW_M: 1, UP_M: 2}}
HASH = {"phase": ["x"], "plan_review_stages": {LOW_L: 1}}
BADITEM = 5
BADSTAGES = {"phase": "PLANNING", "plan_review_stages": 5}
mig("order-ambiguous-then-ambiguous", ms({"a": AMB, "b": AMB2}))
mig("order-ambiguous-then-ambiguous-reversed", ms({"b": AMB2, "a": AMB}))
mig("order-ambiguous-then-non-dict-item", ms({"a": AMB, "b": BADITEM}))
mig("order-non-dict-item-then-ambiguous", ms({"b": BADITEM, "a": AMB}))
mig("order-ambiguous-then-unhashable-phase", ms({"a": AMB, "b": HASH}))
mig("order-unhashable-phase-then-ambiguous", ms({"b": HASH, "a": AMB}))
mig("order-ambiguous-then-bad-stages", ms({"a": AMB, "b": BADSTAGES}))
mig("order-bad-stages-then-ambiguous", ms({"b": BADSTAGES, "a": AMB}))
mig("order-bad-stages-then-non-dict-item", ms({"b": BADSTAGES, "a": BADITEM}))
mig("order-non-dict-item-then-bad-stages", ms({"a": BADITEM, "b": BADSTAGES}))
mig("order-bad-stages-then-unhashable-phase", ms({"b": BADSTAGES, "a": HASH}))
mig("order-unhashable-phase-then-bad-stages", ms({"a": HASH, "b": BADSTAGES}))
mig("order-non-dict-item-then-unhashable-phase", ms({"b": BADITEM, "a": HASH}))
mig("order-unhashable-phase-then-non-dict-item", ms({"a": HASH, "b": BADITEM}))
mig("order-terminal-bad-stages-then-ambiguous", ms({"a": {"phase": TERM, "plan_review_stages": 5}, "b": AMB}))
mig("order-ok-then-ambiguous", ms({"a": {"phase": "PLANNING", "plan_review_stages": {LOW_L: 1}}, "b": AMB}))
mig("order-ok-then-non-dict-item", ms({"a": {"phase": "PLANNING", "plan_review_stages": {LOW_L: 1}}, "b": BADITEM}))
mig("order-skipped-null-stages-then-ambiguous", ms({"a": {"phase": "PLANNING", "plan_review_stages": None}, "b": AMB}))
mig("order-phase-before-stages", ms({"a": {"phase": ["x"], "plan_review_stages": 5}}))
mig("order-phase-absent-stages-bad", ms({"a": {"plan_review_stages": 5}}))
# deep values: the writer refuses more than 127 levels; `copy.deepcopy` stops at 400 to 600
mig("deep-allowed", ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_L: nested(100)}}}))
mig("pin-deep", ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_L: nested(200)}}}), defect="DIV-NESTING")
mig("pin-deep-terminal", ms({"w": {"phase": TERM, "deep": nested(200)}}), defect="DIV-NESTING")
mig("pin-deepcopy-600", ms({"w": {"phase": "PLANNING", "plan_review_stages": {LOW_L: nested(600)}}}), defect="DIV-NESTING")
mig("pin-deepcopy-600-terminal", ms({"w": {"phase": TERM, "deep": nested(600)}}), defect="DIV-NESTING")
mig("pin-deepcopy-600-ambiguous", ms({"w": AMB}, deep=nested(600)), defect="DIV-NESTING")
mig("pin-deepcopy-600-wrong-work-items", {"deep": nested(600), "work_items": 5}, defect="DIV-NESTING")
mig("pin-deepcopy-600-list-state", nested(600), defect="DIV-NESTING")


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("ps5l-*"):
        if old.name not in CASES:
            shutil.rmtree(old)
    for cid, case in CASES.items():
        d = out / cid
        d.mkdir(exist_ok=True)
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    pins = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else None
    if pins:
        pins.write_text("".join(f"{c} {d}\n" for c, d in sorted(DEFECTS.items())))
    print(len(CASES), "cases,", len(DEFECTS), "pins declared up front")


if __name__ == "__main__":
    main()
