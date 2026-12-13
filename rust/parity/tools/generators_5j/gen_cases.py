#!/usr/bin/env python3
"""Writes the `ps5j-*` function cases of slice 5j (the config transforms, the registry and mapping
generators and the artifact-declaration template of `workflow_state.py`) into CASESDIR: `case.json`
and, for the cases that read a working tree, its `input/`; `parity.py record` writes `expected/`.
Deterministic: the same inputs give byte-identical cases. It reads the frozen `scripts/` for the
generated declarations used as fixtures and nothing else.
Usage: gen_cases.py CASESDIR [PINS_FILE]   (PINS_FILE: `<case id> <register id>` per line, for register_pins.py)"""
import itertools, json, pathlib, shutil, sys

REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts())]
sys.dont_write_bytecode = True
import workflow_state as ws

SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CASES = {}
INPUTS = {}
# Cases whose input a Rust refusal changes (D-007): Python reads the value, the Rust reader or the
# generator refuses it; `parity.py record-rust` pins the Rust answer.
DEFECTS = {}  # case id -> register id

WRAPPED_ORDERED = {
    "build_activated_config", "build_rolled_back_config", "generate_registry", "generate_mapping",
    "_implementation_stage_default", "_classify_declared_backlog", "generate_artifacts_declarations",
}
WRAPPED_PLAIN = {"_classify_declared_backlog": "ps8__classify_declared_backlog",
                 "generate_artifacts_declarations": "ps8_generate_artifacts_declarations"}


def add(fn, label, args=(), kwargs=None, ordered=True, files=None, chmod=None, defect=None):
    """One case. `ordered` answers the key order Python built (a `ps8_ordered_*` wrapper and the
    `ordered_` op); otherwise the plain frame (sorted keys) of the function itself (or its
    `block_import` wrapper). `files` is the working tree the case reads: path to text, bytes
    (`{"b64": ...}` is not needed: bytes are written as is) or `{"symlink": target}`."""
    if fn == "render_registry_markdown":
        ordered = False
    if ordered:
        assert fn in WRAPPED_ORDERED, fn
        py, op = "parity_wrappers.ps8_ordered_" + fn, "pure_state.ordered_" + fn
    else:
        py = "parity_wrappers." + WRAPPED_PLAIN[fn] if (kwargs or {}).get("block_import") else "workflow_state." + fn
        op = "pure_state." + fn
    cid = "ps5j-" + fn.strip("_").replace("_", "-") + "-" + ("" if ordered or fn == "render_registry_markdown" else "plain-") + label
    assert cid not in CASES, cid
    case = {
        "id": cid, "kind": "function", "description": label,
        "function": {"python": py, "rust_op": op, "rust_shim": SHIM},
        "args": list(args), "kwargs": kwargs or {}, "env": {}, "normalize": [], "cwd_tree": bool(files),
    }
    if chmod:
        case["chmod"] = chmod
    if defect:
        case["defect"] = defect
        DEFECTS[cid] = defect
    CASES[cid] = case
    if files:
        INPUTS[cid] = files
    return cid


WRONG = [("none", None), ("int", 5), ("true", True), ("false", False), ("str", "abc"), ("list", ["a"]),
         ("dict", {"a": 1}), ("zero", 0), ("empty-list", []), ("empty-dict", {}), ("empty-str", "")]

# ------------------------------------------------------------------------------------------ config transforms
VERSIONS = [("21", "2.1"), ("22", "2.2")]
TARGETS = [("21", "2.1"), ("22", "2.2"), ("1", "1"), ("3", "3"), ("210", "2.10"), ("empty", ""), ("trail", "2.1 "),
           ("lead", " 2.1"), ("alpha", "x"), ("unicode", "2.\u0661"), ("none", None), ("true", True), ("zero", 0),
           ("int", 21), ("list", ["2.1"]), ("empty-list", []), ("dict", {"2.1": 1}), ("empty-dict", {}),
           ("nested", [[1]]), ("quote", "it's"), ("dquote", 'say "hi"'), ("both-quotes", "it's \"x\""),
           ("newline", "2.1\n"), ("long", "9" * 70)]
CONFIGS = {
    "empty": {},
    "default": {"schema_version": 1, "default_workflow_version": "1", "supported_versions": ["1", "2.1"]},
    "at-21": {"schema_version": 1, "default_workflow_version": "2.1", "supported_versions": ["1", "2.1"]},
    "at-22": {"schema_version": 1, "default_workflow_version": "2.2", "supported_versions": ["1", "2.1", "2.2"]},
    "at-22-no-22-listed": {"schema_version": 1, "default_workflow_version": "2.2", "supported_versions": ["1", "2.1"]},
    "at-1": {"schema_version": 1, "default_workflow_version": "1", "supported_versions": ["1"]},
    "supported-first": {"supported_versions": ["1"], "default_workflow_version": "1", "schema_version": 1},
    "supported-only": {"supported_versions": ["1", "2.1"]},
    "default-only": {"default_workflow_version": "2.1"},
    "default-only-1": {"default_workflow_version": "1"},
    "extra-keys": {"z": 1, "default_workflow_version": "1", "a": {"k": [1, 2]}, "supported_versions": ["1"], "backlog": {"file": "b"}},
    "default-last": {"supported_versions": ["1"], "a": 1, "default_workflow_version": "1"},
    "supported-dups": {"default_workflow_version": "1", "supported_versions": ["2.1", "2.1", "1"]},
    "supported-has-target-first": {"default_workflow_version": "1", "supported_versions": ["2.1", "1"]},
    "supported-empty": {"default_workflow_version": "1", "supported_versions": []},
    "supported-str": {"default_workflow_version": "1", "supported_versions": "ab"},
    "supported-str-target": {"default_workflow_version": "1", "supported_versions": "2.1"},
    "supported-str-empty": {"default_workflow_version": "1", "supported_versions": ""},
    "supported-dict": {"default_workflow_version": "1", "supported_versions": {"x": 1, "2.1": 2}},
    "supported-dict-empty": {"default_workflow_version": "1", "supported_versions": {}},
    "supported-int": {"default_workflow_version": "1", "supported_versions": 5},
    "supported-none": {"default_workflow_version": "1", "supported_versions": None},
    "supported-true": {"default_workflow_version": "1", "supported_versions": True},
    "supported-mixed": {"default_workflow_version": "1", "supported_versions": [1, None, "1", ["x"], {"k": 1}]},
    "supported-int-21": {"default_workflow_version": "1", "supported_versions": [21]},
    "default-none": {"default_workflow_version": None, "supported_versions": ["1"]},
    "default-int": {"default_workflow_version": 2, "supported_versions": ["1"]},
    "default-true": {"default_workflow_version": True, "supported_versions": ["1"]},
    "default-list": {"default_workflow_version": ["2.1"], "supported_versions": ["1"]},
    "default-empty-list": {"default_workflow_version": [], "supported_versions": ["1"]},
    "default-dict": {"default_workflow_version": {"a": 1}, "supported_versions": ["1"]},
    "default-empty-dict": {"default_workflow_version": {}, "supported_versions": ["1"]},
    "default-other": {"default_workflow_version": "3", "supported_versions": ["1"]},
    "default-quote": {"default_workflow_version": "it's", "supported_versions": ["1"]},
    "default-unicode": {"default_workflow_version": "\u00e9\uff12\U0001F600", "supported_versions": ["1"]},
    "default-big": {"default_workflow_version": 10 ** 30, "supported_versions": ["1"]},
    "null-config-values": {"default_workflow_version": None},
    "nested-config": {"default_workflow_version": "1", "supported_versions": ["1"], "n": {"a": {"b": [1, {"c": None}]}}},
    "unicode-keys": {"\u00e9": 1, "default_workflow_version": "1", "\U0001F600": [True], "supported_versions": ["1"]},
}
for ver in ("build_activated_config", "build_rolled_back_config"):
    for clabel, config in CONFIGS.items():
        add(ver, "default-version-" + clabel, [config])
        for tlabel in ("21", "22"):
            add(ver, f"{clabel}-to-{tlabel}", [config, dict(TARGETS)[tlabel]])
    for tlabel, target in TARGETS:
        add(ver, "target-" + tlabel, [{"default_workflow_version": "1", "supported_versions": ["1"]}, target])
        if tlabel not in ("21", "22"):
            add(ver, "target-" + tlabel + "-at-itself", [{"default_workflow_version": target, "supported_versions": ["1"]}, target])
    for label, config in WRONG:
        add(ver, "wrong-config-" + label, [config, "2.1"])
        add(ver, "wrong-config-" + label + "-default-target", [config])
        add(ver, "wrong-config-" + label + "-bad-target", [config, "3"])
        add(ver, "wrong-config-" + label + "-unhashable-target", [config, []])
    add(ver, "kwarg-target", [CONFIGS["default"]], {"target_version": "2.2"})
    add(ver, "kwarg-both", [], {"config": CONFIGS["at-22"], "target_version": "2.2"})
