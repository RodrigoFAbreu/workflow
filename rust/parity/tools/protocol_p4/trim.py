#!/usr/bin/env python3
"""Choose the kept case set of slice P4. Usage: trim.py CASESDIR ARCS.json MUT.json OUT.json
(CASESDIR the full set, ARCS.json the output of arcs.py on it, MUT.json the merged output of
run_mutants.py on it, OUT.json the kept ids.)

Kept: every boundary-value case (a leaf or key anywhere in the arguments that is null, a bool,
a big or negative int, 0, an empty or multibyte or control-character or space-padded string,
an empty container; a top-level argument of the wrong type; an input or live file that is
empty, not UTF-8, non-ASCII, a JSON scalar or empty container, or holds a 4300+ digit number;
a symlink, a chmod map), every divergence case; of the other cases one per (function, arc set,
exact output) and at most three per (function, output template: SHAs, quoted strings and numbers
blanked); every case of a family that enumerates the members of a table or the spellings of one
decision (FAMILIES below: the two phase tables of `_review_bundle`, the spellings of a phase, the spellings
of a `_feedback_file` name), which the one-per-output rule would collapse into one case; then whatever an
arc or a mutant needs."""
import json, pathlib, re, sys
from collections import Counter
cases_dir = pathlib.Path(sys.argv[1])
arcs = json.load(open(sys.argv[2])); muts = json.load(open(sys.argv[3]))
# Families kept whole: the cases of one function whose label matches. Every plan phase gives
# `.ai-review/<id>/current` through the same arcs and every other phase gives `.ai-review/current`, and
# every name that starts with a slash joins the same way, so the output rule alone keeps one case of each.
# The decision is the value (a member of a table, a spelling), so each case pins one value.
FAMILIES = [
    ("review-bundle", re.compile(r"(plan|other)-phase-[a-z-]+$")),
    ("review-bundle", re.compile(r"phase-[a-z-]+$")),
    ("feedback-file", re.compile(r"name-[a-z-]+$")),
]
FNS = ["feedback-file", "review-bundle", "plan-review-inputs", "plan-document", "functional-checklist",
       "artifact-kinds", "op-resolve-artifact"]
SIG = {"feedback-file": (str, str, str, dict), "review-bundle": (str, str, dict), "plan-review-inputs": (str, str, dict),
       "plan-document": (str, str, dict), "functional-checklist": (str, str, dict),
       "op-resolve-artifact": (str, str, str)}


def fn_of(cid):
    rest = cid[len("protocol-p4-"):]
    return max((f for f in FNS if rest.startswith(f + "-")), key=len)


def leaf_boundary(v):
    if v is None or isinstance(v, bool):
        return True
    if isinstance(v, int):
        return v <= 0 or v >= 2 ** 63
    if isinstance(v, str):
        v = re.sub(r"\{\{sha:[^}]*\}\}", "x", v)
        return v == "" or not v.isascii() or any(ord(c) < 32 or ord(c) == 127 for c in v) or v != v.strip()
    if isinstance(v, (list, dict)):
        return not v
    return True


def walk(v):
    yield v
    if isinstance(v, list):
        for x in v:
            yield from walk(x)
    elif isinstance(v, dict):
        for k, x in v.items():
            yield k
            yield from walk(x)


def file_boundary(raw):
    if isinstance(raw, dict):  # {"base64": ...}
        return True
    if isinstance(raw, str):
        raw = raw.encode("utf-8")
    if not raw.strip():
        return True
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        return True
    if not text.isascii() or re.search(r"\d{4300}", text):
        return True
    try:
        v = json.loads(text)
    except ValueError:
        return False
    return not isinstance(v, (dict, list)) or not v


def is_boundary(c, d, fn):
    if c.get("defect") or c.get("chmod"):
        return True
    args = list(c["args"]) + list(c["kwargs"].values())
    if any(leaf_boundary(v) for a in args for v in walk(a)):
        return True
    sig = SIG.get(fn)
    if sig and c["args"]:
        for a, t in zip(c["args"], sig):
            if not isinstance(a, t) or (t is int and isinstance(a, bool)):
                return True
    inp = d / "input"
    if inp.is_dir():
        for f in inp.rglob("*"):
            if f.is_symlink():
                return True
            if f.is_file() and f.suffix == ".json" and file_boundary(f.read_bytes()):
                return True
    repo = c.get("repo") or {}
    for key in ("unstaged", "untracked"):
        for rel, content in (repo.get(key) or {}).items():
            if rel.endswith(".json") and file_boundary(content):
                return True
    return False


info = {}
for d in sorted(cases_dir.glob("protocol-p4-*")):
    c = json.loads((d / "case.json").read_text())
    info[c["id"]] = (c, d, (d / "expected" / "stdout").read_bytes())
def in_family(cid):
    fn = fn_of(cid)
    label = cid[len("protocol-p4-" + fn + "-"):]
    return any(f == fn and rx.match(label) for f, rx in FAMILIES)


boundary = {cid for cid, (c, d, _) in info.items() if is_boundary(c, d, fn_of(cid))}
families = {cid for cid in info if in_family(cid)}
kept = set(boundary) | families


def template(out):
    t = out.decode("utf-8", "replace")
    t = re.sub(r"[0-9a-f]{40}", "SHA", t)
    t = re.sub(r"'(?:[^'\\]|\\.)*'", "''", t)
    return re.sub(r"\d+", "N", t)


# one case per (function, arc set, exact output); then at most three per (function, output template)
ordinary = sorted(cid for cid in info if cid not in boundary)
first = {}
for cid in ordinary:
    first.setdefault((fn_of(cid), tuple(arcs[cid]), info[cid][2]), cid)
groups = {}
for cid in sorted(first.values()):
    groups.setdefault((fn_of(cid), template(info[cid][2])), []).append(cid)
for key, ids in groups.items():
    n = len(ids)
    kept |= {ids[0], ids[n // 2], ids[-1]} if n >= 3 else set(ids)
allarcs = set(a for v in arcs.values() for a in v)
def covered(s): return set(a for cid in s for a in arcs[cid])
uncovered = allarcs - covered(kept)
added_arcs = []
while uncovered:
    best = max((cid for cid in info if cid not in kept), key=lambda cid: (len(set(arcs[cid]) & uncovered), cid))
    kept.add(best); added_arcs.append(best)
    uncovered -= set(arcs[best])
added_mut = []
for name, k in sorted(muts.items()):
    if not isinstance(k, list) or not k or set(k) & kept:
        continue
    best = sorted(k)[0]
    kept.add(best); added_mut.append((name, best))
print("total", len(info), "boundary", len(boundary), "families", len(families - boundary), "kept", len(kept),
      "dropped", len(info) - len(kept))
print("added for arcs", added_arcs)
print("added for mutants", added_mut)
print(dict(sorted(Counter(fn_of(cid) for cid in kept).items())))
json.dump(sorted(kept), open(sys.argv[4], "w"))
