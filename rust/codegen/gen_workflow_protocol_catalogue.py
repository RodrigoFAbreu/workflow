#!/usr/bin/env python3
"""Generate the Rust catalogue tables of workflow_protocol.py (port slice P1).

The constants of slice P0 (`gen_workflow_protocol_tables.py`) are literals the AST evaluator reads
without running anything. The tables here are built by calls and comprehensions (`_action_spec`,
`_c`, `_edge`, `Row`, `sorted`), so this generator IMPORTS the installed module and reads the
values it computed: `ACTIONS`, `EXTERNAL_RESULT_KINDS`, `ACTION_IDS`, `EDGES`, `CONDITION_CALLS`,
the metadata of `CATALOGUE` (never the row predicates: they are code, ported by hand in the
`next-action` slices), `ROW_IDS`, `AUTOMATIC_ACTION_IDS`, `AUTOMATIC_EMISSIONS`, the names of
`OPERATIONS` and `ARTIFACT_KINDS` (the functions behind them are other slices') and the class
names of `_NOT_APPLICABLE_INGEST_REFUSALS`. It writes `protocol_catalogue.rs` for `workflow-core`.

  gen_workflow_protocol_catalogue.py --write    rewrite the file
  gen_workflow_protocol_catalogue.py --print    print it
  gen_workflow_protocol_catalogue.py --verify   check the live module against the model and the
                                                committed file against the live module
  gen_workflow_protocol_catalogue.py --json     the live tables as JSON, read straight from the
                                                module objects (a path independent of the
                                                emitter), for the Rust test that compares the
                                                compiled tables with it

Which tables are live-imported and which are literals: the literals (`DISPOSITIONS`, the phase
groups, `_V1`, ...) are emitted by `gen_workflow_protocol_tables.py`; everything built by calls is
emitted here. A row's remedy commands are either a tuple (emitted as it is) or a lambda
(`Remedy::Callable`): the lambda is code, written by hand in `protocol_lookup.rs`, and this
generator evaluates it for every pair the row covers (`remedy_by_pair`) so the Rust test and
`--verify` can hold the hand-written copy to the real one.

A Rust test regenerates the file with `--print` and compares it with the committed one. Python
standard library only. Reads the installed `scripts/` (rust/parity/README.md, "Which Python tree").
"""
import ast
import hashlib
import importlib
import importlib.util
import inspect
import json
import pathlib
import string
import sys

HERE = pathlib.Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("gen_workflow_protocol_tables", HERE / "gen_workflow_protocol_tables.py")
c = importlib.util.module_from_spec(_spec)
sys.modules["gen_workflow_protocol_tables"] = c
_spec.loader.exec_module(c)
g = c.g

OUT = g.OUT / "protocol_catalogue.rs"
SCRIPTS = g.REPO / "scripts"

#: The constants this generator emits; `gen_workflow_protocol_tables.CATALOGUE_GENERATED` lists the
#: same names for the header of the constants file (`--verify` holds the two lists equal).
EMITS = {
    "ACTIONS": "ACTIONS", "EXTERNAL_RESULT_KINDS": "EXTERNAL_RESULT_KINDS", "ACTION_IDS": "ACTION_IDS",
    "EDGES": "EDGES", "CONDITION_CALLS": "CONDITION_CALLS", "CATALOGUE": "CATALOGUE", "ROW_IDS": "ROW_IDS",
    "ROWS_BY_ID": "ROW_IDS + CATALOGUE (the lookup is hand-written)",
    "AUTOMATIC_ACTION_IDS": "AUTOMATIC_ACTION_IDS", "AUTOMATIC_EMISSIONS": "AUTOMATIC_EMISSIONS",
    "OPERATIONS": "OPERATION_NAMES", "ARTIFACT_KINDS": "ARTIFACT_KIND_NAMES",
    "_NOT_APPLICABLE_INGEST_REFUSALS": "NOT_APPLICABLE_INGEST_REFUSALS",
}