for tlabel, target in (("21", "2.1"), ("22", "2.2")):
    add("build_activated_config", "plain-" + tlabel, [CONFIGS["default"], target], ordered=False)
    add("build_rolled_back_config", "plain-" + tlabel, [{"default_workflow_version": target}, target], ordered=False)
def nested(levels):
    """A config whose `extra` value makes the result `levels` containers deep (the config itself is one)."""
    value = []
    for _ in range(levels - 2):
        value = [value]
    return {"default_workflow_version": "1", "supported_versions": ["1"], "extra": value}


for levels in (127, 128, 200):
    for ver in ("build_activated_config", "build_rolled_back_config"):
        config = nested(levels)
        if ver == "build_rolled_back_config":
            config["default_workflow_version"] = "2.1"
        for ordered in (True, False):
            add(ver, "nesting-%d%s" % (levels, "" if ordered else "-frame"), [config], ordered=ordered, defect="DIV-NESTING" if levels > (128 if ordered else 127) else None)
add("build_activated_config", "plain-error", [{}, "9"], ordered=False)
add("build_rolled_back_config", "plain-error", [{}, "2.1"], ordered=False)

# ------------------------------------------------------------------------------------------ the registry markdown
def cp(i="A", name="n", deps=None, cx="S", st="1", **extra):
    entry = {"id": i, "name": name}
    if deps is not None:
        entry["depends_on"] = deps
    entry["complexity"] = cx
    entry["session_target"] = st
    entry.update(extra)
    return entry


MD = {
    "empty": {"checkpoints": []},
    "one": {"checkpoints": [cp()]},
    "two-deps": {"checkpoints": [cp("A"), cp("B", deps=["A"])]},
    "three-deps": {"checkpoints": [cp("A"), cp("B"), cp("C", deps=["A", "B"])]},
    "empty-deps": {"checkpoints": [cp("A", deps=[])]},
    "no-deps-key": {"checkpoints": [{"id": "A", "name": "n", "complexity": "S", "session_target": "1"}]},
    "extra-key-ignored": {"checkpoints": [cp("A", extra="x")], "other": 1},
    "pipe-in-name": {"checkpoints": [cp("A", name="a | b")]},
    "newline-in-name": {"checkpoints": [cp("A", name="a\nb")]},
    "unicode": {"checkpoints": [cp("\u00c9", name="\uff12\U0001F600", cx="\u00e9", st="\u3000")]},
    "empty-strings": {"checkpoints": [cp("", name="", cx="", st="")]},
    "int-values": {"checkpoints": [cp(1, name=2, cx=3, st=4)]},
    "big-int": {"checkpoints": [cp(10 ** 30, cx=-5, st=0)]},
    "none-values": {"checkpoints": [cp(None, name=None, cx=None, st=None)]},
    "bool-values": {"checkpoints": [cp(True, name=False, cx=True, st=False)]},
    "list-values": {"checkpoints": [cp(["a", 1], name=[], cx=[None, True], st=[["x"]])]},
    "dict-values": {"checkpoints": [cp({"k": "v"}, name={}, cx={"a": [1, {"b": None}]}, st={"q": "it's"})]},
    "quote-values": {"checkpoints": [cp("it's", name='say "hi"', cx="it's \"x\"", st="a\\b")]},
    "deps-str": {"checkpoints": [cp("A", deps="abc")]},
    "deps-empty-str": {"checkpoints": [cp("A", deps="")]},
    "deps-str-unicode": {"checkpoints": [cp("A", deps="\u00e9\U0001F600")]},
    "deps-dict": {"checkpoints": [cp("A", deps={"k": 1, "j": 2})]},
    "deps-empty-dict": {"checkpoints": [cp("A", deps={})]},
    "deps-int": {"checkpoints": [cp("A", deps=5)]},
    "deps-zero": {"checkpoints": [cp("A", deps=0)]},
    "deps-none": {"checkpoints": [cp("A")] and [{"id": "A", "name": "n", "depends_on": None, "complexity": "S", "session_target": "1"}]},
    "deps-true": {"checkpoints": [cp("A", deps=True)]},
    "deps-false": {"checkpoints": [cp("A", deps=False)]},
    "deps-list-int-first": {"checkpoints": [cp("A", deps=[1, "x"])]},
    "deps-list-int-second": {"checkpoints": [cp("A", deps=["x", 2])]},
    "deps-list-int-third": {"checkpoints": [cp("A", deps=["x", "y", 3])]},
    "deps-list-none": {"checkpoints": [cp("A", deps=[None])]},
    "deps-list-bool": {"checkpoints": [cp("A", deps=["x", False])]},
    "deps-list-list": {"checkpoints": [cp("A", deps=[["x"]])]},
    "deps-list-dict": {"checkpoints": [cp("A", deps=["x", {}])]},
    "deps-list-empty-str": {"checkpoints": [cp("A", deps=[""])]},
    "deps-list-two-empty-str": {"checkpoints": [cp("A", deps=["", ""])]},
    "deps-error-before-key-error": {"checkpoints": [{"id": "A", "depends_on": 5}]},
    "missing-id": {"checkpoints": [{"name": "n", "depends_on": [], "complexity": "S", "session_target": "1"}]},
    "missing-name": {"checkpoints": [{"id": "A", "complexity": "S", "session_target": "1"}]},
    "missing-complexity": {"checkpoints": [{"id": "A", "name": "n", "session_target": "1"}]},
    "missing-session": {"checkpoints": [{"id": "A", "name": "n", "complexity": "S"}]},
    "missing-all": {"checkpoints": [{}]},
    "missing-two-first-reported": {"checkpoints": [{"id": "A", "session_target": "1"}]},
    "missing-complexity-and-session": {"checkpoints": [{"id": "A", "name": "n"}]},
    "missing-name-and-session": {"checkpoints": [{"id": "A", "complexity": "S"}]},
    "missing-id-and-name": {"checkpoints": [{"complexity": "S", "session_target": "1"}]},
    "second-entry-bad": {"checkpoints": [cp("A"), {"id": "B"}]},
    "first-entry-str": {"checkpoints": ["ab", cp("A")]},
    "entry-list": {"checkpoints": [[]]},
    "entry-none": {"checkpoints": [None]},
    "entry-int": {"checkpoints": [5]},
    "entry-true": {"checkpoints": [True]},
    "entry-str": {"checkpoints": ["x"]},
    "checkpoints-str": {"checkpoints": "ab"},
    "checkpoints-empty-str": {"checkpoints": ""},
    "checkpoints-dict": {"checkpoints": {"a": 1}},
    "checkpoints-empty-dict": {"checkpoints": {}},
    "checkpoints-int": {"checkpoints": 5},
    "checkpoints-none": {"checkpoints": None},
    "checkpoints-true": {"checkpoints": True},
    "no-checkpoints": {},
    "many": {"checkpoints": [cp("C%d" % i, deps=["C%d" % (i - 1)] if i else None) for i in range(12)]},
    "bad-key-case": {"Checkpoints": []},
}
for label, registry in MD.items():
    add("render_registry_markdown", label, [registry])
for label, v in WRONG:
    add("render_registry_markdown", "wrong-registry-" + label, [v])
add("render_registry_markdown", "wrong-registry-nested-list", [[[]]])

# ------------------------------------------------------------------------------------------ registry and mapping
IDS = [("simple", "wi"), ("digits", "0abc"), ("dashes", "a-b_c"), ("one-char", "a"), ("len64", "a" * 64), ("len65", "a" * 65),
       ("empty", ""), ("upper", "Bad"), ("lead-dash", "-a"), ("lead-underscore", "_a"), ("space", "a b"), ("dot", "a.b"),
       ("slash", "a/b"), ("unicode", "\u00e9"), ("newline", "wi\n"), ("two-newlines", "wi\n\n"), ("lead-newline", "\nwi"),
       ("none", None), ("int", 5), ("true", True), ("list", ["wi"]), ("dict", {"a": 1}), ("empty-list", []), ("zero", 0),
       ("quote", "it's"), ("tab", "a\tb"), ("nul", "a\u0000b"), ("fullwidth-digit", "\uff11a"), ("arabic-digit", "\u0661a")]
