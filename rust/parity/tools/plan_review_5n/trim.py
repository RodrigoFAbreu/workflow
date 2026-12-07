#!/usr/bin/env python3
"""Chooses the kept set of the `ps5n-*` cases of CASESDIR and writes its ids, one per line.
A case is kept when it is
  * a pinning case (`defect`), or
  * a value-level case: its label names a wrong type, a falsy or boundary value, or a near miss
    (`VALUE_LEVEL`: a trailing or leading space or newline, case, a prefix, `true`/`false`/`zero`/
    `null`/`empty`, an absent or missing key, a short or non-hex id, an `int`/`str`/`list`/`dict`
    stand-in, a big or negative number, a quote or a non-ASCII id, an order or a depth). A tracer sees which way a branch went, not the value that
    took it, so these are kept by name; or
  * hand-kept (`KEEP`): the only killers of a mutant among the cases the rules above drop, or
  * one of the first MAX_PER_TEMPLATE cases (by id) of its (function, Python arc set, output
    template) group, a template being the output with every string body and every digit run blanked, or
  * the first killer of a mutant that no other kept case kills (`--mutants FILE...`: the OUT.json of
    run_mutants.py over the full set).
Deterministic: the same cases, arcs and mutant results give the same kept set.
Usage: trim.py CASESDIR ARCS.json OUT.txt [--mutants FILE ...]"""
import json, pathlib, re, sys
MAX_PER_TEMPLATE = 1
VALUE_LEVEL = re.compile(
    r"(^|-)(wrong|near|trail|lead|upper|lower|title|case|prefix|falsy|zero|false|true|null|none|empty|nl"
    r"|space|str|int|list|dict|big|negative|int64|uint64|digits|quote|unicode|order|deep|first|last"
    r"|before|after|equal|below|above|one|absent|missing|not-hex|short)(-|$)")
# The cases that alone kill a mutant the other rules let through (the mutant in the comment).
KEEP = {
    "ps5n-pre-phase-awaiting-manual-external-plan-review",  # pre-phase-any-ready
    "ps5n-record-approve-legacy-ledger-keys",  # rec-approve-ledger-merged
    "ps5n-record-revise-mirror-absent",  # rec-revise-revision-subscript
    "ps5n-marker-amending-open-second",  # mk-entry-first
    "ps5n-bind-ready-local-bound-same-other-bundle",  # bd-noop-bundle-too
    "ps5n-bind-published-other-revision",  # bd-published-id-only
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
    text = re.sub(r"'(?:[^'\\]|\\.)*'", "''", text)
    return re.sub(r"\d+", "N", text)


kept, groups = set(), {}
for d in sorted(cases_dir.glob("ps5n-*")):
    c = json.loads((d / "case.json").read_text())
    cid = c["id"]
    label = cid.split("-", 2)[2]
    out = (d / "expected" / "stdout").read_bytes().decode("utf-8", "replace")
    fn = c["function"]["rust_op"]
    if c.get("defect") or VALUE_LEVEL.search(label) or cid in KEEP:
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
