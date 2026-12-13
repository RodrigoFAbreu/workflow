#!/usr/bin/env python3
"""Exhaustive checks (over every code point, or over the constant tables) behind the claims that the
mutants listed in `mutants.EQUIVALENT` change no output of the parity domain. Reads the frozen
`scripts/` (the parity oracle) and CPython's own `str`. Prints one line per claim; exits 1 on any failure.
Usage: prove_equivalent.py"""
import itertools, pathlib, sys
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts())]
sys.dont_write_bytecode = True
import workflow_state as ws
import workflow_fingerprint as fp

ok = True


def claim(name, holds, detail):
    global ok
    ok = ok and holds
    print(("PROVED " if holds else "FAILED ") + name + ": " + detail)


ALL = [chr(c) for c in range(0x110000) if not 0xD800 <= c <= 0xDFFF]

# path-git-ascii-guard-dropped, path-git-case-sensitive's equivalent twin: `parts[0].casefold()` equals
# `.git` or `.ai-review` only for an ASCII part whose lowercase is that name. casefold is a per-code-point
# map, so a string folds to a name iff the folds of its characters concatenate to it.
names = (".git", ".ai-review")
alphabet = set("".join(names))
bad = [c for c in ALL if not c.isascii() and set(c.casefold()) <= alphabet]
ascii_ok = all(c.casefold() == c.lower() for c in ALL if c.isascii())
claim("casefold-names-are-ascii", not bad and ascii_ok,
      "no non-ASCII code point folds into a string over the characters of %r (%d code points checked), and an ASCII "
      "character folds to its lowercase" % (names, len(ALL)))

# the setdefault/insert pairs of the implementation-stage template: a key that is set a second time
# only differs from `setdefault` when the two sets of keys meet
machinery = set(ws._WORKFLOW_MACHINERY_PREFIXES)
shared = set(ws._SHARED_REPOSITORY_PREFIXES)
for kind, other in (("process", "product"), ("product", "process")):
    other_prefixes = set(ws.IMPLEMENTATION_STAGE_DELIVERABLE_PREFIXES[other])
    before_other = set(machinery)
    claim("impl-other-prefixes-disjoint-" + other, not (before_other & other_prefixes),
          "the %s deliverable prefixes %s meet none of the machinery prefixes %s" % (other, sorted(other_prefixes), sorted(machinery)))
    before_shared = machinery | other_prefixes
    claim("impl-shared-prefixes-disjoint-" + kind, not (before_shared & shared),
          "the shared repository prefixes %s meet none of the earlier keys of the %s item" % (sorted(shared), kind))
    before_docs = before_shared | shared
    docs = {ws.WORKFLOW_DOCS_PREFIX, ".workflow-manager/"}
    claim("impl-docs-and-manager-prefixes-disjoint-" + kind, not (before_docs & docs) and len(docs) == 2,
          "%s meet none of the earlier keys of the %s item" % (sorted(docs), kind))

plan_excluded_paths = set(fp.PLAN_STAGE_EXCLUDED_PATHS)
plan_excluded_prefixes = set(fp.PLAN_STAGE_EXCLUDED_PREFIXES)
protected = set(fp.PLAN_STAGE_PROTECTED)
product = set(ws.IMPLEMENTATION_STAGE_DELIVERABLE_PATHS["product"])
claim("plan-protected-not-already-excluded", not (protected & plan_excluded_paths),
      "no plan-stage protected document %s is already an excluded path, so `setdefault` and `insert` agree" % sorted(protected))
claim("plan-prefixes-disjoint", not ({ws.WORKFLOW_DOCS_PREFIX, ".workflow-manager/"} & plan_excluded_prefixes),
      "the workflow docs and manager prefixes are not in the inherited plan-stage excluded prefixes")
claim("product-paths-not-plan-protected", not (product & protected),
      "no product deliverable path %s is a plan-stage protected document, so the second test of the skip never holds" % sorted(product))
claim("product-paths-meet-the-excluded-set", bool(product & plan_excluded_paths),
      "%s are already plan-stage excluded paths, so `setdefault` keeps their older justification (not an equivalence)" % sorted(product & plan_excluded_paths))

# path-empty-allowed, path-absolute-allowed: the empty path and a path with a leading `/` split into an
# empty first segment, which the empty-segment test refuses anyway
alphabet = "/a."
shorts = ["".join(t) for n in range(0, 7) for t in itertools.product(alphabet, repeat=n)]
leading = [r for r in shorts if r == "" or r.startswith("/")]
claim("path-empty-and-absolute-have-an-empty-segment", all("" in r.split("/") for r in leading),
      "%d strings of up to six characters over %r that are empty or start with `/` all split into a part that is empty" % (len(leading), alphabet))

# cfg-first-duplicate: a `backlog` value that is not an object and no `backlog` value both end in `[]`
# (the declaration is `None` or `declaration_invalid`; `declared_paths` answers `[]` for both)
import workflow_backlog as wb
import tempfile, json, os
with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR")) as root:
    os.makedirs(os.path.join(root, "docs/ai-workflow"))
    results = set()
    for body in ({}, {"backlog": None}, {"backlog": 5}, {"backlog": "x"}, {"backlog": []}, {"backlog": [{"file": "f"}]}, {"backlog": True}):
        with open(os.path.join(root, wb.CONFIG_REL), "w") as handle:
            json.dump(body, handle)
        results.add(tuple(wb.declared_paths(root)))
    claim("backlog-not-an-object-is-undeclared", results == {()},
          "an absent, null, int, str, list or bool `backlog` all give `declared_paths == []` (checked by running it)")
sys.exit(0 if ok else 1)