CPS = {
    "none": [], "single": [{"id": "A"}], "chain": [{"id": "A"}, {"id": "B", "depends_on": ["A"]}, {"id": "C", "depends_on": ["B", "A"]}],
    "extra-fields": [{"id": "A", "name": "n", "complexity": "S", "extra": {"z": 1, "a": 2}}], "unordered": [{"id": "B", "depends_on": ["A"]}, {"id": "A"}],
    "self-dep": [{"id": "A", "depends_on": ["A"]}], "unknown-dep": [{"id": "A", "depends_on": ["Z"]}], "forward-dep": [{"id": "A", "depends_on": ["B"]}, {"id": "B"}],
    "dup-ids": [{"id": "A"}, {"id": "A", "depends_on": ["A"]}], "no-id": [{"name": "x"}], "int-ids": [{"id": 1}, {"id": 2, "depends_on": [1]}],
    "int-dep-missing": [{"id": 1, "depends_on": [2]}], "bool-int-ids": [{"id": 1}, {"id": 2, "depends_on": [True]}], "none-id": [{"id": None}, {"id": "B", "depends_on": [None]}],
    "deps-str": [{"id": "A"}, {"id": "B", "depends_on": "A"}], "deps-str-chars": [{"id": "a"}, {"id": "B", "depends_on": "a"}], "deps-int": [{"id": "A", "depends_on": 5}],
    "deps-none": [{"id": "A", "depends_on": None}], "deps-dict": [{"id": "A"}, {"id": "B", "depends_on": {"A": 1}}], "deps-list-unhashable": [{"id": "A", "depends_on": [[]]}],
    "id-unhashable": [{"id": []}], "id-dict": [{"id": {"a": 1}}], "entry-str": ["ab"], "entry-none": [None], "entry-list": [[]], "entry-int": [3],
    "unicode-ids": [{"id": "\u00c9"}, {"id": "\U0001F600", "depends_on": ["\u00c9"]}], "quote-id-error": [{"id": "it's", "depends_on": ["x\"y"]}],
    "long-chain": [{"id": "C%d" % i, **({"depends_on": ["C%d" % (i - 1)]} if i else {})} for i in range(20)],
    "deep-value": [{"id": "A", "extra": [[[[[[[[[[1]]]]]]]]]]}],
}
CHECKPOINT_VALUES = [("str", "ab"), ("empty-str", ""), ("dict", {"a": 1}), ("dict-with-id", {"id": "A"}), ("empty-dict", {}), ("int", 5), ("none", None),
                     ("true", True), ("zero", 0), ("nested-list", [[]])]
REVISIONS = [("one", 1), ("big", 10 ** 30), ("neg", -1), ("zero", 0), ("none", None), ("str", "1"), ("true", True), ("list", [1]), ("dict", {"a": 1}), ("empty", "")]
for ilabel, wid in IDS:
    add("generate_registry", "id-" + ilabel, [wid, 1, [{"id": "A"}]])
    add("generate_mapping", "id-" + ilabel, [wid, {"R1": {"checkpoint_ids": ["A"]}}], {"registry": {"checkpoints": [{"id": "A"}]}})
for clabel, cps in CPS.items():
    add("generate_registry", "checkpoints-" + clabel, ["wi", 3, cps])
for label, value in CHECKPOINT_VALUES:
    add("generate_registry", "checkpoints-value-" + label, ["wi", 3, value])
for rlabel, rev in REVISIONS:
    add("generate_registry", "revision-" + rlabel, ["wi", rev, [{"id": "A"}]])
add("generate_registry", "kwargs", [], {"work_item_id": "wi", "plan_revision": 2, "checkpoints": [{"id": "A"}]})
add("generate_registry", "invalid-id-before-order", ["Bad", 1, [{"id": "B", "depends_on": ["A"]}]])

REG_AB = {"checkpoints": [{"id": "A"}, {"id": "B", "depends_on": ["A"]}]}
REQS = {
    "covered": {"R1": {"checkpoint_ids": ["A", "B"]}}, "two-reqs": {"R1": {"checkpoint_ids": ["A"]}, "R2": {"checkpoint_ids": ["B"]}},
    "overlap": {"R1": {"checkpoint_ids": ["A", "B"]}, "R2": {"checkpoint_ids": ["B"]}}, "unowned-b": {"R1": {"checkpoint_ids": ["A"]}},
    "unowned-both": {}, "unknown-id": {"R1": {"checkpoint_ids": ["A", "Z"]}}, "unknown-first": {"R1": {"checkpoint_ids": ["Z", "A"]}},
    "second-req-unknown": {"R1": {"checkpoint_ids": ["A", "B"]}, "R2": {"checkpoint_ids": ["Q"]}}, "int-id": {"R1": {"checkpoint_ids": [1]}},
    "ids-missing": {"R1": {}}, "ids-empty": {"R1": {"checkpoint_ids": []}}, "ids-none": {"R1": {"checkpoint_ids": None}},
    "ids-str": {"R1": {"checkpoint_ids": "AB"}}, "ids-str-chars": {"R1": {"checkpoint_ids": "A"}}, "ids-dict": {"R1": {"checkpoint_ids": {"A": 1, "B": 2}}},
    "ids-int": {"R1": {"checkpoint_ids": 5}}, "ids-unhashable": {"R1": {"checkpoint_ids": [[]]}}, "ids-list-dict": {"R1": {"checkpoint_ids": [{"a": 1}]}},
    "req-str": {"R1": "A"}, "req-list": {"R1": ["A"]}, "req-none": {"R1": None}, "req-int": {"R1": 5}, "req-true": {"R1": True},
    "requirements-list": [], "requirements-str": "ab", "requirements-int": 5, "requirements-none": None, "requirements-true": True,
    "requirements-list-pairs": [["R1", {"checkpoint_ids": ["A", "B"]}]], "requirement-key-quote": {"it's": {"checkpoint_ids": ["A", "B"]}},
    "unknown-then-unowned": {"R1": {"checkpoint_ids": ["Z"]}}, "extra-req-fields": {"R1": {"checkpoint_ids": ["A", "B"], "text": "x", "a": 1}},
    "unicode": {"\u00e9": {"checkpoint_ids": ["A", "B"]}},
}
for label, reqs in REQS.items():
    add("generate_mapping", label, ["wi", reqs], {"registry": REG_AB})
REGS = {
    "empty": {"checkpoints": []}, "unordered": {"checkpoints": [{"id": "B", "depends_on": ["A"]}, {"id": "A"}]},
    "str-ids": {"checkpoints": [{"id": "b"}, {"id": "a"}]}, "int-ids": {"checkpoints": [{"id": 2}, {"id": 1}]}, "mixed-ids": {"checkpoints": [{"id": 1}, {"id": None}]},
    "no-checkpoints-key": {}, "checkpoints-str": {"checkpoints": "ab"},
    "checkpoints-none": {"checkpoints": None}, "entry-no-id": {"checkpoints": [{}]}, "id-unhashable": {"checkpoints": [{"id": []}]}, "entry-str": {"checkpoints": ["a"]},
    "hand-edited-registry-list": [], "hand-edited-registry-none": None, "hand-edited-registry-str": "ab", "hand-edited-registry-int": 5,
    "ids-bool-int": {"checkpoints": [{"id": True}, {"id": 1}]}, "ids-nested": {"checkpoints": [{"id": "A"}, {"id": "B"}, {"id": "C"}, {"id": "D"}]},
}
for label, reg in REGS.items():
    add("generate_mapping", "registry-" + label, ["wi", {"R1": {"checkpoint_ids": ["A"]}}], {"registry": reg})
    add("generate_mapping", "registry-" + label + "-no-reqs", ["wi", {}], {"registry": reg})
add("generate_mapping", "kwargs", [], {"work_item_id": "wi", "requirements": REQS["covered"], "registry": REG_AB})
add("generate_mapping", "plain-ok", ["wi", REQS["covered"]], {"registry": REG_AB}, ordered=False)
add("generate_mapping", "plain-error", ["wi", REQS["unowned-b"]], {"registry": REG_AB}, ordered=False)
add("generate_registry", "plain-ok", ["wi", 1, CPS["chain"]], ordered=False)
add("generate_registry", "plain-error", ["wi", 1, CPS["unordered"]], ordered=False)