#: The keys and attributes the emitter reads (or deliberately leaves out), per object kind.
#: `--verify` holds every live object's full key set to these, so a key or an attribute a new
#: Workflow release adds fails it instead of being dropped from the generated file in silence.
HANDLED_KEYS = {
    "ACTIONS spec": {"command", "invocation", "role", "fresh_session", "independent_of", "user_only"},
    "EDGES entry": {"edges", "proof", "allowed_results"},
    "EDGES edge": {"from", "to", "versions"},
    "CONDITION_CALLS call": {"function", "kind", "classes"},
    # `phases` and `versions` are folded into `pairs`; `predicate` is code (later slices).
    "Row attributes": {"row_id", "no_item", "phases", "versions", "pairs", "disposition", "action_id",
                       "predicate", "unconditional", "remedy_commands", "refusing_commands"},
}


def live():
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(SCRIPTS))
    return importlib.import_module("workflow_protocol")


def lambda_source(p, fn):
    """The exact source text of a row's remedy lambda: the `ast.Lambda` node of the module file
    that starts on the lambda's first line (exactly one there, or this fails)."""
    path = pathlib.Path(inspect.getsourcefile(p))
    source = path.read_text(encoding="utf-8")
    line = fn.__code__.co_firstlineno
    nodes = [n for n in ast.walk(ast.parse(source)) if isinstance(n, ast.Lambda) and n.lineno == line]
    if len(nodes) != 1:
        raise SystemExit("expected one lambda on line %d of %s, found %d" % (line, path.name, len(nodes)))
    return ast.get_source_segment(source, nodes[0])


def remedy_fingerprints(p):
    """`(row id, sha256 of the lambda's source text)` for every row whose remedy is a lambda, in
    catalogue order: the hand-written copies in `protocol_lookup.rs` pin the same digests, so a
    changed lambda fails the freshness test, then the pin, until the Rust copy is rewritten."""
    return [[row.row_id, hashlib.sha256(lambda_source(p, row.remedy_commands).encode("utf-8")).hexdigest()]
            for row in p.CATALOGUE if callable(row.remedy_commands)]


def collect(p):
    """The model: plain Python data read from the live module, in the order the Rust tables use."""
    actions = [dict(id=i, **spec) for i, spec in p.ACTIONS.items()]
    edges = []
    for action_id, entry in p.EDGES.items():
        edges.append({
            "action_id": action_id,
            "edges": [{"from": e["from"], "to": e["to"], "versions": list(e["versions"])} for e in entry["edges"]],
            "proof": entry["proof"],
            "allowed_results": list(entry["allowed_results"]),
        })
    calls = [{"row": row_id, "calls": [dict(call) for call in calls]} for row_id, calls in p.CONDITION_CALLS.items()]
    rows = []
    for row in p.CATALOGUE:
        pairs = sorted(row.pairs)
        callable_remedy = callable(row.remedy_commands)
        rows.append({
            "row_id": row.row_id,
            "no_item": row.no_item,
            "pairs": [list(pair) for pair in pairs],
            "disposition": row.disposition,
            "action_id": row.action_id,
            "unconditional": row.unconditional,
            "remedy": "callable" if callable_remedy else "static",
            "remedy_static": [] if callable_remedy else list(row.remedy_commands),
            "remedy_by_pair": [[list(pair), list(row.remedy_commands_for(*pair))] for pair in pairs]
            if callable_remedy else [],
            "refusing_commands": list(row.refusing_commands),
        })
    return {
        "actions": actions,
        "external_result_kinds": list(p.EXTERNAL_RESULT_KINDS),
        "action_ids": list(p.ACTION_IDS),
        "edges": edges,
        "condition_calls": calls,
        "catalogue": rows,
        "row_ids": list(p.ROW_IDS),
        "automatic_action_ids": list(p.AUTOMATIC_ACTION_IDS),
        "automatic_emissions": sorted(list(t) for t in p.AUTOMATIC_EMISSIONS),
        "operation_names": list(p.OPERATIONS),
        "artifact_kind_names": list(p.ARTIFACT_KINDS),
        "not_applicable_ingest_refusals": [cls.__name__ for cls in p._NOT_APPLICABLE_INGEST_REFUSALS],
        "callable_remedy_fingerprints": remedy_fingerprints(p),
    }


