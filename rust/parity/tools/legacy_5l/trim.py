#!/usr/bin/env python3
"""Chooses the kept set of the `ps5l-*` cases of CASESDIR and writes its ids, one per line.
A case is kept when it is
  * a wrong-type or boundary case (its label names `wrong-`, an edge or a limit), or
  * a case of PINNED: a case the arcs of the Python functions cannot tell apart from another (the `arcs.py`
    trace sees the three functions and `build_approval_record`, not the helpers they call), see below, or
  * one of the first MAX_PER_TEMPLATE cases (by id) of its (function, Python arc set, output
    template) group, a template being the output with every string body and every digit run blanked, or
  * the first killer of a mutant that no other kept case kills (`--mutants FILE...`: the OUT.json of
    run_mutants.py over the full set).
Usage: trim.py CASESDIR ARCS.json OUT.txt [--mutants FILE ...]"""
import json, pathlib, re, sys
MAX_PER_TEMPLATE = 1
BOUNDARY = re.compile(r"(^|-)(wrong|edge|exact|limit)(-|$)")
# Kept whatever the arcs say.
PINNED = {
    # `validate_approval_record` tests the confirmation for truthiness (`if not ...`), a branch `arcs.py` does not
    # trace: a falsy value of every type is refused (null, 0, false, an empty list or dict) and a blank string is
    # accepted (a space, a newline); an existing id is refused as such before the record is built, with the
    # confirmation empty
    *("ps5l-import-confirmation-" + n for n in ("null", "zero", "false", "empty-list", "empty-dict", "space", "newline")),
    "ps5l-import-exists-empty-confirmation",
    # the `DIV-NESTING` pins at 600 levels: one case per distinct Rust answer, all of them Python's
    # `RecursionError`, which the template-and-arcs grouping merges
    "ps5l-import-pin-deepcopy-600-bad-work-items", "ps5l-import-pin-deepcopy-600-empty-confirmation",
    "ps5l-import-pin-deepcopy-600-exists", "ps5l-migrate-pin-deepcopy-600-ambiguous",
    "ps5l-migrate-pin-deepcopy-600-list-state", "ps5l-retire-pin-deepcopy-600-bad-revision",
}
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
for d in sorted(cases_dir.glob("ps5l-*")):
    c = json.loads((d / "case.json").read_text())
    cid = c["id"]
    out = (d / "expected" / "stdout").read_bytes().decode("utf-8", "replace")
    fn = c["function"]["rust_op"]
    if BOUNDARY.search(cid[len("ps5l-"):]) or cid in PINNED:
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
