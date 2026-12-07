#!/usr/bin/env python3
"""Chooses the kept set of the `ps5m-*` cases of CASESDIR and writes its ids, one per line.
A case is kept when it is
  * a wrong-type or boundary case (its label names `wrong-`, an edge or a limit), or
  * a `validate_user_confirmation` case (the adversarial confirmation set of the security review:
    near misses that reach the same arcs are kept, because each is a text a reviewer reads), or
  * one of the first MAX_PER_TEMPLATE cases (by id) of its (function, Python arc set, output
    template) group, a template being the output with every string body and every digit run blanked, or
  * the first killer of a mutant that no other kept case kills (`--mutants FILE...`: the OUT.json of
    run_mutants.py over the full set).
Usage: trim.py CASESDIR ARCS.json OUT.txt [--mutants FILE ...]"""
import json, pathlib, re, sys
MAX_PER_TEMPLATE = 1
BOUNDARY = re.compile(r"(^|-)(wrong|edge|exact|limit)(-|$)")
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
for d in sorted(cases_dir.glob("ps5m-*")):
    c = json.loads((d / "case.json").read_text())
    cid = c["id"]
    out = (d / "expected" / "stdout").read_bytes().decode("utf-8", "replace")
    fn = c["function"]["rust_op"]
    if BOUNDARY.search(cid[len("ps5m-"):]) or cid.startswith("ps5m-confirm-"):
        kept.add(cid)
    key = (fn, c.get("defect"), tuple(arcs.get(cid, [])), template(out))
    groups.setdefault(key, []).append(cid)
for ids in groups.values():
    kept.update(ids[:MAX_PER_TEMPLATE])
killers = {}
for f in mut_files:
    for name, ids in json.loads(pathlib.Path(f).read_text()).items():
        ids = [i for i in ids if (cases_dir / i).is_dir()] if isinstance(ids, list) else ids
        if isinstance(ids, list) and ids:
            killers[name] = ids
restored = 0
for name, ids in sorted(killers.items()):
    if not kept.intersection(ids):
        kept.add(sorted(ids)[0])
        restored += 1
out_file.write_text("\n".join(sorted(kept)) + "\n")
print(len(kept), "kept of", sum(len(v) for v in groups.values()), "(", restored, "restored for mutants )")