def s(text):
    return g.rs_str(text)


def opt(text):
    return "None" if text is None else "Some(%s)" % s(text)


def strs(items):
    return "&[%s]" % ", ".join(s(x) for x in items)


def render(m):
    o = []
    w = o.append
    w("// @generated by rust/codegen/gen_workflow_protocol_catalogue.py from the live module\n"
      "// scripts/workflow_protocol.py. Do not edit; regenerate with\n"
      "// `python3 rust/codegen/gen_workflow_protocol_catalogue.py --write`.\n"
      "//\n"
      "// The tables the module builds by calls and comprehensions, read from an import of the\n"
      "// module. The row predicates and the functions behind `OPERATIONS` and `ARTIFACT_KINDS`\n"
      "// are code, ported by hand in later slices.\n\n")
    w("/// One entry of `workflow_protocol.ACTIONS` (`_action_spec`).\n"
      "#[derive(Debug, Clone, Copy, PartialEq, Eq)]\n"
      "pub struct ActionSpec {\n"
      "    pub id: &'static str,\n"
      "    pub command: Option<&'static str>,\n"
      "    pub invocation: Option<&'static str>,\n"
      "    pub role: &'static str,\n"
      "    pub fresh_session: bool,\n"
      "    pub independent_of: &'static [&'static str],\n"
      "    pub user_only: bool,\n"
      "}\n\n")
    w("/// One edge of `workflow_protocol.EDGES` (`_edge`): `None` is \"no item\".\n"
      "#[derive(Debug, Clone, Copy, PartialEq, Eq)]\n"
      "pub struct Edge {\n"
      "    pub from: Option<&'static str>,\n"
      "    pub to: Option<&'static str>,\n"
      "    pub versions: &'static [&'static str],\n"
      "}\n\n")
    w("/// `workflow_protocol.EDGES[action_id]`.\n"
      "#[derive(Debug, Clone, Copy, PartialEq, Eq)]\n"
      "pub struct EdgeSet {\n"
      "    pub action_id: &'static str,\n"
      "    pub edges: &'static [Edge],\n"
      "    pub proof: Option<&'static str>,\n"
      "    pub allowed_results: &'static [&'static str],\n"
      "}\n\n")
    w("/// One call of `workflow_protocol.CONDITION_CALLS` (`_c`).\n"
      "#[derive(Debug, Clone, Copy, PartialEq, Eq)]\n"
      "pub struct ConditionCall {\n"
      "    pub function: &'static str,\n"
      "    pub kind: &'static str,\n"
      "    pub classes: &'static [&'static str],\n"
      "}\n\n")
    w("/// A row's `remedy_commands`: a tuple, or a lambda of `(phase, version)` (the hand-written\n"
      "/// copy is `protocol_lookup::callable_remedy`).\n"
      "#[derive(Debug, Clone, Copy, PartialEq, Eq)]\n"
      "pub enum Remedy {\n"
      "    Static(&'static [&'static str]),\n"
      "    Callable,\n"
      "}\n\n")
    w("/// The metadata of one `workflow_protocol.Row` (everything but the predicate).\n"
      "#[derive(Debug, Clone, Copy, PartialEq, Eq)]\n"
      "pub struct RowMeta {\n"
      "    pub row_id: &'static str,\n"
      "    /// `Row.no_item`: the row has neither phases nor pairs.\n"
      "    pub no_item: bool,\n"
      "    /// `Row.pairs`, sorted (a frozenset: only membership is meaningful).\n"
      "    pub pairs: &'static [(&'static str, &'static str)],\n"
      "    pub disposition: &'static str,\n"
      "    pub action_id: Option<&'static str>,\n"
      "    pub unconditional: bool,\n"
      "    pub remedy: Remedy,\n"
      "    /// For a `Remedy::Callable` row: `remedy_commands_for` at every pair of `pairs`.\n"
      "    pub remedy_by_pair: &'static [((&'static str, &'static str), &'static [&'static str])],\n"
      "    pub refusing_commands: &'static [&'static str],\n"
      "}\n")

    w("\n/// `workflow_protocol.ACTIONS` (dict, insertion order).\n")
    w("pub const ACTIONS: &[ActionSpec] = &[\n")
    for a in m["actions"]:
        w("    ActionSpec {\n"
          "        id: %s,\n        command: %s,\n        invocation: %s,\n        role: %s,\n"
          "        fresh_session: %s,\n        independent_of: %s,\n        user_only: %s,\n    },\n" % (
              s(a["id"]), opt(a["command"]), opt(a["invocation"]), s(a["role"]),
              "true" if a["fresh_session"] else "false", strs(a["independent_of"]),
              "true" if a["user_only"] else "false"))
    w("];\n")

    w("\n/// `workflow_protocol.EXTERNAL_RESULT_KINDS` (tuple, sorted).\n"
      "pub const EXTERNAL_RESULT_KINDS: &[&str] = %s;\n" % strs(m["external_result_kinds"]))
    w("\n/// `workflow_protocol.ACTION_IDS` (tuple, sorted).\n"
      "pub const ACTION_IDS: &[&str] = %s;\n" % strs(m["action_ids"]))

    w("\n/// `workflow_protocol.EDGES` (dict, insertion order).\n")
    w("pub const EDGES: &[EdgeSet] = &[\n")
    for e in m["edges"]:
        w("    EdgeSet {\n        action_id: %s,\n        edges: &[\n" % s(e["action_id"]))
        for edge in e["edges"]:
            w("            Edge { from: %s, to: %s, versions: %s },\n" % (
                opt(edge["from"]), opt(edge["to"]), strs(edge["versions"])))
        w("        ],\n        proof: %s,\n        allowed_results: %s,\n    },\n" % (
            opt(e["proof"]), strs(e["allowed_results"])))
    w("];\n")

    w("\n/// `workflow_protocol.AUTOMATIC_ACTION_IDS` (tuple, sorted).\n"
      "pub const AUTOMATIC_ACTION_IDS: &[&str] = %s;\n" % strs(m["automatic_action_ids"]))
    w("\n/// `workflow_protocol.AUTOMATIC_EMISSIONS` (frozenset of `(action id, phase, gv)`, sorted).\n")
    w("pub const AUTOMATIC_EMISSIONS: &[(&str, &str, &str)] = &[\n")
    for t in m["automatic_emissions"]:
        w("    (%s, %s, %s),\n" % tuple(s(x) for x in t))
    w("];\n")

    w("\n/// `workflow_protocol.CONDITION_CALLS` (dict, insertion order).\n")
    w("pub const CONDITION_CALLS: &[(&str, &[ConditionCall])] = &[\n")
    for entry in m["condition_calls"]:
        if not entry["calls"]:
            w("    (%s, &[]),\n" % s(entry["row"]))
            continue
        w("    (\n        %s,\n        &[\n" % s(entry["row"]))
        for call in entry["calls"]:
            w("            ConditionCall { function: %s, kind: %s, classes: %s },\n" % (
                s(call["function"]), s(call["kind"]), strs(call["classes"])))
        w("        ],\n    ),\n")
    w("];\n")

    w("\n/// `workflow_protocol.ROW_IDS` (tuple, catalogue order).\n"
      "pub const ROW_IDS: &[&str] = %s;\n" % strs(m["row_ids"]))
    w("\n/// The metadata of `workflow_protocol.CATALOGUE` (list, evaluation order).\n")
    w("pub const CATALOGUE: &[RowMeta] = &[\n")
    for r in m["catalogue"]:
        w("    RowMeta {\n        row_id: %s,\n        no_item: %s,\n        pairs: &[%s],\n"
          "        disposition: %s,\n        action_id: %s,\n        unconditional: %s,\n" % (
              s(r["row_id"]), "true" if r["no_item"] else "false",
              ", ".join("(%s, %s)" % (s(a), s(b)) for a, b in r["pairs"]),
              s(r["disposition"]), opt(r["action_id"]), "true" if r["unconditional"] else "false"))
        if r["remedy"] == "callable":
            w("        remedy: Remedy::Callable,\n")
        else:
            w("        remedy: Remedy::Static(%s),\n" % strs(r["remedy_static"]))
        w("        remedy_by_pair: &[%s],\n" % ", ".join(
            "((%s, %s), %s)" % (s(pair[0]), s(pair[1]), strs(cmds)) for pair, cmds in r["remedy_by_pair"]))
        w("        refusing_commands: %s,\n    },\n" % strs(r["refusing_commands"]))
    w("];\n")

    w("\n/// The keys of `workflow_protocol.OPERATIONS` (dict, insertion order); the functions are\n"
      "/// other slices'.\n"
      "pub const OPERATION_NAMES: &[&str] = %s;\n" % strs(m["operation_names"]))
    w("\n/// The keys of `workflow_protocol.ARTIFACT_KINDS` (dict, insertion order); the resolvers are\n"
      "/// slice P4's.\n"
      "pub const ARTIFACT_KIND_NAMES: &[&str] = %s;\n" % strs(m["artifact_kind_names"]))
    w("\n/// The class names of `workflow_protocol._NOT_APPLICABLE_INGEST_REFUSALS` (tuple of classes).\n"
      "pub const NOT_APPLICABLE_INGEST_REFUSALS: &[&str] = %s;\n" % strs(m["not_applicable_ingest_refusals"]))
    w("\n/// `(row id, sha256 of the source text of its remedy lambda)` for the rows whose\n"
      "/// `remedy_commands` is a lambda; `protocol_lookup::CALLABLE_REMEDY_PINS` pins the same.\n")
    w("pub const CALLABLE_REMEDY_FINGERPRINTS: &[(&str, &str)] = &[\n")
    for row_id, digest in m["callable_remedy_fingerprints"]:
        w("    (%s, %s),\n" % (s(row_id), s(digest)))
    w("];\n")
    return "".join(o)