# ------------------------------------------------------------------------------------------ the declaration template
P3 = ("docs/plan.md", "docs/registry.json", "docs/mapping.json")
PATH_SETS = {
    "plain": P3, "alt": ("plans/p.md", "plans/r.json", "plans/m.json"), "same": ("docs/x.md", "docs/x.md", "docs/x.md"),
    "plan-eq-registry": ("docs/a", "docs/a", "docs/m"), "registry-eq-mapping": ("docs/p", "docs/b", "docs/b"), "plan-eq-mapping": ("docs/a", "docs/r", "docs/a"),
    "own-declarations": ("docs/ai-workflow/registry/wi-artifacts.json", "docs/r", "docs/m"),
    "machinery-plan": ("docs/ROADMAP.md", "docs/r", "docs/m"), "machinery-all": ("docs/ai-workflow/WORKFLOW_STATE.json", "docs/ACTIVE_MILESTONE.md", "docs/ai-workflow/WORKFLOW_CONFIG.json"),
    "housekeeping": (".gitignore", "AGENTS.md", "CLAUDE.md"), "housekeeping-2": ("README.md", "docs/PROJECT_BRIEF.md", "docs/TECHNICAL_DECISIONS.md"),
    "plan-protected": ("docs/TECHNICAL_DECISIONS.md", "docs/r", "docs/m"), "plan-protected-2": ("docs/ai-workflow/WORKFLOW_V2_PLAN.md", "docs/ai-workflow/WORKFLOW_V2_AUDIT.md", "docs/m"),
    "plan-protected-registry": ("p", "docs/ai-workflow/registry/workflow-v2-1-core-registry.json", "docs/ai-workflow/requirements/workflow-v2-1-core-mapping.json"),
    "product-build": ("build.gradle.kts", "settings.gradle.kts", "gradle.properties"), "product-docs": ("docs/DOMAIN_GLOSSARY.md", "docs/UX_FLOWS.md", "gradlew"),
    "gradlew-bat": ("gradlew.bat", "r", "m"), "prefix-like": ("scripts/x.py", ".claude/commands/c.md", "app/Main.kt"),
    "other-prefix": ("gradle/w.jar", "config/c.yml", "docs/adr/0001.md"), "shared": (".github/ci.yml", "docs/agent-context/a.md", "docs/improvements/i.md"),
    "workflow-docs": ("docs/ai-workflow/X.md", "docs/ai-workflow/registry/y.json", "docs/milestones/m.md"), "manager": (".workflow-manager/installation.json", "a", "b"),
    "empty-strings": ("", "", ""), "unicode": ("docs/\u00e9.md", "docs/\U0001F600.json", "docs/\u3000.json"), "newline": ("a\nb", "c", "d"),
    "sorted-order": ("z", "a", "m"), "case-order": ("b", "B", "a"), "unicode-order": ("\u00e9", "z", "\U0001F600"), "dot-slash": ("./p", "p", "../p"),
    "ci-yml": (".github/workflows/ci.yml", "r", "m"), "claude-commands": (".claude/commands/", "scripts/", "docs/ai-workflow/dry-run/"),
}
UNHASHABLE = [("list", ["a"]), ("dict", {"a": 1}), ("empty-list", []), ("empty-dict", {}), ("nested", [[1]])]
NONSTR = [("none", None), ("int", 5), ("true", True), ("false", False), ("zero", 0), ("big", 10 ** 30), ("neg", -1)]


def declare(label, wid="wi", paths=P3, kind="process", **extra):
    kwargs = {"work_item_type": kind}
    kwargs.update(extra)
    return add("generate_artifacts_declarations", label, [wid, *paths], kwargs)


for plabel, paths in PATH_SETS.items():
    declare("paths-" + plabel + "-process", paths=paths)
    declare("paths-" + plabel + "-product", paths=paths, kind="product")
for ilabel, wid in IDS:
    declare("id-" + ilabel, wid=wid)
for label, value in [("other", "other"), ("upper", "Process"), ("empty", ""), ("space", "process "), ("none", None), ("int", 5), ("true", True),
                     ("list", ["process"]), ("dict", {"a": 1}), ("empty-list", []), ("zero", 0), ("newline", "process\n"), ("unicode", "pr\u00f6cess")]:
    declare("type-" + label, kind=value)
declare("type-both-invalid-id-first", wid="Bad", kind="x")
declare("type-product", kind="product")
declare("wid-long", wid="a" * 64)
declare("wid-newline-allowed", wid="wi\n")
for label, value in UNHASHABLE:
    for position in range(3):
        paths = list(P3)
        paths[position] = value
        declare(f"unhashable-{label}-at-{position}", paths=paths)
    declare("unhashable-" + label + "-with-bad-type", paths=[value, "r", "m"], kind="x")
    declare("unhashable-" + label + "-with-bad-id", wid="Bad", paths=[value, "r", "m"])
for label, value in NONSTR:
    for position in range(3):
        paths = list(P3)
        paths[position] = value
        declare(f"nonstr-{label}-at-{position}", paths=paths)
    declare("nonstr-" + label + "-all", paths=[value, value, value])
    declare("nonstr-" + label + "-and-unhashable", paths=[value, ["a"], "m"])
add("generate_artifacts_declarations", "kwargs-all", [], {"work_item_id": "wi", "plan_path": "p", "registry_path": "r", "mapping_path": "m", "work_item_type": "product"})
add("generate_artifacts_declarations", "plain-process", ["wi", *P3], {"work_item_type": "process"}, ordered=False)
add("generate_artifacts_declarations", "plain-product", ["wi", *PATH_SETS["product-build"]], {"work_item_type": "product"}, ordered=False)
add("generate_artifacts_declarations", "plain-error", ["Bad", *P3], {"work_item_type": "process"}, ordered=False)
add("generate_artifacts_declarations", "plain-repo-none", ["wi", *P3], {"work_item_type": "process", "repo_root": None}, ordered=False)
# the private implementation-stage half
for plabel, paths in PATH_SETS.items():
    add("_implementation_stage_default", "paths-" + plabel + "-process", ["process", "docs/ai-workflow/registry/wi-artifacts.json", *paths])
    add("_implementation_stage_default", "paths-" + plabel + "-product", ["product", "docs/ai-workflow/registry/wi-artifacts.json", *paths])
for label, own in [("own-eq-plan", "docs/plan.md"), ("own-machinery", "docs/ROADMAP.md"), ("own-product-build", "build.gradle.kts"),
                   ("own-empty", ""), ("own-unicode", "\u00e9"), ("own-prefix", "scripts/")]:
    add("_implementation_stage_default", label + "-process", ["process", own, *P3])
    add("_implementation_stage_default", label + "-product", ["product", own, *P3])
for label, value in [("other", "other"), ("upper", "Process"), ("empty", ""), ("none", None), ("int", 5), ("true", True), ("false", False),
                     ("list", ["process"]), ("dict", {"a": 1}), ("empty-list", []), ("zero", 0), ("unicode", "pr\u00f6cess"), ("long-int", 10 ** 30)]:
    add("_implementation_stage_default", "type-" + label, [value, "own", *P3])
for label, value in UNHASHABLE:
    for position in range(4):
        args = ["process", "own", *P3]
        args[1 + position] = value
        add("_implementation_stage_default", f"unhashable-{label}-at-{position}", args)
    add("_implementation_stage_default", "unhashable-" + label + "-with-bad-type", ["x", value, *P3])
    add("_implementation_stage_default", "unhashable-" + label + "-two", ["process", value, value, *P3[1:]])
for label, value in NONSTR:
    for position in range(4):
        args = ["process", "own", *P3]
        args[1 + position] = value
        add("_implementation_stage_default", f"nonstr-{label}-at-{position}", args)
    add("_implementation_stage_default", "nonstr-" + label + "-and-unhashable", ["process", value, ["a"], "r", "m"])
    add("_implementation_stage_default", "nonstr-" + label + "-all", ["product", value, value, value, value])
add("_implementation_stage_default", "kwargs", [], {"work_item_type": "product", "own_artifacts_path": "o", "plan_path": "p", "registry_path": "r", "mapping_path": "m"})

# ------------------------------------------------------------------------------------------ the declared backlog
MIN = {
    "plan_stage": {"protected_paths": [], "excluded_paths": {}, "excluded_prefixes": {}},
    "implementation_stage": {"protected_paths": {}, "protected_prefixes": {}, "excluded_paths": {}, "excluded_prefixes": {}},
}
GENERATED = json.loads(json.dumps(ws.generate_artifacts_declarations(
    "wi", *P3, work_item_type="process")))
CONFIG_BASE = {"schema_version": 1, "default_workflow_version": "2.2", "supported_versions": ["1", "2.1", "2.2"]}
CFG = "docs/ai-workflow/WORKFLOW_CONFIG.json"


def config(**backlog):
    return json.dumps({**CONFIG_BASE, "backlog": backlog}, indent=2) + "\n"


def decl(**changes):
    """MIN with `stage.key` replaced: decl(plan_stage={"protected_paths": ["docs/backlog.yaml"]})."""
    out = json.loads(json.dumps(MIN))
    for stage, half in changes.items():
        if isinstance(half, dict):
            out[stage].update(half)
        else:
            out[stage] = half
    return out


def classify(label, declarations=MIN, files=None, root=".", **kwargs):
    return add("_classify_declared_backlog", label, [declarations, root], kwargs or None, files=files)


