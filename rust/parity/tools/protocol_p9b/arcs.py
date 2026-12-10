#!/usr/bin/env python3
"""Measure the Python line, branch and exception arcs the corpus's function cases reach in the
code P9b's states exercise: every function of `workflow_protocol.py` (the operations, the
catalogue rows and their conditions) and `workflow_gate_policy.py` (the policy presence,
history and adoption reads, the evaluation), and the path classifiers of
`workflow_fingerprint.py` the legacy and prefix/exact-path declarations reach.

Usage: arcs.py CASESDIR OUT.json
"""
import inspect
import json
import pathlib
import re
import sys

import inproc
import workflow_fingerprint as fp

CLASSIFIERS = (fp.classify_path, fp.classify_path_implementation_stage, fp.load_plan_stage_classification,
               fp.load_implementation_stage_classification, fp._validate_exclusion_prefixes)


def nested(code):
    yield code
    for inner in code.co_consts:
        if hasattr(inner, "co_code"):
            yield from nested(inner)


def roots():
    for module in (inproc.wp, inproc.g):
        for _, value in inspect.getmembers(module):
            if inspect.isclass(value) and value.__module__ == module.__name__:
                for _, member in vars(value).items():
                    member = getattr(member, "fget", member)
                    member = getattr(member, "__func__", member)
                    if inspect.isfunction(member):
                        yield member
            elif inspect.isfunction(value) and value.__module__ == module.__name__:
                yield value
    yield from CLASSIFIERS


CODES = {code: f"{pathlib.Path(code.co_filename).stem}.{code.co_qualname}:{code.co_firstlineno}"
         for root in roots() for code in nested(root.__code__)}
mon = sys.monitoring
TOOL = mon.COVERAGE_ID
ARCS = set()


def branch(code, off, dest):
    ARCS.add(f"B {CODES[code]} {off}>{dest}")


def line(code, number):
    ARCS.add(f"L {CODES[code]} {number}")


def raised(code, off, error):
    if code in CODES:
        msg = re.sub(r"'[^']*'", "''", str(error))
        msg = re.sub(r"[0-9a-f]{40,64}", "SHA", msg)
        ARCS.add(f"R {CODES[code]} {off} {type(error).__name__} {re.sub(r'[0-9]+', 'N', msg)}")


class hook:
    def __enter__(self):
        ARCS.clear()
        mon.set_events(TOOL, mon.events.RAISE)
        for code in CODES:
            mon.set_local_events(TOOL, code, mon.events.BRANCH_LEFT | mon.events.BRANCH_RIGHT | mon.events.LINE)

    def __exit__(self, *exc):
        mon.set_events(TOOL, 0)
        for code in CODES:
            mon.set_local_events(TOOL, code, 0)


def main(directory, out):
    mon.use_tool_id(TOOL, "protocol-p9b-arcs")
    for event, handler in ((mon.events.BRANCH_LEFT, branch), (mon.events.BRANCH_RIGHT, branch),
                           (mon.events.LINE, line), (mon.events.RAISE, raised)):
        mon.register_callback(TOOL, event, handler)
    collected = {}
    for case in inproc.function_cases(directory):
        inproc.run(case, hook)
        collected[case.id] = sorted(ARCS)
    pathlib.Path(out).write_text(json.dumps(collected, sort_keys=True))
    every = {arc for arcs in collected.values() for arc in arcs}
    print(len(collected), "function cases", len(every), "arcs",
          {kind: sum(a.startswith(kind + " ") for a in every) for kind in ("L", "B", "R")})


if __name__ == "__main__":
    main(*sys.argv[1:])
