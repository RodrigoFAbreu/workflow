#!/usr/bin/env python3
"""Risk 3 of the P9 plan for the histories: the fixtures leave `scripts/` out of the tree the
Python tests commit. Run every history again with the harness's own `install_workflow_scripts`
and generator (the scripts committed in the base, the manifest keeping its `worktree_root:`), and
compare each protocol call's answer with the recorded history's (FIXTURES.json, aliases
included): every `next-action` decision, every `reconcile` result and every
`record-external-result` result, step by step, with commit SHAs, content ids and bundle ids masked
(they differ by construction) and the bases' heads and identities dropped. The histories must
take the same steps, and every answer must be equal.

Usage: probe_scripts.py FIXTURES.json SCRATCH
"""
import concurrent.futures
import json
import pathlib
import re
import sys

import histories
import record

EVERY = histories.HISTORIES + [(name, None, None) for name, _ in histories.ADDITIONS]
HEX = re.compile(r"\b[0-9a-f]{40}\b|\b[0-9a-f]{64}\b")


def normal(value):
    if isinstance(value, str):
        if value.startswith("#"):
            return value
        value = json.loads(value)

    def strip(node):
        if isinstance(node, dict):
            return {k: strip(v) for k, v in node.items() if k not in ("basis", "state_identity")}
        if isinstance(node, list):
            return [strip(v) for v in node]
        return node
    return HEX.sub("<id>", json.dumps(strip(value), sort_keys=True))


def one(name, cls, method, scratch):
    body = dict(histories.ADDITIONS)[name] if cls is None else histories.body_of(cls, method)
    steps = record.run_history(scratch, name, body, scripts=True)
    return name, [(s["op"][0], s.get("answer") if s["op"][0] != "rer" else s["seen"]) for s in steps]


def main(argv):
    fixtures = json.loads(pathlib.Path(argv[0]).read_text())
    scratch = pathlib.Path(argv[1]).resolve()
    recorded = {}
    for step in fixtures["steps"]:
        recorded["%s:%d" % (step["history"], step["n"])] = step
    for alias, first in fixtures["aliases"].items():
        recorded[alias] = recorded[first]
    same = differ = 0
    with concurrent.futures.ProcessPoolExecutor(4) as pool:
        jobs = [pool.submit(one, name, cls, method, str(scratch / ("p-" + name)))
                for name, cls, method in EVERY]
        for job in jobs:
            name, probed = job.result()
            count = sum(1 for key in recorded if key.split(":")[0] == name)
            assert len(probed) == count, (name, len(probed), count)
            for n, (op, got) in enumerate(probed):
                want = recorded["%s:%d" % (name, n)]
                assert want["op"][0] == op, (name, n)
                wanted = want["answer"] if op != "rer" else want["seen"]
                if normal(got) == normal(wanted):
                    same += 1
                else:
                    differ += 1
                    print("DIFFERENT", name, n, op)
    print("probed", same + differ, "answers in", len(EVERY), "histories: equal", same,
          "different", differ)
    return 1 if differ else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
