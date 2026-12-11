#!/usr/bin/env python3
"""Choose the kept P9a cases: every reconcile (`op`, `cli`), every pin and every P6 pair case P9a
adds; of the `next` cases (the decisions fed to reconcile), every case whose label holds a
value-level token, the first case of each (scenario group, row, disposition, reason code), then
cases until every measured Python arc and every mutant the full set kills are covered.

Usage: trim.py CASES ARCS.json MUTANTS.json OUT"""

import argparse
import json
from pathlib import Path

VALUE_LEVEL = ("flat", "lowercase", "uppercase", "crlf", "cr", "bom", "empty", "int", "null")
NEXT = "protocol-p9a-next-"


def choose(cases, arcs, mutants):
    kept, firsts = set(), {}
    for cid in sorted(arcs):
        if not cid.startswith(NEXT):
            kept.add(cid)
            continue
        label = cid[len(NEXT):]
        if any(token in label.split("-") for token in VALUE_LEVEL):
            kept.add(cid)
            continue
        stdout = (cases / cid / "expected/stdout").read_text()
        decision = json.loads(stdout.partition("\n")[2])
        key = (label.split("-", 1)[0], decision["row"], decision["disposition"], decision["reason"]["code"])
        firsts.setdefault(key, cid)
    kept.update(firsts.values())

    def covered(ids):
        return set().union(*(set(arcs[cid]) for cid in ids))

    all_arcs = covered(arcs)
    missing = all_arcs - covered(kept)
    while missing:
        best = max(sorted(arcs.keys() - kept), key=lambda cid: len(set(arcs[cid]) & missing))
        kept.add(best)
        missing -= set(arcs[best])
    for name, ids in sorted(mutants.items()):
        if not isinstance(ids, list):
            raise ValueError(f"{name} did not build")
        if ids and not kept.intersection(ids):
            kept.add(min(ids))
    assert covered(kept) == all_arcs
    assert all(not ids or kept.intersection(ids) for ids in mutants.values())
    return kept, all_arcs


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("cases", "arcs", "mutants", "out"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    arcs = json.loads(args.arcs.read_text())
    mutants = json.loads(args.mutants.read_text())
    kept, all_arcs = choose(args.cases, arcs, mutants.get("full", mutants))
    args.out.write_text("".join(cid + "\n" for cid in sorted(kept)))
    print(f"{len(kept)}/{len(arcs)} cases retained; {len(all_arcs)} arcs on both sets")
