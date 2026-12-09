#!/usr/bin/env python3
"""Choose the kept case set of slice P5a. Usage: trim.py CASESDIR ARCS.json MUT.json OUT.json
(CASESDIR the full set, ARCS.json the output of arcs.py on it, MUT.json the output of
run_mutants.py on it, OUT.json the kept ids.)

The states are arguments here (`decide`, `evaluate`, `_Context`), so every case holds nulls,
bools and zeros in its item's defaults: the boundary rule reads the value token a case's label
names instead (`null`, `none`, `true`, `false`, `zero`, `int`, `big`, `negative`, `empty`,
`multibyte`, `fullwidth`, `space`, `newline`, `list`, `dict`, `upper`, `lower`, `nul`, `quote`,
`utf8`; a path with a trailing slash or under a subdirectory root; a check-order case, `before`),
plus every
case with a chmod map, a symbolic link or an input file that is empty, not UTF-8 or not JSON.

Kept: every boundary-value case; every case whose Rust side is missing (the boundary to a later
slice) and every CLI case; every case of a WHOLE_FAMILIES grid (cases that differ only by the
state or the value they pin: each `(phase, gv)` pair, each pair of rows 5 and 6, each near miss of
the `gv`, the phase, the identity, the id and the default, one `_Context.call` case per catalogue
row), which the one-per-output rule would collapse; of the other cases one per (function, arc set,
output template: SHAs, quoted strings and numbers blanked, since every state's identity differs) and
at most three per (function, output template); then whatever an arc or a mutant needs."""
import json, pathlib, re, sys
from collections import Counter
cases_dir = pathlib.Path(sys.argv[1])
arcs = json.load(open(sys.argv[2])); muts = json.load(open(sys.argv[3]))
arcs.pop("rust-missing", None)
FNS = ["decide", "decision", "op-next-action", "evaluate", "context-call", "context-method", "modules", "gate-blocked", "e2e"]
WHOLE_FAMILIES = [
    ("decide", re.compile(r"pair-")),
    ("decide", re.compile(r"row-5-inconsistent-")),
    ("decide", re.compile(r"row-6-rejected-")),
    ("decide", re.compile(r"gv-not-applicable-")),
    ("decide", re.compile(r"phase-unknown-")),
    ("decide", re.compile(r"identity-")),
    ("decide", re.compile(r"unknown-id-")),
    ("decide", re.compile(r"no-item-default-")),
    ("context-call", re.compile(r"row-[0-9]")),
]
TOKENS = {"null", "none", "true", "false", "zero", "int", "big", "negative", "empty", "multibyte", "fullwidth", "space",
          "newline", "list", "dict", "upper", "lower", "nul", "quote", "utf8", "slash", "subdir", "before"}


def fn_of(cid):
    rest = cid[len("protocol-p5a-"):]
    return max((f for f in FNS if rest.startswith(f + "-")), key=len)


def label_of(cid):
    return cid[len("protocol-p5a-" + fn_of(cid) + "-"):]


def file_boundary(path):
    raw = path.read_bytes()
    if not raw.strip():
        return True
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        return True
    try:
        json.loads(text)
    except ValueError:
        return not path.name.endswith((".md", "REJECTED", "keep", "f-base"))
    return False


def is_boundary(cid, c, d):
    if c.get("chmod") or c.get("defect"):
        return True
    if set(label_of(cid).split("-")) & TOKENS:
        return True
    inp = d / "input"
    if inp.is_dir():
        for f in inp.rglob("*"):
            if f.is_symlink() or (f.is_file() and file_boundary(f)):
                return True
    return False


info = {}
for d in sorted(cases_dir.glob("protocol-p5a-*")):
    c = json.loads((d / "case.json").read_text())
    info[c["id"]] = (c, d, (d / "expected" / "stdout").read_bytes())


def rust_missing(c):
    if c["kind"] == "cli":
        return c["argv"]["rust"] is None
    return c["function"]["rust_shim"] is None


boundary = {cid for cid, (c, d, _) in info.items() if is_boundary(cid, c, d)}
always = {cid for cid, (c, d, _) in info.items() if rust_missing(c) or c["kind"] == "cli" or fn_of(cid) == "modules"}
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
    if not isinstance(k, list) or not k or set(k) & kept or any(not x.startswith("protocol-p5a-") for x in k):
        continue
    best = sorted(k)[0]
    kept.add(best); added_mut.append((name, best))
print("total", len(info), "boundary", len(boundary), "always", len(always - boundary), "families",
      len(families - boundary - always), "kept", len(kept), "dropped", len(info) - len(kept))
print("added for arcs", added_arcs)
print("added for mutants", added_mut)
print(dict(sorted(Counter(fn_of(cid) for cid in kept).items())))
json.dump(sorted(kept), open(sys.argv[4], "w"))
