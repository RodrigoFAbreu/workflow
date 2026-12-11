#!/usr/bin/env python3
"""Choose the kept protocol-p9c-* cases (slice P9b's trim, for the histories). By rule: every
divergence pin (`defect`), every CLI case, every `reconcile` and every write step (`rer`), and
every case whose label carries a
value-level token (`VALUE_LEVEL`: the feedback layout `flat`; the case of a value `lowercase`,
`uppercase`; line ends and a BOM `crlf`, `cr`, `bom`; `empty`, `int`, `null`, `absent`, `nul`;
and the verdict and forge states `revise`, `approve`, `pending`, `success`, `failure`,
`changes-requested`, `stale`, `reopened`). Then the first `next-action` case of each decision
(its row, disposition and reason code) per history, the cases the measured arcs need, and a
witness for every killed mutant.

Usage: trim.py CASESDIR ARCS.json MUTANTS.json KEPT.json
"""
import collections
import json
import pathlib
import re
import sys

PREFIX = "protocol-p9c-"
VALUE_LEVEL = re.compile(r"(^|-)(flat|lowercase|uppercase|crlf|cr|bom|empty|int|null|absent|nul|revise|approve"
                         r"|pending|success|failure|changes-requested|stale|reopened)(-|$)")
ALWAYS = ("cli-", "pin-")
OP = re.compile(r"-s[0-9]+-r[0-9a-z]+-(reconcile|rer)(-|$)")


def family(cid):
    return cid[len(PREFIX):].split("-", 1)[0]


def decision(case_dir):
    stdout = (case_dir / "expected" / "stdout").read_text()
    body = json.loads(stdout.split("\n", 1)[1]) if stdout.startswith("#json") else None
    if isinstance(body, dict) and "row" in body:
        return ("next", body["row"], body["disposition"], body["reason"]["code"])
    if isinstance(body, dict) and "healthy" in body:
        return ("verify", body["healthy"], tuple((c["id"], c["status"]) for c in body["checks"]))
    return ("other", stdout[:200])


def main(directory, arcs_path, mutants_path, kept_path):
    arcs = {cid: set(hits) for cid, hits in json.loads(arcs_path.read_text()).items()}
    mutants = json.loads(mutants_path.read_text())
    ids = sorted(p.name for p in directory.glob(PREFIX + "*"))
    kept = set()
    for cid in ids:
        case = json.loads((directory / cid / "case.json").read_text())
        label = cid[len(PREFIX):]
        if (label.startswith(ALWAYS) or case.get("defect") or OP.search(label)
                or VALUE_LEVEL.search(label)):
            kept.add(cid)
    by_rule = len(kept)
    seen = set()
    for cid in ids:
        key = (family(cid), decision(directory / cid))
        if key not in seen:
            seen.add(key)
            kept.add(cid)
    by_decision = len(kept)

    def covered(cases):
        return set().union(*(arcs.get(cid, set()) for cid in cases))

    uncovered = covered(ids) - covered(kept)
    extra_arcs = []
    while uncovered:
        best = min(set(ids) - kept, key=lambda cid: (-len(arcs.get(cid, set()) & uncovered), cid))
        kept.add(best)
        extra_arcs.append(best)
        uncovered -= arcs[best]
    extra_mutants = {}
    for name, killers in sorted(mutants.items()):
        if killers and not kept.intersection(killers):
            kept.add(min(killers))
            extra_mutants[name] = min(killers)
    assert covered(kept) == covered(ids)
    kept_path.write_text(json.dumps(sorted(kept), indent=2) + "\n")
    print("full", len(ids), "kept", len(kept), "by rule", by_rule, "by decision", by_decision - by_rule,
          "arcs", len(covered(kept)), "added for arcs", len(extra_arcs), "added for mutants", extra_mutants)
    print("families full", dict(sorted(collections.Counter(map(family, ids)).items())))
    print("families kept", dict(sorted(collections.Counter(map(family, kept)).items())))


if __name__ == "__main__":
    main(*map(pathlib.Path, sys.argv[1:]))
