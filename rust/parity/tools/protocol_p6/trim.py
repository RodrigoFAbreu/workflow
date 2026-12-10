#!/usr/bin/env python3
"""Keep value boundaries, generated pair coverage, Python arcs and Rust mutation witnesses."""

import argparse
from collections import defaultdict
import json
from pathlib import Path
import re


def template(value):
    value = re.sub(r"[a-f0-9]{40,64}", "SHA", value)
    value = re.sub(r"'(?:[^'\\]|\\.)*'|\"(?:[^\"\\]|\\.)*\"", "QUOTE", value)
    return re.sub(r"\d+", "N", value)


def choose(cases, arcs, mutants):
    prefix = "protocol-p6-"
    kept, grouped = set(), defaultdict(list)
    for cid in sorted(arcs):
        root = cases / cid
        spec = json.loads((root / "case.json").read_text())
        family = spec.get("function", {}).get("rust_op", "cli")
        label = spec["description"]
        # Retain all the decision-field near misses, each emission and reached pair, and every
        # input file, git fixture, and CLI outcome. The dense proof cross-product can be reduced.
        if (family not in ("protocol._same_phase_proof", "protocol._reconcile_classify")
                or not label.startswith(("plan-before-", "implementation-before-", "checkpoint-last-"))):
            kept.add(cid)
            continue
        stdout = (root / "expected/stdout").read_text()
        proof = label.split("-", 1)[0]
        grouped[(family, proof, tuple(arcs[cid]), template(stdout))].append(cid)
    for ids in grouped.values():
        kept.update([ids[0], ids[len(ids) // 2], ids[-1]])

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
    assert all(cid.startswith(prefix) for cid in kept)
    return kept, all_arcs


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("cases", "arcs", "mutants", "out"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    arcs = json.loads(args.arcs.read_text())
    kept, all_arcs = choose(args.cases, arcs, json.loads(args.mutants.read_text()))
    args.out.write_text("".join(cid + "\n" for cid in sorted(kept)))
    print(f"{len(kept)}/{len(arcs)} cases retained; {len(all_arcs)} arcs on both sets")