BACKLOGS = {
    "file-only": {"file": "docs/backlog.yaml"},
    "file-and-roadmap": {"file": "docs/backlog.yaml", "roadmap": "docs/PLAN.md"},
    "with-generator": {"file": "docs/backlog.yaml", "generator": ["python3", "x.py"]},
    "all-three": {"file": "b.yaml", "roadmap": "r.md", "generator": ["g"]},
    "root-files": {"file": "backlog.yaml", "roadmap": "ROADMAP.md"},
    "deep-files": {"file": "a/b/c/d.yaml", "roadmap": "a/b/c/e.md"},
    "items-file": {"file": "docs/items/backlog.yaml"},
    "items-roadmap": {"file": "docs/backlog.yaml", "roadmap": "docs/items/roadmap.md"},
    "items-prefix-exact": {"file": "docs/items/", "roadmap": "docs/r.md"},
    "same": {"file": "docs/x", "roadmap": "docs/x"},
    "same-default": {"file": "docs/ROADMAP.md"},
    "no-file": {"roadmap": "docs/r.md"}, "empty-object": {},
    "unknown-key": {"file": "docs/backlog.yaml", "extra": 1}, "unknown-key-sorted": {"file": "f", "zzz": 1, "aaa": 2},
    "file-int": {"file": 5}, "file-none": {"file": None}, "file-list": {"file": ["a"]}, "file-empty": {"file": ""},
    "roadmap-int": {"file": "f", "roadmap": 5}, "roadmap-none": {"file": "f", "roadmap": None}, "roadmap-empty": {"file": "f", "roadmap": ""},
    "generator-empty": {"file": "f", "generator": []}, "generator-none": {"file": "f", "generator": None}, "generator-str": {"file": "f", "generator": "x"},
    "generator-int-member": {"file": "f", "generator": ["a", 1]}, "generator-empty-member": {"file": "f", "generator": ["a", ""]},
    "generator-dict": {"file": "f", "generator": {"a": 1}}, "generator-one": {"file": "f", "generator": ["x"]},
    "abs-file": {"file": "/etc/x"}, "abs-roadmap": {"file": "f", "roadmap": "/r"}, "backslash": {"file": "a\\b"},
    "dotdot": {"file": "a/../b"}, "dot": {"file": "./a"}, "dot-last": {"file": "a/."}, "empty-seg": {"file": "a//b"}, "trailing-slash": {"file": "a/"},
    "leading-slash-only": {"file": "/"}, "dotdot-only": {"file": ".."}, "dot-only": {"file": "."},
    "ctrl-tab": {"file": "a\tb"}, "ctrl-newline": {"file": "a\nb"}, "ctrl-nul": {"file": "a\u0000b"}, "ctrl-del": {"file": "a\u007fb"},
    "ctrl-c1-low": {"file": "a\u0080b"}, "ctrl-c1-high": {"file": "a\u009fb"}, "c1-after": {"file": "a\u00a0b"}, "ctrl-1f": {"file": "a\u001fb"}, "space-ok": {"file": "a b"},
    "git-dir": {"file": ".git/x"}, "git-dir-upper": {"file": ".GIT/x"}, "git-bare": {"file": ".git"}, "git-mixed": {"file": ".Git/c"},
    "git-like": {"file": ".gitignore"}, "git-like-2": {"file": ".github/x"}, "git-deep": {"file": "a/.git/x"},
    "ai-review": {"file": ".ai-review/x"}, "ai-review-upper": {"file": ".AI-REVIEW/x"}, "ai-review-bare": {"file": ".ai-review"}, "ai-review-roadmap": {"file": "f", "roadmap": ".ai-review/r"},
    "ai-review-like": {"file": ".ai-reviews/x"}, "git-kelvin": {"file": ".git\u212a"}, "git-dotless": {"file": ".g\u0131t/x"}, "git-fullwidth": {"file": ".\uff47it/x"},
    "unicode-file": {"file": "docs/\u00e9.yaml", "roadmap": "docs/\u3000.md"},
    "file-with-spaces-roadmap": {"file": "docs/backlog.yaml", "roadmap": "docs/my roadmap.md"},
    "file-vs-roadmap-differ-case": {"file": "docs/A.yaml", "roadmap": "docs/a.yaml"},
    "file-eq-items-page": {"file": "docs/items/x.md"},
    "file-in-item-subdir": {"file": "docs/items/sub/deep.yaml"},
}
for label, backlog in BACKLOGS.items():
    classify("backlog-" + label, files={CFG: config(**backlog)})
for label, backlog in {"file-only": BACKLOGS["file-only"], "all-three": BACKLOGS["all-three"], "items-file": BACKLOGS["items-file"], "generator-empty": BACKLOGS["generator-empty"]}.items():
    classify("generated-" + label, GENERATED, files={CFG: config(**backlog)})
# the config file itself
CONFIG_TEXTS = {
    "empty": "", "whitespace": " \n\t\n", "not-json": "not json", "truncated": '{"backlog": {"file": "f"', "list": "[]", "list-with-backlog": '[{"backlog": {"file": "f"}}]',
    "string": '"backlog"', "null": "null", "int": "5", "true": "true", "no-backlog-key": '{"schema_version": 1}', "backlog-null": '{"backlog": null}',
    "backlog-list": '{"backlog": [{"file": "f"}]}', "backlog-str": '{"backlog": "f"}', "backlog-int": '{"backlog": 1}', "backlog-true": '{"backlog": true}',
    "trailing-comma": '{"backlog": {"file": "f"},}', "bom": "\ufeff" + config(file="f"), "single-quotes": "{'backlog': {'file': 'f'}}", "comment": '{"backlog": {"file": "f"}} // x',
    "trailing-garbage": '{"backlog": {"file": "f"}} x', "two-documents": '{"backlog": {"file": "f"}}{"backlog": {"file": "g"}}',
    "duplicate-last-valid": '{"backlog": {"file": 5}, "backlog": {"file": "docs/b.yaml"}}', "duplicate-last-invalid": '{"backlog": {"file": "docs/b.yaml"}, "backlog": 5}',
    "duplicate-inner-file": '{"backlog": {"file": "a", "file": "docs/b.yaml"}}', "crlf": config(file="docs/b.yaml").replace("\n", "\r\n"), "cr-only": config(file="docs/b.yaml").replace("\n", "\r"),
    "tabs": '{\t"backlog"\t:\t{"file"\t:\t"docs/b.yaml"}}', "escaped-file": '{"backlog": {"file": "docs\\/b\\u002eyaml"}}', "escaped-surrogate-pair": '{"backlog": {"file": "docs/\\ud83d\\ude00.md"}}',
    "extra-top-keys": '{"z": [1, 2, {"q": null}], "backlog": {"file": "docs/b.yaml"}, "a": "x"}', "big-int-elsewhere": '{"n": ' + "9" * 4300 + ', "backlog": {"file": "f"}}',
    "too-big-int": '{"n": ' + "9" * 4301 + ', "backlog": {"file": "f"}}', "negative-zero": '{"n": -0, "backlog": {"file": "f"}}',
    "unknown-literal": '{"n": nul, "backlog": {"file": "f"}}', "deep-ok": '{"n": ' + "[" * 100 + "]" * 100 + ', "backlog": {"file": "f"}}',
    "empty-key": '{"": 1, "backlog": {"file": "f"}}', "backlog-case": '{"Backlog": {"file": "f"}}', "backlog-space": '{" backlog": {"file": "f"}}',
    "unicode-values": '{"\u00e9": "\U0001F600", "backlog": {"file": "f"}}', "invalid-utf8-escape": '{"backlog": {"file": "f\\x"}}', "raw-control": '{"backlog": {"file": "f\x01"}}',
    "raw-newline-in-string": '{"backlog": {"file": "f\n"}}'
}
for label, text in CONFIG_TEXTS.items():
    classify("config-" + label, files={CFG: text})
BYTES_CONFIGS = {"latin1": b'{"n": "\xe9", "backlog": {"file": "f"}}', "invalid-utf8-start": b'\xff{"backlog": {"file": "f"}}', "truncated-utf8": b'{"n": "\xc3", "backlog": {"file": "f"}}',
                 "utf16-le-bom": '{"backlog": {"file": "f"}}'.encode("utf-16"), "utf8-bom-bytes": b'\xef\xbb\xbf{"backlog": {"file": "f"}}', "nul-byte": b'{"backlog": {"file": "f"}}\x00',
                 "overlong": b'{"n": "\xc0\x80", "backlog": {"file": "f"}}', "cesu-surrogate": b'{"n": "\xed\xa0\x80", "backlog": {"file": "f"}}', "nel-newline": b'{"backlog": {"file": "f"}}\xc2\x85'}
