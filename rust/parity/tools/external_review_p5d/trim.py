#!/usr/bin/env python3
"""Chooses the kept set of the `p5d-*` cases of CASESDIR and writes its ids, one per line.
A case is kept, by rule, when
  * it is a CLI case (`e2e-*`) or an `evaluate` case (the `(row, function)` calls reached), or
  * its label carries a value-level token (`VALUE_LEVEL`): `member` and `nonmember` (each feedback
    status, review content id, work item, record and bundle field the rows and their condition
    calls compare, and the values that match), `near` (case, padding, a prefix, a suffix and
    look-alike letters of each member), `falsy`, `wrong` (a value of another type or a malformed
    tree), `order` (which of two rows or two refusals answers first), `edge` (ids, empty fields,
    bundle entry names that are not UTF-8), `absent` (a missing field, file or line), the feedback
    file's layouts, cases and encodings (`flat`, `lowercase`, `uppercase`, `crlf`, `cr`, `bom`,
    `empty`) or a field of another type or `null` (`int`, `null`), or
  * it carries a chmod map, a symbolic link or an input file that is empty or not UTF-8, or
  * it belongs to a whole family (`WHOLE_FAMILIES`): the `grid-*` scenarios (every verdict status
    against each binding of the verdict to **B**, the plan gate reachable and not, and the pins),
    the `tg-*` scenarios (the technical gate of rows 33-35 on the fixture: each cause and each
    alternative), the `apply-content-*` scenarios (the `"2.2"` content binding of
    `TestApplyingRows`), the `*-state-file-*` pins and their boundary cases and the `op` family, which
    differ only by the tree and the state, not by a value token, or
  * it is the first case (by id) of its (family, Python arc set, output template) group, a template
    being the output with every string body and every digit run blanked, or
  * it is the first killer of a mutant that no other kept case kills (`--mutants FILE...`: the
    OUT.json of run_mutants.py over the full set).
With `--prune`, the `p5d-*` case directories of CASESDIR that are not kept are deleted.
Usage: trim.py CASESDIR ARCS.json OUT.txt [--prune] [--mutants FILE ...]"""
import json, pathlib, re, shutil, sys
VALUE_LEVEL = re.compile(r"(^|-)(member|nonmember|near|falsy|wrong|order|edge|absent"
                         r"|flat|lowercase|uppercase|crlf|cr|bom|empty|int|null)(-|$)")
WHOLE_FAMILIES = re.compile(r"^p5d-(op-|[a-z]+-((plan|impl|apply)-grid|tg|apply-content|(plan|impl|apply)-state-file)-)")
args = sys.argv[1:]
mut_files = []
prune = "--prune" in args
args = [a for a in args if a != "--prune"]
if "--mutants" in args:
    i = args.index("--mutants")
    mut_files, args = args[i + 1:], args[:i]
cases_dir, arcs_file, out_file = map(pathlib.Path, args)
arcs = json.loads(arcs_file.read_text())


def template(text):
    text = re.sub(r'"(?:[^"\\]|\\.)*"', '""', text)
    text = re.sub(r"'(?:[^'\\]|\\.)*'", "''", text)
    return re.sub(r"\d+", "N", text)


def odd_input(d):
    inp = d / "input"
    for f in inp.rglob("*") if inp.is_dir() else ():
        if f.is_symlink():
            return True
        if f.is_file():
            raw = f.read_bytes()
            if not raw:
                return f.name != ".keep"
            try:
                raw.decode("utf-8")
            except UnicodeDecodeError:
                return True
    return False


kept, groups, total = set(), {}, 0
for d in sorted(cases_dir.glob("p5d-*")):
    c = json.loads((d / "case.json").read_text())
    cid = c["id"]
    total += 1
    fam, label = cid.split("-", 2)[1:]
    if c["kind"] == "cli" or fam == "evaluate" or c.get("chmod") or c["kwargs"].get("setup_entries") \
            or VALUE_LEVEL.search(label) or WHOLE_FAMILIES.match(cid) or odd_input(d):
        kept.add(cid)
        continue
    out = (d / "expected" / "stdout").read_bytes().decode("utf-8", "replace")
    groups.setdefault((fam, tuple(arcs.get(cid, [])), template(out)), []).append(cid)
for ids in groups.values():
    kept.add(ids[0])
restored = 0
for f in mut_files:
    for name, ids in sorted(json.loads(pathlib.Path(f).read_text()).items()):
        ids = [i for i in ids if (cases_dir / i).is_dir()] if isinstance(ids, list) else ids
        if isinstance(ids, list) and ids and not kept.intersection(ids):
            kept.add(sorted(ids)[0])
            restored += 1
            print("restored for", name, sorted(ids)[0])
out_file.write_text("\n".join(sorted(kept)) + "\n")
if prune:
    for d in sorted(cases_dir.glob("p5d-*")):
        if d.name not in kept:
            shutil.rmtree(d)
print(len(kept), "kept of", total, "(", restored, "restored for mutants )")
