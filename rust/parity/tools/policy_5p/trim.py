#!/usr/bin/env python3
"""Chooses the kept set of the `ps5p-*` cases of CASESDIR and writes its ids, one per line. The choice is
made by LABEL (the case id after `ps5p-<function>-`), never by the values a case holds. A case is kept
when
  * its label names one of the value classes of `LABELS` as a whole hyphen-separated word: `member`,
    `nonmember`, `near` (case, a leading or trailing space or newline, a NUL, a prefix, a suffix, the
    tail, a leading character, a separator lookalike, an inner space, a one-element list), `falsy`,
    `standin`, `wrong`, `order`, `absent`, `short`, `not-hex`, `deep`, or one of the single-value words
    `empty`, `negative`, `nul`, `crlf` and `backslash`, or
  * it is one of the revision values of `mark_pr_key_applied` in `KEEP_REVISIONS` (the default of
    `work_item.get("state_revision", 1) + 1` against a falsy, boolean or wide integer revision), or
  * it is the first case (by id) of its (function, defect, Python arc set, output template) group, a
    template being the output with every string body and every digit run blanked, or
  * it is the first killer of a mutant that no other kept case kills (`--mutants FILE...`: the OUT.json
    of run_mutants.py over the full set).
Usage: trim.py CASESDIR ARCS.json OUT.txt [--mutants FILE ...]"""
import json, pathlib, re, sys
LABELS = ("member", "nonmember", "near", "falsy", "standin", "wrong", "order", "absent", "short", "not-hex", "deep",
          "empty", "negative", "nul", "crlf", "backslash")
LABEL = re.compile(r"(^|-)(%s)(-|$)" % "|".join(re.escape(x) for x in LABELS))
FUNCTIONS = ("local-review-audit", "policy-ledger-inputs", "build-policy-evidence", "build-policy-approval-record",
             "assert-policy-still-satisfied", "gate-satisfied-by-trailer", "create-remediation-child-work-item",
             "mark-pr-key-applied")
KEEP_REVISIONS = re.compile(r"^revision-(zero|negative|false|true|big|int64-max|uint64-max)(-already)?$")
args = sys.argv[1:]
mut_files = []
if "--mutants" in args:
    i = args.index("--mutants")
    mut_files, args = args[i + 1:], args[:i]
cases_dir, arcs_file, out_file = map(pathlib.Path, args)
arcs = json.loads(arcs_file.read_text())


def label_of(cid):
    rest = cid[len("ps5p-"):]
    for f in FUNCTIONS:
        if rest.startswith(f + "-"):
            return rest[len(f) + 1:]
    raise SystemExit("no function prefix: " + cid)


def template(text):
    text = re.sub(r'"(?:[^"\\]|\\.)*"', '""', text)
    return re.sub(r"\d+", "N", text)


kept, groups, by_rule = set(), {}, 0
for d in sorted(cases_dir.glob("ps5p-*")):
    c = json.loads((d / "case.json").read_text())
    cid = c["id"]
    label = label_of(cid)
    out = (d / "expected" / "stdout").read_bytes().decode("utf-8", "replace")
    if LABEL.search(label) or KEEP_REVISIONS.match(label):
        kept.add(cid)
        by_rule += 1
    key = (c["function"]["rust_op"], c.get("defect"), tuple(arcs.get(cid, [])), template(out))
    groups.setdefault(key, []).append(cid)
for ids in groups.values():
    kept.add(ids[0])
killers = {}
for f in mut_files:
    for name, ids in json.loads(pathlib.Path(f).read_text()).items():
        if isinstance(ids, list) and ids:
            killers[name] = [i for i in ids if (cases_dir / i).is_dir()]
restored = 0
for name, ids in sorted(killers.items()):
    if ids and not kept.intersection(ids):
        kept.add(sorted(ids)[0])
        restored += 1
out_file.write_text("\n".join(sorted(kept)) + "\n")
print(len(kept), "kept of", sum(len(v) for v in groups.values()), "(", by_rule, "by label,", len(groups), "groups,",
      restored, "restored for mutants )")