def generate():
    return render(collect(live()))


def live_json(p):
    """The live tables read straight from the module objects (not through `collect`)."""
    return {
        "actions": {i: dict(spec) for i, spec in p.ACTIONS.items()},
        "action_ids": list(p.ACTION_IDS),
        "external_result_kinds": list(p.EXTERNAL_RESULT_KINDS),
        "edges": {i: {"edges": [dict(e) for e in v["edges"]], "proof": v["proof"],
                      "allowed_results": list(v["allowed_results"])} for i, v in p.EDGES.items()},
        "condition_calls": {k: [dict(call) for call in v] for k, v in p.CONDITION_CALLS.items()},
        "catalogue": [{
            "row_id": r.row_id, "no_item": r.no_item, "pairs": sorted(list(x) for x in r.pairs),
            "disposition": r.disposition, "action_id": r.action_id, "unconditional": r.unconditional,
            "remedy_callable": callable(r.remedy_commands),
            "remedy_static": None if callable(r.remedy_commands) else list(r.remedy_commands),
            "remedy_by_pair": sorted([list(x), list(r.remedy_commands_for(*x))] for x in r.pairs)
            if callable(r.remedy_commands) else [],
            "refusing_commands": list(r.refusing_commands),
        } for r in p.CATALOGUE],
        "row_ids": list(p.ROW_IDS),
        "automatic_action_ids": list(p.AUTOMATIC_ACTION_IDS),
        "automatic_emissions": sorted(list(t) for t in p.AUTOMATIC_EMISSIONS),
        "operation_names": list(p.OPERATIONS),
        "artifact_kind_names": list(p.ARTIFACT_KINDS),
        "not_applicable_ingest_refusals": [cls.__name__ for cls in p._NOT_APPLICABLE_INGEST_REFUSALS],
        "callable_remedy_fingerprints": remedy_fingerprints(p),
    }


