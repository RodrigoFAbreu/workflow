#!/usr/bin/env python3
"""Keep the phase/version matrix, CLI and state readers, output templates,
every measured arc and a witness for every killed mutant.

Usage: trim.py CASESDIR ARCS.json MUTANTS.json KEPT.json
"""
from collections import Counter
import json
import pathlib
import re
import sys


def template(path):
    frame = path.read_text(encoding="utf-8")
    frame = re.sub(r"[0-9a-f]{40,64}", "SHA", frame)
    frame = re.sub(r"'(?:[^'\\]|\\.)*'", "''", frame)
    return re.sub(r"\d+", "N", frame)


def main(directory, arcs_path, mutants_path, kept_path):
    arcs = {cid: set(hits) for cid, hits in json.loads(arcs_path.read_text()).items()}
    mutants = json.loads(mutants_path.read_text())
    paths = sorted(directory.glob("protocol-p5f-*/expected/stdout"))
    ids = {path.parent.parent.name for path in paths}
    kept = {cid for cid in ids if cid.startswith(("protocol-p5f-evaluate-pair-", "protocol-p5f-e2e-",
                                                "protocol-p5f-op-next-action-"))}
    assert set(arcs) <= ids
    templates = {}
    for path in paths:
        cid = path.parent.parent.name
        if cid.startswith("protocol-p5f-decide-"):
            templates.setdefault(template(path), []).append(cid)
    for group in templates.values():
        if not kept.intersection(group):
            kept.add(group[0])

    def covered(cases):
        return set().union(*(arcs.get(cid, set()) for cid in cases))

    uncovered = covered(ids) - covered(kept)
    extra_arcs = []
    while uncovered:
        best = min(ids - kept, key=lambda cid: (-len(arcs.get(cid, set()) & uncovered), cid))
        kept.add(best)
        extra_arcs.append(best)
        uncovered -= arcs[best]
    extra_mutants = {}
    for name, witnesses in sorted(mutants.items()):
        if witnesses and not kept.intersection(witnesses):
            witness = min(witnesses)
            assert witness in ids
            kept.add(witness)
            extra_mutants[name] = witness

    assert covered(kept) == covered(ids)
    assert all(not witnesses or kept.intersection(witnesses) for witnesses in mutants.values())
    kept_path.write_text(json.dumps(sorted(kept), indent=2) + "\n")
    print("full", len(ids), "kept", len(kept), "dropped", len(ids - kept), "arcs", len(covered(kept)))
    print("families", dict(sorted(Counter(
        re.match(r"protocol-p5f-(op-next-action|e2e|evaluate|decide)-", cid)[1] for cid in kept).items())))
    print("added for arcs", extra_arcs)
    print("added for mutants", extra_mutants)


if __name__ == "__main__":
    main(*map(pathlib.Path, sys.argv[1:]))
