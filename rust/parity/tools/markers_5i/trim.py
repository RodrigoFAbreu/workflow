#!/usr/bin/env python3
"""Chooses the kept set of the `ps5i-*` cases of CASESDIR and writes its ids, one per line.
A case is kept when it is
  * a divergence case, or a wrong-type or boundary case (its label names `wrong-`, an edge or a
    length at a limit), or
  * one of the first MAX_PER_TEMPLATE cases (by id) of its (function, Python arc set, output
    template) group, a template being the output with every string body and every digit run blanked, or
  * the first killer of a mutant that no other kept case kills (`--mutants FILE...`: the OUT.json of
    run_mutants.py over the full set).
Usage: trim.py CASESDIR ARCS.json OUT.txt [--mutants FILE ...]"""
import json, pathlib, re, sys
MAX_PER_TEMPLATE = 2
BOUNDARY = re.compile(r"(^|-)(wrong|edge|exact|limit|boundary|empty|null|none|zero|big|neg|bool|true|false|astral|unicode|nbsp|nel|crlf|cr|ls|ps|vt|ff|us)(-|$)|-(1[0-9]{2}|2[0-9]{2}|3[0-9]{2}|[0-9])$")
args = sys.argv[1:]
mut_files = []
if "--mutants" in args:
    i = args.index("--mutants")
    mut_files, args = args[i + 1:], args[:i]
cases_dir, arcs_file, out_file = map(pathlib.Path, args)
arcs = json.loads(arcs_file.read_text())


def template(text):
    text = re.sub(r'"(?:[^"\\]|\\.)*"', '""', text)
    return re.sub(r"\d+", "N", text)


kept, groups = set(), {}
for d in sorted(cases_dir.glob("ps5i-*")):
    c = json.loads((d / "case.json").read_text())
    cid = c["id"]
    out = (d / "expected" / "stdout").read_bytes().decode("utf-8", "replace")
    fn = c["function"]["rust_op"]
    if c.get("defect") or BOUNDARY.search(cid[len("ps5i-" + fn.split(".")[-1].strip("_").replace("_", "-")) + 1:]):
        kept.add(cid)
    key = (fn, tuple(arcs.get(cid, [])), template(out))
    groups.setdefault(key, []).append(cid)
for ids in groups.values():
    kept.update(ids[:MAX_PER_TEMPLATE])
killers = {}
for f in mut_files:
    for name, ids in json.loads(pathlib.Path(f).read_text()).items():
        if isinstance(ids, list) and ids:
            killers[name] = ids
restored = 0
for name, ids in sorted(killers.items()):
    if not kept.intersection(ids):
        kept.add(sorted(ids)[0])
        restored += 1
out_file.write_text("\n".join(sorted(kept)) + "\n")
print(len(kept), "kept of", sum(len(v) for v in groups.values()), "(", restored, "restored for mutants )")