def template_only_id(text):
    """`text.format(id=...)` is `text.replace("{id}", ...)` in Rust: true when the only
    replacement field is a bare `{id}` (no spec, no conversion) and no `{{`/`}}` escape occurs.
    Every brace must belong to a literal `{id}`: `{id:}` (an empty spec, which `Formatter.parse`
    reports as `""`, so the field check alone accepts it) is formatted by Python but left
    literal by the Rust `.replace`."""
    if "{{" in text or "}}" in text:
        return False
    if not text.count("{") == text.count("}") == text.count("{id}"):
        return False
    try:
        fields = list(string.Formatter().parse(text))
    except ValueError:
        return False
    return all(name in (None, "id") and not spec and conv is None for _, name, spec, conv in fields)


def verify():
    p = live()
    bad = []

    def check(what, ok):
        if not ok:
            bad.append(what)

    # Every key and attribute of the live objects is one the emitter handles (none is dropped).
    def keys(what, objects):
        for got in {frozenset(o) for o in objects}:
            check("%s keys %s" % (what, sorted(got ^ HANDLED_KEYS[what])), got == HANDLED_KEYS[what])
    keys("ACTIONS spec", p.ACTIONS.values())
    keys("EDGES entry", p.EDGES.values())
    keys("EDGES edge", [e for v in p.EDGES.values() for e in v["edges"]])
    keys("CONDITION_CALLS call", [call for calls in p.CONDITION_CALLS.values() for call in calls])
    keys("Row attributes", [vars(row) for row in p.CATALOGUE])
    # Every invocation template is one the Rust `.replace("{id}", ..)` renders as `str.format`.
    for action_id, spec in p.ACTIONS.items():
        if spec["invocation"] is not None:
            check("invocation template of %s" % action_id, template_only_id(spec["invocation"]))
    m = collect(p)
    # The sizes the Phase 0 note recorded: a change is a decision for a reader, not noise.
    check("30 actions", len(m["actions"]) == 30)
    check("16 edge sets", len(m["edges"]) == 16)
    check("59 edges", sum(len(e["edges"]) for e in m["edges"]) == 59)
    check("66 condition-call rows", len(m["condition_calls"]) == 66)
    check("44 automatic emissions", len(m["automatic_emissions"]) == 44)
    # Every row's pairs are what the module's own `covers` accepts, and `ROWS_BY_ID` is `ROW_IDS`.
    check("ROW_IDS are the catalogue's", [r["row_id"] for r in m["catalogue"]] == m["row_ids"])
    check("ROWS_BY_ID keys", list(p.ROWS_BY_ID) == m["row_ids"])
    for row in p.CATALOGUE:
        check("covers %s" % row.row_id, all(row.covers(*pair) for pair in row.pairs))
    # AUTOMATIC_EMISSIONS recomputed from the rows' own data.
    again = sorted(set(
        (r.action_id, ph, v) for r in p.CATALOGUE if r.disposition in ("automatic", "validation")
        and not r.no_item for ph, v in r.pairs))
    again = [list(t) for t in again]
    check("AUTOMATIC_EMISSIONS recomputed", again == m["automatic_emissions"])
    # The two generators agree on which constants the catalogue file covers.
    check("CATALOGUE_GENERATED", set(EMITS) == set(c.CATALOGUE_GENERATED))
    # The model and the independent JSON read agree (the emitter reads only the model).
    j = live_json(p)
    check("json actions", [a["id"] for a in m["actions"]] == list(j["actions"]))
    check("json edges", [e["action_id"] for e in m["edges"]] == list(j["edges"]))
    check("json catalogue", [r["row_id"] for r in m["catalogue"]] == [r["row_id"] for r in j["catalogue"]])
    # The committed file is the live module's.
    try:
        committed = OUT.read_text(encoding="utf-8")
    except OSError:
        committed = None
    check("committed protocol_catalogue.rs", committed == render(m))
    for what in bad:
        print("DIFFERENT: " + what)
    print("verified the catalogue tables, %d different" % len(bad))
    return 1 if bad else 0


def main(argv):
    if argv == ["--write"]:
        OUT.write_text(generate(), encoding="utf-8")
        return 0
    if argv == ["--print"]:
        sys.stdout.buffer.write(generate().encode("utf-8"))
        return 0
    if argv == ["--verify"]:
        return verify()
    if argv == ["--json"]:
        sys.stdout.buffer.write(json.dumps(live_json(live()), sort_keys=True, ensure_ascii=False,
                                           separators=(",", ":")).encode("utf-8"))
        return 0
    sys.stderr.write(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
