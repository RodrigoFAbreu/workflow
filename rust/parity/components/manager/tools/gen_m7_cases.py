#!/usr/bin/env python3
"""Write the m7-* cases: the report of `compatibility.py`.

    gen_m7_cases.py           write every case.json
    gen_m7_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record` (and `record-rust` for a case
of the defect register). A case's repositories are the steps of `fixtures/m6_world.py`.
`fixtures/m7_blocks.json` holds the `manager` blocks of the published releases, their conformance
lists emptied.
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gen_m6_cases as m6  # noqa: E402

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
BLOCKS = json.loads((COMPONENT / "fixtures/m7_blocks.json").read_text(encoding="utf-8"))
SHIM = "{RUST_TARGET}/workflow-manager-parity-shim"
FOUND = {}

BUILTIN = ["2.3.1", "2.4.0", "2.5.0", "2.5.1", "2.6.0", "2.7.0", "2.8.0", "2.9.0", "2.9.1", "2.9.2",
           "2.10.0", "2.11.0", "2.12.0"]
STATE, CONFIG, POLICY, MILESTONE, RECORD = m6.STATE, m6.CONFIG, m6.POLICY, m6.MILESTONE, m6.RECORD
CLAIMS = m6.CLAIMS


def case(label, op, *args, world=None, tmp=False, defect=None):
    name = f"m7-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "function",
            "function": {"python": f"report_wrappers.{op}", "rust_op": f"compatibility.{op}",
                         "rust_shim": ["{PYTHON}", "{COMPONENT}/fixtures/m7_world.py", "{ORACLE}", SHIM]},
            "args": list(args)}
    if world is not None:
        spec["kwargs"] = {"world": world}
    if tmp:
        spec["normalize"] = [{"name": "tmp-paths", "where": "stdout:re:."}]
    if defect:
        spec["defect"] = defect
    FOUND[name] = spec


# -------------------------------------------------------------- the pieces of a call

def record(version="2.12.0", **more):
    return {"schema_version": 1, "workflow_version": version, "profile": "runtime", "upstream": {"name": "x"},
            "installed_at": "2000-01-01T00:00:00Z", "managed": {}} | more


def move(target, latest="2.12.0", **more):
    """The inputs of one report."""
    return {"target_version": target, "latest_version": latest, "pinned": ["2.3.1", "2.12.0"]} | more


def read(inputs, target="t", options=True):
    return {"facts": {"read": target, "options": options}, "inputs": inputs}


def given(inputs, **facts):
    return {"facts": {"target": "/r", "managed": True, "installation": record(), "options": True} | facts,
            "inputs": inputs}


def item(wid, phase="IMPLEMENTING", governing="2.2", wtype="process", parent=None, entry=None, declarations=None,
         ids=()):
    return {"id": wid, "phase": phase, "governing": governing, "work_item_type": wtype, "parent": parent,
            "entry": entry if entry is not None else {}, "declarations": declarations, "registry_ids": list(ids)}


def stages(plan=None, implementation=None):
    return {"plan_stage": plan, "implementation_stage": implementation}


def entry(phase="IMPLEMENTING", governing="2.2", wtype="process", **more):
    return m6.item(phase, governing, wtype, **more)


def managed(items=None, *extra, version="2.12.0", target="t", config="2.2", rec=None, **more):
    steps = [["json", f"{target}/{RECORD}", rec or record(version)], ["json", f"{target}/{STATE}", m6.state(items, **more)],
             ["write", f"{target}/{MILESTONE}", "milestone\n"]]
    if config is not None:
        steps.append(["json", f"{target}/{CONFIG}", {"default_workflow_version": config}])
    return [*steps, *extra, ["repo", target]]


def artifacts(wid, plan=None, implementation=None, target="t"):
    data = {}
    if plan is not None:
        data["plan_stage"] = plan
    if implementation is not None:
        data["implementation_stage"] = implementation
    return ["json", f"{target}/{m6.ARTIFACTS.format(wid)}", data]


WRITES = ["scripts/workflow_state.py", "scripts/workflow_fingerprint.py", ".claude/commands/plan.md",
          "docs/ai-workflow/REVIEW_PROTOCOL.md", ".workflow-manager/installation.json", "CLAUDE.md", ".gitignore"]
PLAN = {"protected_paths": ["docs/ai-workflow/REVIEW_PROTOCOL.md"], "excluded_prefixes": ["scripts/"],
        "excluded_paths": {"CLAUDE.md": "r"}}
IMPL = {"protected_prefixes": ["scripts/"], "excluded_paths": [".gitignore"], "excluded_prefixes": [".claude/"]}

#: Everything a downgrade can meet, one of each.
SIGNALS = {
    "a": entry("AMENDING_PLAN", feedback_layout="scoped", checkpoints={"CP1": {"status": "NEEDS_REVALIDATION"},
                                                                       "CP2B": {}},
               plan_review_binding={"x": 1}, gate_evidence=[1], reopenings=[{"basis": "POLICY_SATISFIED"}]),
    "b": entry("AWAITING_LOCAL_IMPLEMENTATION_REVIEW", implementation_review_stages=[{"verdict_sha256": "s"}],
               plan_approval={"status": "SUPERSEDED"}, amendment_history=[{"n": 1}],
               resolved_review_content_id="r", consumed_plan_review_content_ids=["c"],
               acceptance_satisfaction={"run_ref": "u", "reviewer_model": "m"}, gate_policy_adoption=True,
               gate_policy_floor=0),
    "c": entry("AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW", "2.1", "product"),
    "done": entry("MILESTONE_COMPLETE", "1", None),
}


def every_signal(version="2.12.0"):
    registry = {"checkpoints": [{"id": "CP3C"}, {"id": "CP4"}]}
    return managed(SIGNALS, ["mkdir", "t/.ai-review/a/plan-inputs"],
                   ["json", f"t/{m6.REGISTRY.format('a')}", registry], ["repo", "t", "one"],
                   ["write", f"t/.git/{CLAIMS}/a.amendment.json", "{}"],
                   ["git", "t", "commit", "-q", "--allow-empty", "-m", "x\n\nWorkflow-Activation: 2.2"],
                   ["git", "t", "commit", "-q", "--allow-empty", "-m", "y\n\nWorkflow-Legacy-Retirement: done"],
                   version=version, active_work_item_id="a")


# -------------------------------------------------------------- the cases

def tables():
    case("tables", "tables")


def repositories():
    def several(label, world, *calls, **more):
        case(f"report-{label}", "report", list(calls), world=world, **more)

    clean = managed({"a": entry("MILESTONE_COMPLETE")}, artifacts("a", {}, {}))
    several("clean", clean, read(move("2.12.0")), read(move(None, None, pinned=[])), read(move("2.12.0"), options=False),
            read(move("2.11.0")), read(move("", "")))
    several("empty-items", managed({}, config=None), read(move("2.12.0")),
            read(move("2.12.0", installed_resolved=False)))
    several("every-signal", every_signal(), *[read(move(v)) for v in ["2.12.0", *BUILTIN[:6]]],
            read(move("2.3.1", writes=WRITES, installed_resolved=False)))
    several("every-signal-old", every_signal("2.5.0"), *[read(move(v)) for v in BUILTIN[1:]],
            read(move("2.4.0", writes=WRITES)))
    hazard = {"p": entry(), "q": entry("PLANNING", wtype="product"), "r": entry("IMPLEMENTING"),
              "s": entry("WEIRD", "2.1"), "t": entry("IMPLEMENTING", wtype="product"), "Bad Id": entry(),
              "u": entry("AWAITING_PLAN_APPROVAL")}
    world = managed(hazard, artifacts("p", PLAN, IMPL), artifacts("q", PLAN), artifacts("s", {}, {}),
                    artifacts("t", PLAN, IMPL), version="2.5.1")
    several("hazard", world, *[read(move(v, writes=WRITES, removals=["scripts/gone.py"]))
                               for v in ("2.5.1", "2.6.0", "2.4.0", "2.12.0")],
            read(move(None, writes=WRITES)), read(move("2.12.0")))
    several("hazard-merge-only", managed({"p": entry()}, artifacts("p", {"excluded_paths": ["CLAUDE.md"]},
                                                                   {"protected_paths": ["CLAUDE.md"]})),
            read(move("2.12.0", writes=["CLAUDE.md"])), read(move("2.12.0", writes=[".gitignore"])))
    several("hazard-first-five", managed({"p": entry(), "r": entry()}, artifacts("p", {}, {"protected_prefixes": ["d/"]})),
            read(move("2.12.0", writes=[f"d/{n}" for n in range(8)] + [f"scripts/{n}" for n in range(5)])))
    legacy = {"act": entry("LEGACY_READY"), "kid": entry("IMPLEMENTING", parent_work_item_id="par"),
              "par": entry("LEGACY_READY"), "old": entry("LEGACY_READY"), "one": entry("IMPLEMENTING", "1"),
              "x": entry("MILESTONE_COMPLETE", "1")}
    several("legacy", managed(legacy, active_work_item_id="act", version="2.8.0"),
            *[read(move(v)) for v in ("2.8.0", "2.9.0", "2.12.0")], read(move(None)))
    for version in ("2.9.2", "2.10.0", "2.11.0"):
        several(f"default-21-{version}", managed({}, config="2.1", version=version),
                *[read(move(v)) for v in ("2.9.2", "2.10.0", "2.12.0")], read(move(None)))
    gated = {"a": entry("PLANNING", "1"), "b": entry("PLANNING", "2.1"), "c": entry("PLANNING", "2.2"),
             "d": entry("MILESTONE_COMPLETE")}
    for label, extra in (("no-policy", []), ("policy", [["json", f"t/{POLICY}", {}]])):
        several(f"gates-{label}", managed(gated, *extra, version="2.7.0"),
                *[read(move(v)) for v in ("2.7.0", "2.8.0", "2.12.0", "2.6.0")])
    several("dirty", [*managed({}, version="2.5.0"), ["write", "t/new", "x"]],
            read(move("2.6.0")), read(move("2.6.0", target_arg="-t x")))
    several("worktrees", managed({}, ["repo", "t", "one"], ["git", "t", "worktree", "add", "-q", "../other"],
                                 version="2.5.1"),
            *[read(move(v)) for v in ("2.5.1", "2.6.0", "2.5.0", "2.12.0")])
    several("no-head", [["json", f"t/{RECORD}", record()], ["json", f"t/{STATE}", m6.state()],
                        ["repo", "t", "empty"]], read(move("2.12.0")))
    several("partial-clone", managed({"a": entry()}, ["repo", "t"], ["git", "t", "config", "remote.o.promisor", "true"]),
            read(move("2.12.0", writes=WRITES)), read(move("2.4.0")))
    several("not-a-repository", [["json", f"t/{RECORD}", record()], ["json", f"t/{STATE}", m6.state()]],
            read(move("2.12.0")))
    several("filter", managed({}, ["write", "t/.gitattributes", "* filter=x\n"],
                              ["repo", "t"], ["git", "t", "config", "filter.x.clean", "cat"]),
            read(move("2.12.0")))
    several("spaced-target", managed({}, target="a b"), read(move("2.12.0"), "a b"),
            read(move("2.3.1", target_arg="./a b/"), "a b"))
    several("spaced-target-unresolved", managed({}, target="a b"),
            read(move("2.12.0", installed_resolved=False), "a b"))
    weird = "a b;$(x)'&*"
    several("quoted-target", managed({"a": entry("LEGACY_READY")}, target=weird), read(move("2.12.0"), weird),
            read(move("2.3.1"), weird))
    several("hyphen-target", managed({"a": entry()}, target="-t", version="2.4.0"),
            read(move("2.5.0"), "-t"))
    several("latin1-target", managed({}, target="b:t\u00ff"), read(move("2.12.0"), "b:t\u00ff"),
            read(move("2.3.1"), "b:t\u00ff"))


def damaged():
    def several(label, world, *calls):
        case(f"damaged-{label}", "report", list(calls), world=world)

    refusals = [{"kind": "drift", "message": "drift:\n  modified: a"},
                {"kind": "collision", "message": "in the way", "details": ["x"]},
                {"kind": "collision", "message": "in the way", "details": ["a directory is in the way"]},
                {"kind": "collision", "message": "in the way", "details": ["it is a file, not a directory"]},
                {"kind": "install", "message": "no"}, {"kind": "other", "message": "no"}]
    base = [read(move("2.12.0", writes=WRITES, refusal=r)) for r in refusals] + [
        read(move("2.4.0", writes=WRITES, refusal=refusals[0])), read(move("2.12.0", "2.13.0", refusal=refusals[1])),
        read(move("2.12.0", writes=WRITES, installed_resolved=False)), read(move(None))]
    several("nothing", managed({"a": entry()}, artifacts("a", {}, {})), *base)

    def state(data, *extra):
        return managed({}, ["write", f"t/{STATE}", data], *extra)

    several("state-not-json", state("{"), *base)
    several("state-list", state("[]"), *base[:3])
    several("state-schema", state('{"schema_version": 2}'), *base[:3])
    several("state-no-items", state('{"schema_version": 1, "work_items": 3}'), *base[:3])
    several("state-missing", managed({}, ["rm", f"t/{STATE}"]), *base)
    several("all-templates-missing", managed({}, ["rm", f"t/{STATE}"], ["rm", f"t/{MILESTONE}"], config=None), *base[:4])
    several("template-removed-after-commit",
            managed({}, ["repo", "t"], ["rm", f"t/{CONFIG}"], ["rm", f"t/{MILESTONE}"]), *base[:4])
    several("config-bad", managed({}, ["write", f"t/{CONFIG}", "nope"], ["write", f"t/{CONFIG}.bak", "x"],
                                  ["write", f"t/{CONFIG}.bak.1", "x"]), *base[:4])
    several("config-list", managed({}, ["write", f"t/{CONFIG}", "[]"]), *base[:2])
    several("config-default-int", managed({}, ["json", f"t/{CONFIG}", {"default_workflow_version": 2}]), *base[:2])
    several("config-unreadable", [*managed({}), ["chmod", f"t/{CONFIG}", "000"]], *base[:3])
    several("config-directory", managed({}, ["mkdir", f"t/{CONFIG}"], config=None), *base[:3])
    several("items-bad", managed({"a": 3, "b": {"phase": 1}, "c": entry(governing="3"), "d": entry("ODD"),
                                  "e": entry(wtype=2, parent_work_item_id=[]), "F/..": entry(), "g\nh": entry(),
                                  "i:j": entry("LEGACY_READY")}), *base[:3])
    several("registry-bad", managed({"a": entry(), "b": entry()},
                                    ["write", f"t/{m6.REGISTRY.format('a')}", "{"],
                                    ["json", f"t/{m6.MAPPING.format('a')}", []],
                                    ["json", f"t/{m6.REGISTRY.format('b')}", {"checkpoints": [1]}],
                                    ["write", f"t/{m6.ARTIFACTS.format('a')}", "]"]), *base[:4])
    several("declarations-missing", managed({"a": entry(), "b": entry("LEGACY_READY"), "c": entry("PLANNING", "1")},
                                            artifacts("a")), *base[:3], read(move(None, writes=WRITES)))
    several("record-unreadable", managed({}, ["write", f"t/{RECORD}", "{"]), *base)
    several("record-newer", managed({}, ["json", f"t/{RECORD}", {"schema_version": 2}]), *base[:4])
    several("record-null-release", managed({}, rec=record(None, profile=None, installed_at=None)),
            *base, read(move("2.12.0", "2.12.0")))
    odd = record("latest", profile=["a", {"b": None}], installed_at=5, updated_at="F", source={"kind": "local"})
    several("record-odd-values", managed({}, ["write", f"t/{RECORD}", json.dumps(odd).replace('"F"', "5.0")]),
            *base[:2], read(move("2.12.0")))
    for label, source, stamps in (
            ("package", {"kind": "package", "archive": "a.tar.gz", "trust": "pinned"}, {"updated_at": "2001"}),
            ("discovered", {"kind": "package", "archive": None, "trust": "discovered", "from": "d"}, {}),
            ("package-bare", {"kind": "package"}, {"updated_at": "2000-01-01T00:00:00Z"}),
            ("other-kind", {"kind": 3}, {"installed_at": "", "updated_at": False}),
            ("empty", {}, {"installed_at": 0, "updated_at": [0]})):
        several(f"source-{label}", managed({}, rec=record(source=source, **stamps)), read(move("2.12.0")))
    several("unmanaged-plain", m6.plain(), *base)
    several("unmanaged-with-data", [["json", f"t/{STATE}", m6.state({"a": entry()})], ["repo", "t"]], *base)
    several("bare-manager-folder", [["mkdir", f"t/{RECORD}"], ["repo", "t", "empty"]], *base[:4])
    several("history-only", [["json", f"t/{STATE}", m6.state()], ["repo", "t"], ["rm", f"t/{STATE}"],
                             ["mkdir", f"t/{RECORD}"]], *base[:4])
    several("unborn", [["mkdir", "t/.workflow-manager"], ["repo", "t", "empty"]], *base[:2])


def facts_edges():
    """Given facts: every release at both ends of a move, over states that set every signal off."""
    items = [item("a", "AMENDING_PLAN", ids=["CP2B", "CP3"], entry={"feedback_layout": "scoped"}),
             item("b", "AWAITING_LOCAL_IMPLEMENTATION_REVIEW", "2.1", entry={"amendment_history": [1]}, ids=["CP1A"],
                  declarations=stages(PLAN, IMPL)),
             item("c", "LEGACY_READY", "1", None, declarations=stages({}, None))]
    state = {"schema_version": 1, "work_items": {"a": SIGNALS["a"], "b": SIGNALS["b"], "": {"": {"reopenings": 1}}},
             "gate_evidence": [], "run_ref": "", "gate_policy_floor": {}, "gate_policy_adoption": None}
    facts = {"items": items, "state": state, "plan_inputs_dirs": [".ai-review/a/plan-inputs"],
             "amendment_witnesses": ["a.amendment.json"], "retirement_trailer": True, "activation_trailer": True,
             "config_default": "2.2", "worktree_count": 2, "dirty": True}
    for index, installed in enumerate(BUILTIN):
        calls = [given(move(target, writes=WRITES), installation=record(installed), **facts) for target in BUILTIN
                 if target == installed or abs(BUILTIN.index(target) - index) in (1, 2) or target in ("2.3.1", "2.12.0")]
        case(f"edges-{installed}", "report", calls)
    quiet = {"config_default": "2.1", "dirty": False, "worktree_count": 1, "retirement_trailer": False,
             "activation_trailer": None, "amendment_witnesses": None}
    case("edges-quiet", "report", [given(move(t, writes=WRITES), installation=record(i), **quiet)
                                   for i, t in (("2.3.1", "2.12.0"), ("2.12.0", "2.3.1"), ("2.5.0", "2.6.0"))])
    values = [{"gate_policy_floor": 0, "reopenings": False, "gate_evidence": " ", "run_ref": [None],
               "reviewer_model": {"a": ""}},
              [[{"status": "SUPERSEDED", "basis": ["POLICY_SATISFIED"]}]], {"status": True, "basis": "policy_satisfied"}]
    case("edges-values", "report", [given(move("2.3.1"), state=value) for value in values])
    case("edges-problems", "report", [given(move("2.4.0", writes=WRITES, refusal=None), holds_data=holds, problems=[
        "the repository is not managed (no installation record)", f"{STATE} has schema_version 9",
        f"{STATE} cannot be read", "docs/ACTIVE_MILESTONE.md and docs/ai-workflow/registry/x.json.json.bak",
        "docs/ai-workflow/registry/.json docs/ai-workflow/requirements/a b.json", "not a Git repository",
        "`git status` failed", "partial-clone detection failed", "this is a partial clone", "a configured Git x",
        "the amendment witnesses cannot be listed", "schema_version alone", "something else", ""],
        installation_error="the record is bad", items=[item("é" * 3, "PLANNING", declarations=None)],
        missing_templates=missing) for holds, missing in ((False, []), (True, []), (True, [MILESTONE]))])
    case("edges-empty-problem", "report", [given(move("2.12.0"), holds_data=True, problems=problems) for problems in (
        [""], ["the repository is not managed (no installation record)"],
        ["This report is not a clean bill of health."])])
    odd = ["", "x", "2.12", "02.12.0", "2.12.0.1", None]
    for label, target in enumerate(odd):
        case(f"edges-target-{label}", "report", [
            given(move(target), items=[item("a", "LEGACY_READY", "1")], config_default=default)
            for default in (None, "2.1")] + [given(move(target))])
    case("edges-width", "report", [given(move("2.12.0"), active_work_item_id="a-much-longer-id", items=[
        item("a-much-longer-id", "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW", wtype=""),
        item("é", "X", wtype="a-longer-type"), item("z", "PLANNING", wtype=None)])])


def key(version):
    return tuple(map(int, version.split(".")))


def published():
    """The `manager` blocks of the published releases, above the built-in data."""
    versions = list(BLOCKS)

    def between(a, b):
        """The metadata as `coverage` gathers it: the releases that the move crosses."""
        low, high = sorted((key(a), key(b)))
        wanted = [v for v in versions if low < key(v) <= high or a == b == v]
        return {"versions": wanted, "blocks": {v: BLOCKS[v] for v in wanted}, "listed": versions, "listing": "read"}

    state = {"schema_version": 1, "work_items": {"a": SIGNALS["a"], "b": SIGNALS["b"]},
             "optional_findings": {"x": 1}, "review_round_counts": {"plan": 1}}
    facts = {"state": state, "items": [item("a", "AMENDING_PLAN"), item("b", declarations=stages({}, {}))],
             "config_default": "2.2"}
    used = [v for v in versions if BLOCKS[v]["downgrade_boundary"]["posture"] or BLOCKS[v]["new_work_only"]]
    for label, pairs in (
            ("whole-up", [("2.12.0", versions[-1]), ("2.3.1", versions[-1])]),
            ("whole-down", [(versions[-1], "2.3.1"), (versions[-1], "2.12.0"), ("2.14.0", "2.13.0"),
                            ("2.15.0", "2.14.0")]),
            ("adjacent", [(a, b) for a, b in zip(used, used[1:])][:8]),
            ("adjacent-down", [(b, a) for a, b in zip(used, used[1:])][:8]),
            ("same", [(versions[0], versions[0]), (versions[-1], versions[-1])])):
        calls = [given(move(t, versions[-1], metadata=between(i, t)), installation=record(i), **facts)
                 for i, t in pairs]
        case(f"published-{label}", "report", calls)


def blocks():
    """Damaged, partial and unknown metadata."""
    def block(**more):
        return {"schema_version": 1} | more

    def signal(name, **detect):
        return {"name": name, "label": f"label of {name}", "detect": detect}

    full = block(downgrade_boundary={"posture": "P\nsecond", "undetectable": "", "signals": [
        signal("key", kind="state-key", key="k"), signal("value", kind="state-value", key="k", value=1),
        signal("true", kind="state-value", key="k", value=True), signal("null", kind="state-value", key="k", value=None),
        signal("text", kind="state-value", key="k", value="1"), signal("governing", kind="item-governing", value="2.2"),
        signal("phase", kind="item-phase", phases=["PLANNING", "ODD"]),
        signal("field", kind="item-field", key="f", value=1), signal("field-null", kind="item-field", key="f", value=None),
        signal("field-bool", kind="item-field", key="f", value=False),
    ]}, new_work_only=["one", "two"], gate_default_change="élan changes", conformance={
        "suites": {}, "portability_exceptions": []}, unknown_key={"x": 1})
    shapes = {
        "3.0.0": full, "3.1.0": None, "3.2.0": block(), "3.3.0": block(new_work_only=[]),
        "3.4.0": block(downgrade_boundary={"posture": "only a posture", "undetectable": "a hazard"},
                       gate_default_change=""),
        "3.5.0": block(gate_default_change="gates again"),
    }
    state = {"schema_version": 1, "work_items": {}, "k": 1, "a": [{"k": True}, {"k": None}, {"k": "1"}, {"k": m6.number("1.5")}]}
    items = [item("a", "PLANNING", entry={"f": 1}), item("b", "ODD", "2.1", entry={"f": True}),
             item("c", entry={"f": None}), item("d", entry={"f": False}), item("e", entry={})]
    every = {"versions": list(shapes), "blocks": shapes}
    partial = {"versions": [*shapes, "3.6.0"], "blocks": shapes | {}, "unreadable": {"3.6.0": "timed out"},
               "catalog_incomplete": "the listing may be truncated", "listing": "truncated"}
    pairs = [("2.12.0", "3.6.0"), ("3.6.0", "2.12.0"), ("3.0.0", "3.0.0"), ("3.1.0", "3.1.0"), ("3.6.0", "3.6.0"),
             ("2.9.0", "3.5.0"), ("3.5.0", "2.3.1"), ("3.0.0", "3.4.0"), ("2.7.0", "2.8.0"), ("4.0.0", "3.0.0"),
             ("2.3.1", "2.12.0")]
    for label, metadata in (("every", every), ("partial", partial),
                            ("catalog", {"catalog_incomplete": "offline", "listing": "failed"}),
                            ("catalog-empty", {"catalog_incomplete": ""}),
                            ("versions-only", {"versions": ["2.13.0", "2.3.1", "2.13.0"]}),
                            ("bad-version", {"versions": ["x"]}),
                            ("built-in-ignored", {"versions": ["2.12.0"], "blocks": {"2.12.0": full}})):
        calls = [given(move(t, "3.6.0", metadata=metadata, latest_note="note"), installation=record(i), state=state,
                       items=items, holds_data=True) for i, t in pairs]
        case(f"blocks-{label}", "report", calls)


def releases():
    listed = ["3.0.0", "3.10.0", "3.2.0"]
    blocks = {"3.0.0": None, "3.2.0": {"schema_version": 1}}
    calls = []
    for listing in ("not-listed", "failed", "truncated", "no-listing", "read", "other"):
        calls.append({"metadata": {"listed": listed, "blocks": blocks, "listing": listing,
                                   "unreadable": {"3.10.0": "no"}}, "known": ["2.12.0", "junk", ""]})
    for needs in ({}, {"3.2.0": "newer"}, {"3.2.0": "malformed"}, {"3.2.0": "unreadable"}, {"3.2.0": "1.30.0"},
                  {"3.0.0": "newer", "3.2.0": "1.0", "2.12.0": "malformed"}, {"3.10.0": "newer"},
                  {"9.0.0": "1.0", "3.2.0": "unreadable"}):
        for known in (["9.0.0", "2.12.0"], ["3.2.0"], []):
            calls.append({"metadata": {"listed": listed, "blocks": blocks}, "known": known, "needs": needs})
            calls.append({"metadata": {"listed": [*listed, "3.11.0"], "blocks": blocks}, "known": known,
                          "needs": needs})
    calls += [{"known": []}, {"known": ["2.5", "2.5.0", "10.0.0", "9.0.0"]}, {"metadata": {"listed": ["x"]}},
              {"metadata": {"listed": ["x"], "blocks": {"x": None}}},
              {"metadata": {"listed": ["3.02.0", "3.2.0", "1.0"]}}, {"metadata": {"listed": ["3.2.0", "3.02.0"]}}]
    case("releases-latest", "releases", calls)
    versions = [None, "", "x", "1.0.0", "2.3.1", "2.6.0", "2.12.0", "3.0.0"]
    calls = [{"installed": i, "target": t, "version": v, "metadata": {"versions": ["3.0.0", "3.1.0"],
              "catalog_incomplete": "c", "unreadable": {"3.1.0": "u"}}}
             for i in versions for t in versions for v in ("2.6.0", "3.0.0")]
    case("releases-ranges", "releases", calls)
    case("releases-comparable", "releases", [{"version": v} for v in (
        "", ".", "1", "1.", ".1", "1..2", "1.2\n", "\u0661.2", "1.\u00b2", "v1", " 1", "1-2", "2.13.0")])


def helpers():
    nested = {"status": "A", "a": {"": {"status": "A"}, "status": ["A"]}, "l": [[{"status": 1}], {"status": True}],
              "": {"status": ""}, "e": {"status": []}, "f": {"status": {}}, "n": {"status": None},
              "z": {"status": 0}, "b": {"status": False}}
    for label, value in (("text", "A"), ("one", 1), ("true", True), ("null", None), ("empty", "")):
        case(f"anywhere-{label}", "anywhere", nested, "status", value)
    for label, value in (("list", [1, [2, {"k": "v"}]]), ("scalar", "x"), ("nothing", None)):
        case(f"anywhere-{label}", "anywhere", value, "k", "v")

    def finding(title, detail="", fid="incomplete-inspection", severity="warning"):
        return {"severity": severity, "id": fid, "title": title, "detail": detail}

    named = [finding("docs/ai-workflow/registry/w-registry.json", "docs/ai-workflow/requirements/w-mapping.json"),
             finding("t", "docs/ai-workflow/WORKFLOW_STATE.json docs/ai-workflow/WORKFLOW_STATE.json "
                          "docs/ai-workflow/registry/a-b_c.1.jsonx.json and docs/ai-workflow/registry/é.json"),
             finding("t", "docs/ai-workflow/WORKFLOW_CONFIG.json", "other")]
    world = managed({"a": entry()}, ["write", f"t/{m6.REGISTRY.format('w')}", "x"],
                    ["mkdir", f"t/{m6.MAPPING.format('w')}"], ["write", f"t/{STATE}.bak", "x"],
                    ["symlink", "none", f"t/{STATE}.bak.1"])
    world.append(["chmod", f"t/{MILESTONE}", "000"])
    case("data-files", "data", "t", [MILESTONE, CONFIG, "docs/none"], named, world=world)
    withheld = [[], [finding("the inspection could not be completed", "\n\nThis report is not a clean bill of health.")],
                [finding("the inspection could not be completed", "x")],
                [finding("the inspection could not be completed", "x", "other")],
                [finding("declarations could not be fully read")], [finding("a release carries no compatibility data")],
                [finding("the installation record could not be read", "x")],
                [finding("the repository is not managed (no installation record)", "x")],
                [finding("the releases in the range could not be enumerated", "x")]]
    for index, findings in enumerate(withheld):
        case(f"data-withheld-{index}", "data", "t", [], findings, world=managed({}))
    case("data-no-data", "data", "t", [MILESTONE], withheld[2], world=m6.plain())
    # The port refuses a document nested past 1000 (DIV-NESTING): the findings then fail closed.
    deep = '{"schema_version": 1, "work_items": {}, "deep": ' + "[" * 1001 + "]" * 1001 + "}"
    case("data-computed-fails", "data", "t", [], [], world=managed({}, ["write", f"t/{STATE}", deep]),
         defect="DIV-NESTING")


def deep_state():
    for depth in (500, 900, 999):
        deep = ('{"schema_version": 1, "work_items": {}, "deep": ' + '[{"a": ' * (depth // 2)
                + '{"reopenings": 1}' + "}]" * (depth // 2) + "}")
        case(f"deep-state-{depth}", "report", [read(move("2.3.1", options=False))],
             world=managed({}, ["write", f"t/{STATE}", deep]),
             defect="DIV-REPORT-RECURSION" if depth == 999 else None)


def generate():
    if not FOUND:
        for group in (tables, repositories, damaged, facts_edges, published, blocks, releases, helpers, deep_state):
            group()
    return {name: json.dumps(spec, indent=1) + "\n" for name, spec in FOUND.items()}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    wanted = generate()
    stale = [p.parent.name for p in CASES.glob("m7-*/case.json") if p.parent.name not in wanted]
    for name, text in wanted.items():
        path = CASES / name / "case.json"
        if not path.is_file() or path.read_text(encoding="utf-8") != text:
            stale.append(name)
            if not args.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
    if args.check and stale:
        print(f"stale: {' '.join(sorted(stale))}; run tools/gen_m7_cases.py", file=sys.stderr)
        return 1
    print(f"{len(wanted)} m7 cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