for label, data in BYTES_CONFIGS.items():
    classify("config-bytes-" + label, files={CFG: data})
# pins: Python reads the value, the Rust reader refuses it
for label, text, defect in [
    ("float-elsewhere", '{"x": 1.5, "backlog": {"file": "docs/b.yaml"}}', "DIV-FLOAT"),
    ("float-in-other-key-after", '{"backlog": {"file": "docs/b.yaml"}, "x": 0.5}', "DIV-FLOAT"),
    ("float-exponent", '{"n": 1E5, "backlog": {"file": "docs/b.yaml"}}', "DIV-FLOAT"),
    ("float-in-backlog", '{"backlog": {"file": "docs/b.yaml", "extra": 1.5}}', "DIV-FLOAT"),
    ("float-in-generator", '{"backlog": {"file": "docs/b.yaml", "generator": [1.5]}}', "DIV-FLOAT"),
    ("float-nan", '{"n": NaN, "backlog": {"file": "docs/b.yaml"}}', "DIV-FLOAT"),
    ("float-infinity", '{"n": -Infinity, "backlog": {"file": "docs/b.yaml"}}', "DIV-FLOAT"),
    ("float-invalid-backlog", '{"n": 2.5, "backlog": 5}', "DIV-FLOAT"),
    ("float-no-backlog", '{"n": 2.5}', "DIV-FLOAT"),
    ("lone-surrogate-escape", '{"n": "\\ud800", "backlog": {"file": "docs/b.yaml"}}', "DIV-LONE-SURROGATE"),
    ("lone-low-surrogate-escape", '{"n": "\\udc00", "backlog": {"file": "docs/b.yaml"}}', "DIV-LONE-SURROGATE"),
    ("nesting-1001", '{"n": ' + "[" * 1000 + "]" * 1000 + ', "backlog": {"file": "docs/b.yaml"}}', "DIV-NESTING"),
    ("nesting-2000", '{"n": ' + "[" * 2000 + "]" * 2000 + ', "backlog": {"file": "docs/b.yaml"}}', "DIV-NESTING"),
]:
    cid = classify("config-pin-" + label, files={CFG: text})
    CASES[cid]["defect"] = defect
    DEFECTS[cid] = defect
# the file system under the declared paths
ENTRIES = {
    "file-exists": ({"docs/backlog.yaml": "x: 1\n"}, {"file": "docs/backlog.yaml"}),
    "roadmap-exists": ({"docs/ROADMAP.md": "# R\n"}, {"file": "docs/backlog.yaml"}),
    "both-exist": ({"docs/backlog.yaml": "x", "docs/ROADMAP.md": "r"}, {"file": "docs/backlog.yaml"}),
    "dir-exists": ({"docs/backlog.yaml/x": "x"}, {"file": "docs/backlog.yaml"}),
    "file-as-parent": ({"docs/a": "x"}, {"file": "docs/a/backlog.yaml"}),
    "file-as-grandparent": ({"docs/a": "x"}, {"file": "docs/a/b/backlog.yaml"}),
    "parent-missing": ({}, {"file": "nodir/sub/backlog.yaml"}),
    "symlink-file": ({"docs/real.yaml": "x", "docs/backlog.yaml": {"symlink": "real.yaml"}}, {"file": "docs/backlog.yaml"}),
    "symlink-dangling": ({"docs/backlog.yaml": {"symlink": "nowhere.yaml"}}, {"file": "docs/backlog.yaml"}),
    "symlink-dir": ({"real/backlog.yaml": "x", "docs": {"symlink": "real"}}, {"file": "docs/backlog.yaml"}),
    "symlink-dir-missing-child": ({"real/x": "x", "docs": {"symlink": "real"}}, {"file": "docs/backlog.yaml"}),
    "symlink-roadmap": ({"docs/real.md": "x", "docs/ROADMAP.md": {"symlink": "real.md"}}, {"file": "docs/backlog.yaml"}),
    "symlink-roadmap-explicit": ({"docs/real.md": "x", "docs/r.md": {"symlink": "real.md"}}, {"file": "docs/backlog.yaml", "roadmap": "docs/r.md"}),
    "symlink-loop": ({"docs/a": {"symlink": "a"}}, {"file": "docs/a/backlog.yaml"}),
    "symlink-loop-last": ({"docs/backlog.yaml": {"symlink": "backlog.yaml"}}, {"file": "docs/backlog.yaml"}),
    "case-differs-file": ({"docs/Backlog.yaml": "x"}, {"file": "docs/backlog.yaml"}),
    "case-differs-dir": ({"Docs/backlog.yaml": "x"}, {"file": "docs/backlog.yaml"}),
    "case-same-dir": ({"docs/backlog.yaml": "x"}, {"file": "docs/backlog.yaml"}),
    "unicode-file-exists": ({"docs/\u00e9.yaml": "x"}, {"file": "docs/\u00e9.yaml"}),
    "unicode-decomposed-differs": ({"docs/e\u0301.yaml": "x"}, {"file": "docs/\u00e9.yaml"}),
    "items-dir-exists": ({"docs/items/a.md": "x"}, {"file": "docs/backlog.yaml"}),
    "file-is-items-dir": ({"docs/items/a.md": "x"}, {"file": "docs/items"}),
    "root-file": ({"backlog.yaml": "x"}, {"file": "backlog.yaml", "roadmap": "ROADMAP.md"}),
    "config-is-symlink": ({"cfg-real.json": config(file="docs/backlog.yaml")}, None),
}
for label, (files, backlog) in ENTRIES.items():
    tree = dict(files)
    if backlog is not None:
        tree[CFG] = config(**backlog)
    else:
        tree[CFG] = {"symlink": "../../cfg-real.json"}
    classify("fs-" + label, files=tree)
cid = classify("fs-unreadable-config-file", files={CFG: config(file="docs/backlog.yaml")})
CASES[cid]["chmod"] = {CFG: "0o000"}
cid = classify("fs-unreadable-parent-dir", files={CFG: config(file="locked/backlog.yaml"), "locked/x": "x"})
CASES[cid]["chmod"] = {"locked": "0o000"}
cid = classify("fs-unlistable-dir", files={CFG: config(file="locked/backlog.yaml"), "locked/backlog.yaml": "x"})
CASES[cid]["chmod"] = {"locked": "0o111"}
cid = classify("fs-unreadable-root-dir", files={CFG: config(file="docs/backlog.yaml"), "docs/backlog.yaml": "x"})
CASES[cid]["chmod"] = {"docs": "0o311"}
classify("fs-config-is-a-directory", files={CFG + "/x": "x"})
classify("fs-no-docs-dir", files={"other.txt": "x"})
classify("fs-config-dir-missing", files={"docs/x": "x"})
classify("fs-root-subdirectory", files={"sub/" + CFG: config(file="docs/backlog.yaml"), "sub/docs/backlog.yaml": "x"}, root="sub")
classify("fs-root-dot-slash", files={CFG: config(file="docs/backlog.yaml")}, root="./")
classify("fs-root-dotdot-out", files={"inner/x": "x", CFG: config(file="docs/backlog.yaml")}, root="inner/..")
classify("fs-root-missing", files={CFG: config(file="docs/backlog.yaml")}, root="nodir")
classify("fs-root-empty-string", files={CFG: config(file="docs/backlog.yaml")}, root="")
classify("fs-root-is-file", files={CFG: config(file="docs/backlog.yaml"), "afile": "x"}, root="afile")
classify("fs-root-nul", files={CFG: config(file="docs/backlog.yaml")}, root="a\u0000b")
classify("fs-root-trailing-slashes", files={CFG: config(file="docs/backlog.yaml")}, root=".///")
for label, root in [("none", None), ("int", 5), ("true", True), ("list", ["."]), ("dict", {"a": 1}), ("zero", 0)]:
    classify("fs-root-" + label, files={CFG: config(file="docs/backlog.yaml")}, root=root)
