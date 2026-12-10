#!/usr/bin/env python3
"""Chooses the kept set of the `p5b1-*` cases of CASESDIR and writes its ids, one per line.
A case is kept, by rule, when
  * it pins a divergence (`defect`), or
  * its label carries a value-level token (`VALUE_LEVEL`): `member` and `nonmember` (every
    governing version, phase, stage, publication status, feedback status and record fact the
    functions compare, and the values that match), `near` (case, padding, a trailing line break, a
    prefix, a suffix, separators and look-alike letters and digits of each member), `falsy` (`None`,
    `0`, `""`, `[]`, `{}`, `False`), `standin` (`True`, `1`, `"1"`), `wrong` (a value of another type
    or a malformed record), `order` (which of two refusals or two header lines comes first), `edge`
    (ids, repository roots, symbolic links, unreadable and non-UTF-8 files, CRLF) or `absent` (a
    missing key, field or header line), or
  * it belongs to a whole family (`WHOLE_FAMILIES`): the `grid-*` rows (the record grid of
    `assert_apply_plan_review_feedback`, the layout grid of `_apply_review_bundle_dir`, the plan
    and implementation grids of the selection, the record grid of the direct content binding),
    whose rows differ only by the record, the layout or the manifest and not by a value token, or
  * it is the first case (by id) of its (function, Python arc set, output template) group, a
    template being the output with every string body and every digit run blanked, or
  * it is the first killer of a mutant that no other kept case kills (`--mutants FILE...`: the
    OUT.json of run_mutants.py over the full set; a fallback, which the committed set does not need).
With `--prune`, the `p5b1-*` case directories of CASESDIR that are not kept are deleted.
Usage: trim.py CASESDIR ARCS.json OUT.txt [--prune] [--mutants FILE ...]"""
import json, pathlib, re, shutil, sys
MAX_PER_TEMPLATE = 1
VALUE_LEVEL = re.compile(r"(^|-)(member|nonmember|near|falsy|standin|wrong|order|edge|absent)(-|$)")
WHOLE_FAMILIES = re.compile(r"^p5b1-[a-z]+-grid-")
args = sys.argv[1:]
mut_files = []
prune = "--prune" in args
args = [a for a in args if a != "--prune"]
if "--mutants" in args:
    i = args.index("--mutants")
    mut_files, args = args[i + 1:], args[:i]
cases_dir, arcs_file, out_file = map(pathlib.Path, args)
arcs = json.loads(arcs_file.read_text())


def decoded(text):
    """`text` unchanged unless it is a `#json` frame holding a dumped `state` (none of this
    slice's ops answers one; kept from the slice 5q tool)."""
    head, _, body = text.partition("\n")
    if head != "#json":
        return text
    try:
        value = json.loads(body)
        if isinstance(value, dict) and isinstance(value.get("state"), str):
            value["state"] = json.loads(value["state"])
        return head + "\n" + json.dumps(value)
    except ValueError:
        return text


def template(text):
    text = decoded(text)
    text = re.sub(r'"(?:[^"\\]|\\.)*"', '""', text)
    text = re.sub(r"'(?:[^'\\]|\\.)*'", "''", text)
    return re.sub(r"\d+", "N", text)


kept, groups = set(), {}
for d in sorted(cases_dir.glob("p5b1-*")):
    c = json.loads((d / "case.json").read_text())
    cid = c["id"]
    label = cid.split("-", 2)[2]
    out = (d / "expected" / "stdout").read_bytes().decode("utf-8", "replace")
    fn = c["function"]["rust_op"]
    if c.get("defect") or VALUE_LEVEL.search(label) or WHOLE_FAMILIES.match(cid):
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
        print("restored for", name, sorted(ids)[0])
out_file.write_text("\n".join(sorted(kept)) + "\n")
if prune:
    for d in sorted(cases_dir.glob("p5b1-*")):
        if d.name not in kept:
            shutil.rmtree(d)
print(len(kept), "kept of", sum(len(v) for v in groups.values()), "(", restored, "restored for mutants )")
