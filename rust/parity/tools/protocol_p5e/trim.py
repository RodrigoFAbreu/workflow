#!/usr/bin/env python3
"""Choose the kept case set of slice P5e. Usage: trim.py CASESDIR ARCS.json MUT.json OUT.json
(CASESDIR the full set, ARCS.json the output of arcs.py on it, MUT.json the output of
run_mutants.py on it, OUT.json the kept ids.)

The P5a trim's rules, over the `protocol-p5e-*` cases: every boundary-value case (the value token
its label names, a whole word of the label: `null`, `int`, `list`, `empty`, `upper`, `uppercase`,
`lower`, `lowercase`, `multibyte`, `str`, `zero`, `absent`, `crlf`, `short`, `space`, `mixed`,
`false`, `utf8`, `flat`; a chmod map; a register entry (`defect`); an `input/` tree; a fixture file
that is empty or not UTF-8); every CLI case; every case of a WHOLE_FAMILIES grid (each
pair rows 22-30 cover, each row's match at every pair it covers, the snapshot cases of the P5e
checklist), which the one-per-output rule would collapse; of the other cases one
per (function, arc set, output template: SHAs, quoted strings and numbers blanked) and at most three
per (function, output template); then whatever an arc or a mutant needs."""
import json, pathlib, re, sys
from collections import Counter
cases_dir = pathlib.Path(sys.argv[1])
arcs = json.load(open(sys.argv[2])); muts = json.load(open(sys.argv[3]))
arcs.pop("rust-missing", None)
FNS = ["decide", "op-next-action", "evaluate", "e2e"]
WHOLE_FAMILIES = [
    ("decide", re.compile(r"pair-")),
    ("decide", re.compile(r"row-22-(no-approval|stale|drifted|unreachable)-")),
    ("decide", re.compile(r"row-23-(c1|c2|complete|registry-less|self-reviewing-outstanding)-")),
    ("decide", re.compile(r"row-25-block-")),
    ("decide", re.compile(r"row-27-(approve|revise)-")),
    ("decide", re.compile(r"row-30-")),
    ("decide", re.compile(r"snapshot-")),
]
TOKENS = {"null", "int", "list", "empty", "upper", "uppercase", "lower", "lowercase", "multibyte", "str", "zero",
          "absent", "crlf", "short", "space", "mixed", "utf8", "false", "flat"}


def fn_of(cid):
    rest = cid[len("protocol-p5e-"):]
    return max((f for f in FNS if rest.startswith(f + "-")), key=len)


def label_of(cid):
    return cid[len("protocol-p5e-" + fn_of(cid) + "-"):]


def is_boundary(cid, c, d):
    if c.get("chmod") or c.get("defect") or c.get("cwd_tree"):
        return True
    if set(label_of(cid).split("-")) & TOKENS:
        return True
    for files in [commit["files"] for commit in (c.get("repo") or {}).get("commits", [])] + [
            (c.get("repo") or {}).get(k, {}) for k in ("unstaged", "untracked")]:
        for rel, content in files.items():
            if content == "" or (isinstance(content, dict) and not rel.endswith(".tar.gz")):
                return True
    return False


info = {}
for d in sorted(cases_dir.glob("protocol-p5e-*")):
    c = json.loads((d / "case.json").read_text())
    info[c["id"]] = (c, d, (d / "expected" / "stdout").read_bytes())


def rust_missing(c):
    if c["kind"] == "cli":
        return c["argv"]["rust"] is None
    return c["function"]["rust_shim"] is None


boundary = {cid for cid, (c, d, _) in info.items() if is_boundary(cid, c, d)}
always = {cid for cid, (c, d, _) in info.items() if rust_missing(c) or c["kind"] == "cli"}
families = {cid for cid in info if any(f == fn_of(cid) and rx.match(label_of(cid)) for f, rx in WHOLE_FAMILIES)}
kept = boundary | always | families


def template(out):
    t = out.decode("utf-8", "replace")
    t = re.sub(r"[0-9a-f]{40,64}", "SHA", t)
    t = re.sub(r"'(?:[^'\\]|\\.)*'", "''", t)
    t = re.sub(r'"(?:[^"\\]|\\.)*"', '""', t)
    return re.sub(r"\d+", "N", t)


ordinary = sorted(cid for cid in info if cid not in kept)
first = {}
for cid in ordinary:
    first.setdefault((fn_of(cid), tuple(arcs.get(cid, [])), template(info[cid][2])), cid)
groups = {}
for cid in sorted(first.values()):
    groups.setdefault((fn_of(cid), template(info[cid][2])), []).append(cid)
for key, ids in groups.items():
    n = len(ids)
    kept |= {ids[0], ids[n // 2], ids[-1]} if n >= 3 else set(ids)
allarcs = set(a for v in arcs.values() for a in v)


def covered(s):
    return set(a for cid in s for a in arcs.get(cid, []))


uncovered = allarcs - covered(kept)
added_arcs = []
while uncovered:
    best = max((cid for cid in info if cid not in kept), key=lambda cid: (len(set(arcs.get(cid, [])) & uncovered), cid))
    kept.add(best); added_arcs.append(best)
    uncovered -= set(arcs.get(best, []))
added_mut = []
for name, k in sorted(muts.items()):
    if not isinstance(k, list) or not k or set(k) & kept or any(not x.startswith("protocol-p5e-") for x in k):
        continue
    best = sorted(k)[0]
    kept.add(best); added_mut.append((name, best))
print("total", len(info), "boundary", len(boundary), "always", len(always - boundary), "families",
      len(families - boundary - always), "kept", len(kept), "dropped", len(info) - len(kept))
print("added for arcs", added_arcs)
print("added for mutants", added_mut)
print(dict(sorted(Counter(fn_of(cid) for cid in kept).items())))
json.dump(sorted(kept), open(sys.argv[4], "w"))