# the declarations it classifies
DECLS = {
    "minimal": MIN, "generated": GENERATED, "empty-object": {}, "empty-halves": {"plan_stage": {}, "implementation_stage": {}},
    "plan-protects-file": decl(plan_stage={"protected_paths": ["docs/backlog.yaml"]}),
    "impl-protects-file": decl(implementation_stage={"protected_paths": {"docs/backlog.yaml": "x"}}),
    "impl-protects-roadmap": decl(implementation_stage={"protected_paths": {"docs/ROADMAP.md": "x"}}),
    "plan-protects-roadmap-list": decl(plan_stage={"protected_paths": ["docs/ROADMAP.md"]}),
    "both-protect": decl(plan_stage={"protected_paths": ["docs/backlog.yaml"]}, implementation_stage={"protected_paths": {"docs/backlog.yaml": "x"}}),
    "plan-prefix-protects": decl(plan_stage={"protected_prefixes": ["docs/"]}),
    "impl-prefix-protects": decl(implementation_stage={"protected_prefixes": {"docs/": "x"}}),
    "impl-prefix-exact": decl(implementation_stage={"protected_prefixes": {"docs/backlog.yaml": "x"}}),
    "impl-prefix-items": decl(implementation_stage={"protected_prefixes": {"docs/items/": "x"}}),
    "impl-prefix-items-sub": decl(implementation_stage={"protected_prefixes": {"docs/items/sub/": "x"}}),
    "impl-prefix-items-sub-twice": decl(implementation_stage={"protected_prefixes": ["docs/items/sub/", "docs/items/sub/"]}),
    "impl-prefix-items-and-sub": decl(implementation_stage={"protected_prefixes": ["docs/items/", "docs/items/a/", "docs/items/b/"]}),
    "impl-prefix-root": decl(implementation_stage={"protected_prefixes": {"": "x"}}),
    "impl-prefix-docs-item": decl(implementation_stage={"protected_prefixes": {"docs/item": "x"}}),
    "plan-protects-item-page": decl(plan_stage={"protected_paths": ["docs/items/a.md"]}),
    "impl-protects-item-page": decl(implementation_stage={"protected_paths": {"docs/items/a.md": "x", "docs/items/b.md": "y"}}),
    "plan-protects-item-pages-unsorted": decl(plan_stage={"protected_paths": ["docs/items/b.md", "docs/items/a.md", "docs/items/c.md"]}),
    "impl-protects-items-dir-path": decl(implementation_stage={"protected_paths": {"docs/items/": "x"}}),
    "impl-protects-representative": decl(implementation_stage={"protected_paths": {"docs/items/x.md": "x"}}),
    "plan-protects-representative": decl(plan_stage={"protected_paths": ["docs/items/x.md"]}),
    "both-protect-item-pages": decl(plan_stage={"protected_paths": ["docs/items/p.md"]}, implementation_stage={"protected_paths": {"docs/items/q.md": "x"}}),
    "protects-unrelated": decl(plan_stage={"protected_paths": ["other.md"]}, implementation_stage={"protected_paths": {"other.py": "x"}, "protected_prefixes": {"src/": "x"}}),
    "excluded-already-set": decl(plan_stage={"excluded_paths": {"docs/backlog.yaml": "kept", "docs/ROADMAP.md": "kept2"}, "excluded_prefixes": {"docs/items/": "kept3"}},
                                 implementation_stage={"excluded_paths": {"docs/backlog.yaml": "kept"}, "excluded_prefixes": {"docs/items/": "kept4"}}),
    "excluded-other-keys": decl(plan_stage={"excluded_paths": {"zz": "1", "aa": "2"}, "excluded_prefixes": {"zz/": "1"}}),
    "protected-paths-null": decl(plan_stage={"protected_paths": None}, implementation_stage={"protected_paths": None, "protected_prefixes": None}),
    "protected-paths-empty-dict": decl(plan_stage={"protected_paths": {}}),
    "protected-paths-dict": decl(plan_stage={"protected_paths": {"docs/backlog.yaml": "x"}}),
    "protected-paths-str": decl(plan_stage={"protected_paths": "docs/backlog.yaml"}),
    "protected-paths-str-chars": decl(plan_stage={"protected_paths": "dc"}),
    "protected-paths-int": decl(plan_stage={"protected_paths": 5}),
    "protected-paths-true": decl(plan_stage={"protected_paths": True}),
    "protected-paths-false": decl(plan_stage={"protected_paths": False}),
    "protected-paths-zero": decl(plan_stage={"protected_paths": 0}),
    "protected-paths-unhashable": decl(plan_stage={"protected_paths": [[]]}),
    "protected-paths-int-only": decl(plan_stage={"protected_paths": [1]}),
    "protected-paths-int-only-items": decl(plan_stage={"protected_paths": [1]}, implementation_stage={"protected_paths": {"docs/items/a": 1}}),
    "protected-paths-none-member": decl(plan_stage={"protected_paths": [None]}),
    "protected-paths-two-ints-items": decl(plan_stage={"protected_paths": [2, 1]}),
    "protected-paths-bool-int": decl(plan_stage={"protected_paths": [True, 1]}),
    # no `str`: `sorted` meets the set in CPython's slot order (`None` first), not the list's
    "protected-paths-int-none": decl(plan_stage={"protected_paths": [1, None]}),
    "protected-paths-true-none": decl(plan_stage={"protected_paths": [True, None]}),
    "protected-prefixes-int-member": decl(implementation_stage={"protected_prefixes": [1]}),
    "protected-prefixes-int-after-match": decl(implementation_stage={"protected_prefixes": ["docs/", 1]}),
    "protected-prefixes-int-before-match": decl(implementation_stage={"protected_prefixes": [1, "docs/"]}),
    "protected-prefixes-none-member": decl(implementation_stage={"protected_prefixes": [None]}),
    "protected-prefixes-list-member": decl(implementation_stage={"protected_prefixes": [["a"]]}),
    "protected-prefixes-dict-member": decl(implementation_stage={"protected_prefixes": [{"a": 1}]}),
    "protected-prefixes-no-match-then-int": decl(implementation_stage={"protected_prefixes": ["zzz/", 7]}),
    "protected-prefixes-str": decl(implementation_stage={"protected_prefixes": "docs/"}),
    "protected-prefixes-str-chars": decl(implementation_stage={"protected_prefixes": "dz"}),
    "protected-prefixes-int": decl(implementation_stage={"protected_prefixes": 5}),
    "protected-prefixes-true": decl(implementation_stage={"protected_prefixes": True}),
    "protected-prefixes-empty-str": decl(implementation_stage={"protected_prefixes": ""}),
    "protected-prefixes-empty-prefix-member": decl(implementation_stage={"protected_prefixes": [""]}),
    "protected-prefixes-int-with-items": decl(implementation_stage={"protected_prefixes": [1]}, plan_stage={"protected_paths": []}),
    "protects-all-probed-with-int-prefix": decl(plan_stage={"protected_paths": ["docs/backlog.yaml", "docs/ROADMAP.md", "docs/items/x.md"], "protected_prefixes": [1]}),
    "protects-all-probed-with-str-prefix": decl(plan_stage={"protected_paths": ["docs/backlog.yaml", "docs/ROADMAP.md", "docs/items/x.md"], "protected_prefixes": ["zz/", "docs/items/q/"]}),
    "unhashable-paths-and-int-prefixes": decl(plan_stage={"protected_paths": [[]], "protected_prefixes": 5}),
    "int-paths-and-unhashable-prefixes": decl(plan_stage={"protected_paths": 5, "protected_prefixes": [[]]}),
    "plan-half-null": {"plan_stage": None, "implementation_stage": MIN["implementation_stage"]},
    "plan-half-list": {"plan_stage": [], "implementation_stage": MIN["implementation_stage"]},
    "plan-half-list-truthy": {"plan_stage": ["x"], "implementation_stage": MIN["implementation_stage"]},
    "plan-half-str": {"plan_stage": "", "implementation_stage": MIN["implementation_stage"]},
    "plan-half-str-truthy": {"plan_stage": "x", "implementation_stage": MIN["implementation_stage"]},
    "plan-half-int": {"plan_stage": 0, "implementation_stage": MIN["implementation_stage"]},
    "plan-half-int-truthy": {"plan_stage": 5, "implementation_stage": MIN["implementation_stage"]},
    "plan-half-false": {"plan_stage": False, "implementation_stage": MIN["implementation_stage"]},
    "plan-half-true": {"plan_stage": True, "implementation_stage": MIN["implementation_stage"]},
    "plan-half-missing": {"implementation_stage": MIN["implementation_stage"]},
    "impl-half-missing": {"plan_stage": MIN["plan_stage"]},
    "impl-half-null": {"plan_stage": MIN["plan_stage"], "implementation_stage": None},
    "impl-half-empty-dict": {"plan_stage": MIN["plan_stage"], "implementation_stage": {}},
    "impl-half-empty-list": {"plan_stage": MIN["plan_stage"], "implementation_stage": []},
    "impl-half-empty-str": {"plan_stage": MIN["plan_stage"], "implementation_stage": ""},
    "impl-half-zero": {"plan_stage": MIN["plan_stage"], "implementation_stage": 0},
    "impl-half-false": {"plan_stage": MIN["plan_stage"], "implementation_stage": False},
    "impl-half-list-truthy": {"plan_stage": MIN["plan_stage"], "implementation_stage": [1]},
    "plan-no-excluded-paths": {"plan_stage": {"excluded_prefixes": {}}, "implementation_stage": MIN["implementation_stage"]},
    "plan-no-excluded-prefixes": {"plan_stage": {"excluded_paths": {}}, "implementation_stage": MIN["implementation_stage"]},
    "impl-no-excluded-paths": {"plan_stage": MIN["plan_stage"], "implementation_stage": {"excluded_prefixes": {}}},
    "impl-no-excluded-prefixes": {"plan_stage": MIN["plan_stage"], "implementation_stage": {"excluded_paths": {}}},
    "excluded-paths-list": decl(plan_stage={"excluded_paths": []}),
    "excluded-paths-str": decl(plan_stage={"excluded_paths": "x"}),
    "excluded-paths-null": decl(plan_stage={"excluded_paths": None}),
    "excluded-paths-int": decl(implementation_stage={"excluded_paths": 5}),
    "excluded-paths-true": decl(implementation_stage={"excluded_paths": True}),
    "excluded-prefixes-list": decl(plan_stage={"excluded_prefixes": []}),
    "excluded-prefixes-null": decl(implementation_stage={"excluded_prefixes": None}),
    "excluded-prefixes-str": decl(implementation_stage={"excluded_prefixes": "x"}),
    "excluded-prefixes-int": decl(plan_stage={"excluded_prefixes": 5}),
    "impl-excluded-paths-list": decl(implementation_stage={"excluded_paths": []}),
    "impl-excluded-prefixes-list": decl(implementation_stage={"excluded_prefixes": []}),
    "top-list": [], "top-list-truthy": [MIN], "top-str": "ab", "top-int": 5, "top-null": None, "top-true": True, "top-zero": 0,
    "extra-top-keys": {**MIN, "schema_version": 2, "work_item_id": "wi", "zzz": [1]},
    "key-order": {"implementation_stage": MIN["implementation_stage"], "plan_stage": MIN["plan_stage"], "schema_version": 2},
    "half-key-order": {"plan_stage": {"excluded_prefixes": {"a/": "1"}, "excluded_paths": {"a": "1"}, "protected_paths": []}, "implementation_stage": {"excluded_prefixes": {"b/": "2"}, "excluded_paths": {"b": "2"}}},
    "unicode-existing": decl(plan_stage={"excluded_paths": {"\u00e9": "\U0001F600"}}),
}
for label, declarations in DECLS.items():
    classify("decl-" + label, declarations, files={CFG: config(file="docs/backlog.yaml")})
    classify("decl-" + label + "-undeclared", declarations, files={"other": "x"})
