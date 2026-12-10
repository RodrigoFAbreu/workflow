#!/usr/bin/env python3
"""Risk 3 of the P9 plan: the fixtures leave `scripts/` out of the tree the Python tests commit.
Build every state again with the harness's own `install_workflow_scripts` and generator (the
scripts committed in the base, the bundle's manifest keeping its `worktree_root:`), take the
frozen Python's answers there, and compare them with the fixtures' (FIXTURES.json): each
`next-action` decision and each `verify` report, with commit SHAs, content ids and bundle ids
masked (they differ by construction) and `basis` dropped (its head and state identity are
those ids). The legacy-declaration and prefix/exact-path states (`scenarios.RISK3`) must be
equal; the other families are reported too.

Usage: probe_scripts.py FIXTURES.json SCRATCH [--families legacy ...]
"""
import concurrent.futures
import json
import pathlib
import re
import sys

import build_fixtures
import scenarios

HEX = re.compile(r"\b[0-9a-f]{40}\b|\b[0-9a-f]{64}\b")


def normal(text):
    body = json.loads(text)
    if isinstance(body, dict):
        body.pop("basis", None)
    return HEX.sub("<id>", json.dumps(body, sort_keys=True))


def main(argv):
    fixtures = json.loads(pathlib.Path(argv[0]).read_text())
    scratch = pathlib.Path(argv[1]).resolve()
    families = set(argv[argv.index("--families") + 1:]) if "--families" in argv else None
    everything = scenarios.all_scenarios()
    wanted = [i for i, s in enumerate(everything) if families is None or s[1] in families]
    probed = {}
    with concurrent.futures.ProcessPoolExecutor(4) as pool:
        for result in pool.map(build_fixtures.run_scenario, wanted,
                               [str(scratch / ("p%d" % i)) for i in wanted], [set()] * len(wanted),
                               [True] * len(wanted)):
            probed.update(result)
    same, differ = [], []
    for key, state in sorted(probed.items()):
        for op, got, want in zip(state["ops"], state["answers"], fixtures[key]["answers"]):
            if op[0] == "rer":
                continue
            (same if normal(got) == normal(want) else differ).append((key, op[0]))
    risk3 = [k for k in same + differ if fixtures[k[0]]["family"] in scenarios.RISK3]
    print("probed", len(same) + len(differ), "answers in", len(probed), "states: equal", len(same),
          "different", len(differ), "| risk-3 states:", len({k for k, _ in risk3}), "answers",
          len(risk3), "different", sum(1 for k in risk3 if k in differ))
    for key, op in differ:
        print("DIFFERENT", key, op)
    return 1 if any(fixtures[k]["family"] in scenarios.RISK3 for k, _ in differ) else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
