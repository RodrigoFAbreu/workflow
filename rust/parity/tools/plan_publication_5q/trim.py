#!/usr/bin/env python3
"""Chooses the kept set of the `ps5q-*` cases of CASESDIR and writes its ids, one per line.
A case is kept, by rule, when
  * it pins a divergence (`defect`), or
  * its label carries a value-level token (`VALUE_LEVEL`): `member` and `nonmember` (every known
    phase against both governing branches and the direct call, every version the functions
    compare, the review content ids that match), `near` (case, padding, a leading or trailing
    newline, a trailing tab, CRLF, NUL or no-break space, a prefix, a suffix, an extension,
    separators and lookalike digits of each member), `falsy` (`None`, `0`, `""`, `[]`, `{}`,
    `False`), `standin` (`True`, `1`, `"1"` and the other values `==` or hashing could confuse
    with a member), `wrong` (a value of another type or a malformed record), `order` (which of two
    refusals comes first), `edge` (wide and negative integers, empty, padded and quoted ids and
    times), `absent` (a missing key or keyword), `hit` and `miss` (the consumed history, the
    legacy marker and the idempotence test each way), `noop` (the idempotent publication) or
    `deep`/`deepcopy` (a depth either side of the writer's and the copy's limits), or
  * it belongs to a whole family (`WHOLE_FAMILIES`): the `record-*` cases (each record kind at each
    plan-stage phase, on both functions and the `"1"` branch) and the `grid-*` rows of the three
    plan-stage phases (`PLANNING`, `REVISING_PLAN`, `AMENDING_PLAN`), where the record is read and
    the phase and the record decide the outcome; the grid rows at every other phase are refused
    before the record is read (or never read it) and are kept only as the first of their group, or
  * it is the first case (by id) of its (function, Python arc set, output template) group, a
    template being the output with every string body and every digit run blanked (the state a
    `{same, state}` frame carries decoded first, so its `null`, `true`, `false` and numbers are
    seen), or
  * it is the first killer of a mutant that no other kept case kills (`--mutants FILE...`: the
    OUT.json of run_mutants.py over the full set; a fallback, which the committed set does not need).
With `--prune`, the `ps5q-*` case directories of CASESDIR that are not kept are deleted.
Usage: trim.py CASESDIR ARCS.json OUT.txt [--prune] [--mutants FILE ...]"""
import json, pathlib, re, shutil, sys
MAX_PER_TEMPLATE = 1
VALUE_LEVEL = re.compile(r"(^|-)(member|nonmember|near|falsy|standin|wrong|order|edge|absent|hit|miss|noop|deep|deepcopy)(-|$)")
WHOLE_FAMILIES = re.compile(r"^ps5q-(publish|twostage)-(record-|grid-v\d+-(planning|revising-plan|amending-plan)-)")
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
    """`text`, a `#json` frame whose `state` is a dumped state (both functions answer
    `{same, state}`) with that state decoded, so its `null`, `true`, `false` and numbers are
    seen by the template rather than blanked inside one string."""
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
for d in sorted(cases_dir.glob("ps5q-*")):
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
    for d in sorted(cases_dir.glob("ps5q-*")):
        if d.name not in kept:
            shutil.rmtree(d)
print(len(kept), "kept of", sum(len(v) for v in groups.values()), "(", restored, "restored for mutants )")