for label, declarations in {"items-protected-roadmap": DECLS["impl-prefix-items-sub"], "both": DECLS["both-protect"], "minimal": MIN}.items():
    for blabel in ("file-and-roadmap", "items-file", "items-roadmap", "root-files"):
        classify(f"decl-{label}-with-{blabel}", declarations, files={CFG: config(**BACKLOGS[blabel])})
# the import of workflow_backlog
for label, declarations in {"minimal": MIN, "generated": GENERATED, "list": []}.items():
    classify("blocked-import-" + label, declarations, files={CFG: config(file="docs/backlog.yaml")}, block_import=True)
    classify("blocked-import-undeclared-" + label, declarations, files={"x": "y"}, block_import=True)
classify("blocked-import-bad-root", MIN, root=None, block_import=True)
classify("blocked-import-false", MIN, files={CFG: config(file="docs/backlog.yaml")}, block_import=False)
classify("blocked-import-null", MIN, files={CFG: config(file="docs/backlog.yaml")}, block_import=None)
add("_classify_declared_backlog", "plain-classified", [MIN, "."], files={CFG: config(file="docs/backlog.yaml")}, ordered=False)
add("_classify_declared_backlog", "plain-unchanged", [MIN, "."], files={"x": "y"}, ordered=False)
for label, declarations in (("str", "ab"), ("empty-str", ""), ("none", None), ("list", [1]), ("int", 5)):
    add("_classify_declared_backlog", "plain-unchanged-" + label, [declarations, "."], files={"x": "y"}, ordered=False)
    add("_classify_declared_backlog", "plain-declared-" + label, [declarations, "."], files={CFG: config(file="docs/backlog.yaml")}, ordered=False)
add("_classify_declared_backlog", "plain-conflict", [DECLS["both-protect"], "."], files={CFG: config(file="docs/backlog.yaml")}, ordered=False)
add("_classify_declared_backlog", "plain-blocked", [MIN, "."], {"block_import": True}, files={CFG: config(file="docs/backlog.yaml")}, ordered=False)
# the template with a repository
for label, backlog in {k: BACKLOGS[k] for k in ("file-only", "file-and-roadmap", "with-generator", "items-file", "items-roadmap", "same", "no-file", "git-dir", "generator-empty", "root-files")}.items():
    for kind in ("process", "product"):
        cid = declare(f"repo-{label}-{kind}", kind=kind, repo_root=".")
        INPUTS[cid] = {CFG: config(**backlog)}
        CASES[cid]["cwd_tree"] = True
for label, files in {"undeclared": {"x": "y"}, "config-not-json": {CFG: "{"}, "empty-tree": {"README": "x"}}.items():
    cid = declare("repo-" + label, repo_root=".")
    INPUTS[cid] = files
    CASES[cid]["cwd_tree"] = True
for label, root in [("none", None), ("int", 5), ("true", True), ("list", ["."]), ("missing-dir", "nodir"), ("empty", "")]:
    cid = declare("repo-root-" + label, repo_root=root)
    INPUTS[cid] = {CFG: config(file="docs/backlog.yaml")}
    CASES[cid]["cwd_tree"] = True
cid = declare("repo-blocked-import", repo_root=".", block_import=True)
INPUTS[cid] = {CFG: config(file="docs/backlog.yaml")}
CASES[cid]["cwd_tree"] = True
cid = declare("repo-blocked-import-bad-id-first", wid="Bad", repo_root=".", block_import=True)
cid = declare("repo-blocked-import-no-root", block_import=True)
cid = declare("repo-blocked-import-root-none", repo_root=None, block_import=True)
for label, paths in (("plan-protected", PATH_SETS["plan-protected"]), ("own-declarations", PATH_SETS["own-declarations"]), ("backlog-paths", ("docs/backlog.yaml", "docs/ROADMAP.md", "docs/items/a.md"))):
    cid = declare("repo-paths-" + label, paths=paths, repo_root=".")
    INPUTS[cid] = {CFG: config(file="docs/backlog.yaml")}
    CASES[cid]["cwd_tree"] = True
cid = declare("repo-plan-path-is-the-backlog", paths=("docs/backlog.yaml", "docs/r.json", "docs/m.json"), repo_root=".")
INPUTS[cid] = {CFG: config(file="docs/backlog.yaml")}
CASES[cid]["cwd_tree"] = True
add("generate_artifacts_declarations", "plain-repo", ["wi", *P3], {"work_item_type": "process", "repo_root": "."}, files={CFG: config(file="docs/backlog.yaml")}, ordered=False)
add("generate_artifacts_declarations", "plain-repo-blocked", ["wi", *P3], {"work_item_type": "process", "repo_root": ".", "block_import": True}, files={CFG: config(file="docs/backlog.yaml")}, ordered=False)
# a float in the config of a repository read through the template: the same pin
cid = declare("repo-config-float-pin", repo_root=".")
INPUTS[cid] = {CFG: '{"n": 1.5, "backlog": {"file": "docs/backlog.yaml"}}'}
CASES[cid].update(cwd_tree=True, defect="DIV-FLOAT")
DEFECTS[cid] = "DIV-FLOAT"
# non-str paths: Python builds a dict with a non-str key (or a set `sorted` refuses in hash order),
# Rust refuses (DIV-NONSTR-KEYS); the cases where an unhashable path is refused first agree
for cid in CASES:
    if "-nonstr-" in cid and "-and-unhashable" not in cid:
        CASES[cid]["defect"] = "DIV-NONSTR-KEYS"
        DEFECTS[cid] = "DIV-NONSTR-KEYS"


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("ps5j-*"):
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
                if path.is_symlink() or path.exists():
                    path.unlink()
                path.symlink_to(content["symlink"])
            elif isinstance(content, bytes):
                path.write_bytes(content)
            else:
                with open(path, "w", encoding="utf-8", newline="") as handle:
                    handle.write(content)
    pathlib.Path(sys.argv[2] if len(sys.argv) > 2 else out / ".ps5j-pins").write_text("\n".join(f"{c} {d}" for c, d in sorted(DEFECTS.items())) + "\n")
    print(len(CASES), "cases,", len(DEFECTS), "pins declared up front")


if __name__ == "__main__":
    main()
