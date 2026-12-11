#!/usr/bin/env python3
"""Slice P9c's in-process evidence over a case directory, with slice P9b's hooks
(`protocol_p9b/inproc.py`, `arcs.py`, `trace_json.py`) on the protocol-p9c-* function cases:

  evidence.py arcs CASESDIR OUT.json    the Python line, branch and exception arcs the cases reach
                                        in `workflow_protocol.py` (the operations, the rows,
                                        `reconcile`'s classifier and same-phase proof, the
                                        `record-external-result` applicability), in
                                        `workflow_gate_policy.py`, P9b's classifiers, and the
                                        writers `record-external-result` calls
                                        (`ingest_manual_review_verdict`, `record_functional_evidence`,
                                        `record_pr_fact`) and the two gate statuses
  evidence.py trace CASESDIR OUT.json   every JSON document the frozen Python decodes, by file
                                        family, reader and op
"""
import collections
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "protocol_p9b"))

import arcs  # noqa: E402
import inproc  # noqa: E402
import trace_json  # noqa: E402
import workflow_state as ws  # noqa: E402

PREFIX = "protocol-p9c-"
EXTRA = (ws.ingest_manual_review_verdict, ws.record_functional_evidence, ws.record_pr_fact,
         ws.plan_approval_gate_status, ws.technical_approval_gate_status)


def op_of(case):
    return case.spec["function"]["rust_op"].rsplit(".", 1)[-1]


def run_arcs(directory, out):
    for root in EXTRA:
        for code in arcs.nested(root.__code__):
            arcs.CODES[code] = f"{pathlib.Path(code.co_filename).stem}.{code.co_qualname}:{code.co_firstlineno}"
    mon = arcs.mon
    mon.use_tool_id(arcs.TOOL, "protocol-p9c-arcs")
    for event, handler in ((mon.events.BRANCH_LEFT, arcs.branch), (mon.events.BRANCH_RIGHT, arcs.branch),
                           (mon.events.LINE, arcs.line), (mon.events.RAISE, arcs.raised)):
        mon.register_callback(arcs.TOOL, event, handler)
    collected = {}
    for case in inproc.function_cases(directory, PREFIX):
        inproc.run(case, arcs.hook)
        collected[case.id] = sorted(arcs.ARCS)
    pathlib.Path(out).write_text(json.dumps(collected, sort_keys=True))
    every = {arc for hits in collected.values() for arc in hits}
    print(len(collected), "function cases", len(every), "arcs",
          {kind: sum(a.startswith(kind + " ") for a in every) for kind in ("L", "B", "R")})


def run_trace(directory, out):
    for case in inproc.function_cases(directory, PREFIX):
        trace_json.CURRENT["case"] = "x-" + op_of(case)
        inproc.run(case, trace_json.hook)
    rows = sorted([*key, n] for key, n in trace_json.SEEN.items())
    pathlib.Path(out).write_text(json.dumps(rows, indent=1) + "\n")
    by = collections.defaultdict(set)
    for (source, where, op), _ in trace_json.SEEN.items():
        by[(source, op)].add(where)
    for (source, op), where in sorted(by.items()):
        print(op, source, sorted(where))


if __name__ == "__main__":
    {"arcs": run_arcs, "trace": run_trace}[sys.argv[1]](*sys.argv[2:])
