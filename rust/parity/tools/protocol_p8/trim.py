#!/usr/bin/env python3
"""Choose the `protocol-p8-*` cases to keep from the full set in CASESDIR, given its arcs (arcs.py)
and its mutant kills (run_mutants.py, merged into one {mutant: [case ids]}); writes the sorted ids
to OUT.json and prints the counts. Rules, in order:

0. by name: every value-level case of value_level.py (`ROWS`), and the grammar cases that are the
   only kept case to kill some mutant (`SOLE_KILLERS`), so that no later change of the rules below
   can drop one; the run fails when one is missing from CASESDIR;
1. every argument-grammar case except the `root-*-verify` twins: they are the table members and
   the value-level near misses (each row of PHASE0's argv table, each `--protocol-major` value:
   Unicode digits, blanks, signs, underscores, big numbers; each spelling of an option, an
   operation name, a kind, a work item id, `--`/`-` placement, the hint corner cases, the
   unported operations' parse, the working directory gone, the arguments that are not UTF-8);
2. every `root-*-probe` case (one per root spelling), and a `root-*-verify` twin only when its
   output template differs from its probe twin's;
3. of the end-to-end cases (`e2e-verify-*`, `e2e-resolve-*`, already pinned below the CLI by
   slices P3 and P4), one per (family, P8 arc set, envelope template): the exit status, `ok`,
   the error code, the native exception class and the traceback's class;
4. then every case needed so the kept set has every arc of the full set (P8 and `argparse`
   arcs alike), greedily by most new arcs, ties by id;
5. then, for each mutant the full set kills, a case that kills it if none kept does.

Usage: trim.py CASESDIR ARCS.json MUT.json OUT.json"""
import json
import pathlib
import sys

import value_level

cases_dir, arcs_path, mut_path, out_path = sys.argv[1:5]
arcs = json.loads(pathlib.Path(arcs_path).read_text())
muts = json.loads(pathlib.Path(mut_path).read_text())
ids = sorted(d.name for d in pathlib.Path(cases_dir).glob("protocol-p8-*"))
P = "protocol-p8-"


def template(cid):
    d = pathlib.Path(cases_dir) / cid
    exp = d / "expected"
    code = (exp / "exit_code").read_text().strip()
    try:
        body = json.loads((exp / "stdout").read_bytes().decode("utf-8"))
    except (UnicodeDecodeError, ValueError):
        return (code, "raw")
    err = body.get("error") or {}
    native = (err.get("native") or {}).get("exception")
    stderr = (exp / "stderr").read_text(errors="replace").strip().splitlines()
    tb = stderr[-1].split(":", 1)[0] if stderr else None
    return (code, body.get("ok"), err.get("code"), native, tb)


def p_arcs(cid):
    return tuple(a for a in arcs[cid] if a.split()[1] == "P")


keep, why = set(), {}


def take(cid, reason):
    if cid not in keep:
        keep.add(cid)
        why[cid] = reason


for name, _ in value_level.ROWS:
    assert P + name in ids, "value-level case %s is not in %s" % (name, cases_dir)
    take(P + name, "value-level")
for name in value_level.SOLE_KILLERS:
    assert P + name in ids, "sole-killer case %s is not in %s" % (name, cases_dir)
    take(P + name, "sole-killer")
for cid in ids:
    name = cid[len(P):]
    if name.startswith("e2e-") or (name.startswith("root-") and name.endswith("-verify")):
        continue
    take(cid, "grammar")
for cid in ids:
    name = cid[len(P):]
    if name.startswith("root-") and name.endswith("-verify"):
        twin = P + name[:-len("-verify")] + "-probe"
        if twin not in ids or template(twin) != template(cid):
            take(cid, "root-verify-template")
seen = set()
for cid in ids:
    name = cid[len(P):]
    if not name.startswith("e2e-"):
        continue
    fam = name.split("-")[1]
    key = (fam, p_arcs(cid), template(cid))
    if key not in seen:
        seen.add(key)
        take(cid, "e2e-template")
full_arcs = set(a for v in arcs.values() for a in v)
have = set(a for c in keep for a in arcs[c])
while have != full_arcs:
    best = max((c for c in ids if c not in keep), key=lambda c: (len(set(arcs[c]) - have), [-ord(x) for x in c]))
    gain = set(arcs[best]) - have
    assert gain, "no case adds the missing arcs"
    take(best, "arc")
    have |= gain
for m, killers in sorted(muts.items()):
    if isinstance(killers, dict):
        continue
    if killers and not keep & set(killers):
        take(sorted(killers)[0], "mutant " + m)
pathlib.Path(out_path).write_text(json.dumps(sorted(keep), indent=1) + "\n")
counts = {}
for c in keep:
    r = why[c].split()[0]
    counts[r] = counts.get(r, 0) + 1
print(len(ids), "full,", len(keep), "kept", counts)
