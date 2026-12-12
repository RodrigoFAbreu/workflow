#!/usr/bin/env python3
"""Per-case Python branch arcs (sys.monitoring: branch directions, line hits, raise sites by
exception class and message template, and the `json.dumps` sort error) of the functions slice P1
ports, over the `protocol-p1-*` cases of CASESDIR. Writes {case id: [arcs]} to OUT.json and prints
the number of distinct arcs. Reads the frozen `scripts/` (the parity oracle).
Usage: arcs.py CASESDIR OUT.json"""
import importlib, json, pathlib, re, sys
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters")]
sys.dont_write_bytecode = True
import workflow_protocol as p
import parity_wrappers as w

lam = [p.ROWS_BY_ID[r].remedy_commands.__code__ for r in ("5", "6", "6a")]
CODES = {c: c.co_qualname + ("#%d" % c.co_firstlineno if c.co_name == "<lambda>" else "") for c in
         [p.phase_legal_for_version.__code__, p.edge_is_legal.__code__, p.render_action.__code__,
          p.Row.covers.__code__, p.Row.remedy_commands_for.__code__, p.op_describe.__code__] + lam}
mon = sys.monitoring
T = mon.COVERAGE_ID
mon.use_tool_id(T, "arcs")
cur = set()

def tmpl(e):
    return re.sub(r"'[^']*'", "''", str(e))

def branch(code, off, dest):
    if code in CODES:
        cur.add("B %s %d>%d" % (CODES[code], off, dest))
        return None
    return mon.DISABLE
def line(code, ln):
    if code in CODES:
        cur.add("L %s %d" % (CODES[code], ln)); return None
    return mon.DISABLE
def raised(code, off, exc):
    if code in CODES:
        cur.add("R %s %d %s %s" % (CODES[code], off, type(exc).__name__, tmpl(exc))); return None
    return None
def unwind(code, off, exc):
    return None
ev = mon.events
mon.register_callback(T, ev.BRANCH_LEFT, branch)
mon.register_callback(T, ev.BRANCH_RIGHT, branch)
mon.register_callback(T, ev.LINE, line)
mon.register_callback(T, ev.RAISE, raised)
mon.set_events(T, ev.BRANCH_LEFT | ev.BRANCH_RIGHT | ev.LINE | ev.RAISE)

def resolve(dotted):
    mod, _, name = dotted.rpartition(".")
    return getattr(importlib.import_module(mod), name)

out = {}
for d in sorted(pathlib.Path(sys.argv[1]).glob("protocol-p1-*")):
    c = json.loads((d / "case.json").read_text())
    f = resolve(c["function"]["python"])
    cur.clear()
    try:
        r = f(*c["args"], **c["kwargs"])
        try:
            json.dumps(r, sort_keys=True)
        except Exception as e:
            cur.add("D %s %s" % (type(e).__name__, tmpl(e)))
    except Exception as e:
        pass
    out[c["id"]] = sorted(cur)
pathlib.Path(sys.argv[2]).write_text(json.dumps(out))
allarcs = set(a for v in out.values() for a in v)
print(len(out), "cases", len(allarcs), "arcs")
