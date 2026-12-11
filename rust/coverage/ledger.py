#!/usr/bin/env python3
"""Generate the per-test-class coverage ledger, docs/rust-port/COVERAGE.md.

Standard library only. The frozen Python test modules are read with `ast`, never imported.

    python3 rust/coverage/ledger.py            # print the ledger
    python3 rust/coverage/ledger.py --write    # rewrite docs/rust-port/COVERAGE.md
    python3 rust/coverage/ledger.py --check    # exit 1 when the committed ledger is stale

The universe is every top-level class with `test*` methods in the `scripts/*_test.py` modules.
Each class gets a category (by name and content) and a verdict, in this order of precedence:

1. a manual verdict from `verdicts.toml` (each with a reason);
2. `mirrored`: the class is named in a Rust source, a port tool or a port document, outside a
   "Not mirrored" list (the files are cited);
3. `not-ported`: a generator, backlog or retention class, or a class whose only functions without a
   parity case are the fingerprint generator half;
4. `exempt-candidate`: doc-text, live-repository, or the test harness's own tests;
5. `function-covered`: every function of a ported module the class references has a parity case
   (D-004's per-public-function criterion; a static proxy, see the ledger's "Method");
6. `needs-verdict`: none of the above.
"""
from __future__ import annotations

import argparse
import ast
import collections
import json
import os
import re
import subprocess
import sys
import tomllib

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))

LEDGER_PATH = "docs/rust-port/COVERAGE.md"
VERDICTS_PATH = "rust/coverage/verdicts.toml"
CASES_DIR = "rust/parity/cases"
SCRIPTS_DIR = "scripts"

# Where a test class counts as "named" (git-tracked files under these roots). One constant, so
# that refactor B2's document split is a one-line change here.
EVIDENCE_ROOTS = ("rust", "docs/rust-port")
EVIDENCE_EXCLUDE_PREFIXES = (CASES_DIR + "/", "rust/coverage/", LEDGER_PATH)
EVIDENCE_SUFFIXES = (".rs", ".md", ".py", ".toml")
MAX_EVIDENCE_BYTES = 5_000_000
MAX_CITED = 4

# The ported (or partly ported) modules whose functions a test class can reference.
MODULES = (
    "workflow_state",
    "workflow_fingerprint",
    "workflow_protocol",
    "workflow_gate_policy",
    "workflow_forge",
    "workflow_backlog",
    "workflow_retention",
)

# The fingerprint generator half (PHASE0-STEP7 section 7, slices FG1 to FG3): not ported.
FINGERPRINT_GENERATOR_HALF_PREFIXES = ("write_manifest_with_verified_identifiers",)
FINGERPRINT_GENERATOR_HALF = (
    "_collect_sections",
    "finalize_bundle_generation",
    "finalize_staged_plan_bundle_generation",
    "_closing_bundle_generation_check",
    "_consumed_plan_review_content_ids_of",
    "write_changes_since_review",
    "_plan_stage_changes",
    "_implementation_stage_changes",
    "read_stage_baseline",
    "_read_stage_baseline_checked",
    "main",
)

# A module's command-line entry points, covered by its command-line cases (those with a Rust side).
CLI_ENTRY_POINTS = ("main", "run")

DOC_NAME = re.compile(
    r"Command|Conformance|Wording|Text|Document|Specification|Sentence|Listing|Prose|Guide|Readme"
    r"|Docs?\b|Agreement",
    re.I,
)
CATEGORIES = ("behaviour", "doc-text", "generator", "backlog", "retention", "live-repo")
VERDICTS = ("mirrored", "function-covered", "not-ported", "exempt-candidate", "needs-verdict")
NOT_MIRRORED_START = re.compile(r"^\s*(?:-\s+)?Not mirrored, and why:")
WORD = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


class LedgerError(Exception):
    pass


def _read(rel):
    with open(os.path.join(ROOT, rel), encoding="utf-8", errors="replace") as fh:
        return fh.read()


# ---------------------------------------------------------------------------------------------
# Evidence: where a class name is mentioned.


def _evidence_files():
    out = subprocess.run(
        ["git", "ls-files", "-z", "--", *EVIDENCE_ROOTS],
        cwd=ROOT,
        check=True,
        capture_output=True,
    ).stdout.decode("utf-8", "surrogateescape")
    files = []
    for rel in out.split("\0"):
        if not rel or not rel.endswith(EVIDENCE_SUFFIXES):
            continue
        if rel.startswith(EVIDENCE_EXCLUDE_PREFIXES):
            continue
        path = os.path.join(ROOT, rel)
        if not os.path.isfile(path) or os.path.getsize(path) > MAX_EVIDENCE_BYTES:
            continue
        files.append(rel)
    return sorted(files)


def _markdown_split(text):
    """Return (mirrored_words, not_mirrored_words) of a Markdown file.

    A "Not mirrored, and why:" list runs from its line to the next heading or to the first
    non-blank, non-list, unindented line after a blank line."""
    yes, no = set(), set()
    inside = False
    blank = False
    for line in text.splitlines():
        if NOT_MIRRORED_START.match(line):
            inside = True
            blank = False
            no.update(WORD.findall(line))
            continue
        if inside:
            if line.startswith("#"):
                inside = False
            elif not line.strip():
                blank = True
            elif blank and not line.startswith((" ", "-", "*", "\t")):
                inside = False
            else:
                blank = False
        (no if inside else yes).update(WORD.findall(line))
    return yes, no


def collect_mentions():
    """Map word -> (files naming it, files naming it only inside "Not mirrored" lists)."""
    named = collections.defaultdict(set)
    not_mirrored = collections.defaultdict(set)
    for rel in _evidence_files():
        text = _read(rel)
        if rel.endswith(".md"):
            yes, no = _markdown_split(text)
        else:
            yes, no = set(WORD.findall(text)), set()
        for w in yes:
            named[w].add(rel)
        for w in no - yes:
            not_mirrored[w].add(rel)
    return named, not_mirrored


# ---------------------------------------------------------------------------------------------
# Parity cases: which module functions have one.


def collect_case_functions():
    """Return the set of Python function names with at least one parity function case, and the
    set of modules with command-line cases."""
    names = set()
    cli_modules = set()
    base = os.path.join(ROOT, CASES_DIR)
    for d in sorted(os.listdir(base)):
        p = os.path.join(base, d, "case.json")
        if not os.path.isfile(p):
            continue
        with open(p, encoding="utf-8") as fh:
            case = json.load(fh)
        if case.get("kind") == "function":
            fn = case["function"]
            py = fn["python"]
            mod, _, name = py.rpartition(".")
            if mod == "parity_wrappers":
                # `<slice>_<function>`: the wrapper's own name less its slice prefix.
                names.add(name.split("_", 1)[1] if "_" in name else name)
            else:
                names.add(name)
            op = fn.get("rust_op")
            if op:
                names.add(op.rpartition(".")[2])
        elif case.get("kind") == "cli" and case.get("argv", {}).get("rust"):
            argv = case["argv"].get("python") or []
            for a in argv[:3]:
                m = re.search(r"(workflow_[a-z_]+)\.py$", str(a))
                if m:
                    cli_modules.add(m.group(1))
    return names, cli_modules


RUST_FN = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)")
MIN_STRIPPED_NAME = 5


def collect_rust_fns():
    """The names of the Rust functions defined under rust/crates (git-tracked `.rs` files)."""
    out = subprocess.run(
        ["git", "ls-files", "-z", "--", "rust/crates"], cwd=ROOT, check=True, capture_output=True
    ).stdout.decode("utf-8", "surrogateescape")
    names = set()
    for rel in out.split("\0"):
        if rel.endswith(".rs"):
            names.update(RUST_FN.findall(_read(rel)))
    return names


def _rust_port(name, rust_fns):
    """True when a Rust function of the same name, or of the name less its leading underscores,
    exists, and that name is not a short, generic word (`run`, `fn`)."""
    bare = name.lstrip("_")
    if len(bare) < MIN_STRIPPED_NAME:
        return False
    return name in rust_fns or bare in rust_fns


def module_defs():
    defs = {}
    for m in MODULES:
        tree = ast.parse(_read(f"{SCRIPTS_DIR}/{m}.py"))
        defs[m] = {
            n.name
            for n in tree.body
            if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))
        }
    return defs


# ---------------------------------------------------------------------------------------------
# Test classes.


def _aliases(tree):
    alias = {}
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for a in node.names:
                if a.name in MODULES:
                    alias[a.asname or a.name] = a.name
    return alias


def _class_facts(cls, alias, defs):
    used = set()
    generator = False
    for x in ast.walk(cls):
        if isinstance(x, ast.Attribute) and isinstance(x.value, ast.Name) and x.value.id in alias:
            m = alias[x.value.id]
            if x.attr in defs[m]:
                used.add((m, x.attr))
        elif isinstance(x, ast.Constant) and isinstance(x.value, str) and "prepare-ai-review" in x.value:
            generator = True
    return used, generator


def _category(name, used, generator):
    cat = "behaviour"
    if DOC_NAME.search(name):
        cat = "doc-text"
    if generator or "PrepareAiReviewSh" in name:
        cat = "generator"
    if name.startswith("Backlog") or any(m == "workflow_backlog" for m, _ in used):
        cat = "backlog"
    if name.startswith("Retention") or any(m == "workflow_retention" for m, _ in used):
        cat = "retention"
    if "RealRepository" in name or "Live" in name or "RealMilestone" in name:
        cat = "live-repo"
    return cat


def collect_classes(defs):
    rows = []
    for f in sorted(os.listdir(os.path.join(ROOT, SCRIPTS_DIR))):
        if not f.endswith("_test.py"):
            continue
        tree = ast.parse(_read(f"{SCRIPTS_DIR}/{f}"))
        alias = _aliases(tree)
        for n in tree.body:
            if not isinstance(n, ast.ClassDef):
                continue
            tests = [
                m for m in n.body
                if isinstance(m, (ast.FunctionDef, ast.AsyncFunctionDef)) and m.name.startswith("test")
            ]
            if not tests:
                continue
            used, generator = _class_facts(n, alias, defs)
            # Functions only: a capitalized def is an exception or another class.
            fns = sorted({(m, a) for m, a in used if not a[0].isupper()})
            rows.append(
                dict(
                    module=f,
                    cls=n.name,
                    tests=len(tests),
                    category=_category(n.name, used, generator),
                    fns=fns,
                )
            )
    return rows


# ---------------------------------------------------------------------------------------------
# Verdicts.


def load_manual(path=None):
    path = path or os.path.join(ROOT, VERDICTS_PATH)
    with open(path, "rb") as fh:
        data = tomllib.load(fh)
    out = {}
    for key, entry in sorted(data.items()):
        if not isinstance(entry, dict):
            raise LedgerError(f"{VERDICTS_PATH}: {key!r} is not a table")
        verdict = entry.get("verdict")
        reason = (entry.get("reason") or "").strip()
        if verdict not in VERDICTS:
            raise LedgerError(f"{VERDICTS_PATH}: {key!r}: unknown verdict {verdict!r}")
        if not reason:
            raise LedgerError(f"{VERDICTS_PATH}: {key!r}: a manual verdict needs a reason")
        if "\n" in reason or "|" in reason:
            raise LedgerError(f"{VERDICTS_PATH}: {key!r}: the reason must be one line without '|'")
        out[key] = dict(verdict=verdict, reason=reason)
    return out


def _cite(files):
    files = sorted(files)
    shown = ", ".join(f"`{p}`" for p in files[:MAX_CITED])
    more = len(files) - MAX_CITED
    return shown + (f" (+{more} more)" if more > 0 else "")


def _fn_list(fns):
    return ", ".join(f"`{a}`" for _, a in fns)


def decide(row, named, not_mirrored, case_fns, cli_modules, rust_fns, manual, shared):
    verdict, evidence = _computed(row, named, not_mirrored, case_fns, cli_modules, rust_fns, shared)
    entry = manual.get(f"{row['module']}::{row['cls']}")
    if entry is None:
        return verdict, evidence
    return entry["verdict"], f"manual: {entry['reason']} (computed: {verdict}, {evidence})"


def _computed(row, named, not_mirrored, case_fns, cli_modules, rust_fns, shared):
    cls = row["cls"]
    with_case = [
        (m, a) for m, a in row["fns"]
        if a in case_fns or (a in CLI_ENTRY_POINTS and m in cli_modules)
    ]
    port_only = [u for u in row["fns"] if u not in with_case and _rust_port(u[1], rust_fns)]
    uncovered = [u for u in row["fns"] if u not in with_case and u not in port_only]
    row["uncovered"] = uncovered
    if named.get(cls):
        text = "named in " + _cite(named[cls])
        others = sorted(m for m in shared.get(cls, ()) if m != row["module"])
        if others:
            text += " (the name is shared with " + ", ".join(f"`{m}`" for m in others) + ")"
        return "mirrored", text
    cat = row["category"]
    if cat in ("generator", "backlog", "retention"):
        component = {"generator": "the bundle generator", "backlog": "workflow_backlog",
                     "retention": "workflow_retention"}[cat]
        return "not-ported", component
    if uncovered and all(
        m == "workflow_fingerprint"
        and (a in FINGERPRINT_GENERATOR_HALF or a.startswith(FINGERPRINT_GENERATOR_HALF_PREFIXES))
        for m, a in uncovered
    ):
        return "not-ported", "the fingerprint generator half: " + _fn_list(uncovered)
    if cat == "doc-text":
        return "exempt-candidate", "doc-text: checks command or document text"
    if cat == "live-repo":
        return "exempt-candidate", "live-repo: reads this repository's own history"
    if row["module"] == "workflow_test_harness_test.py":
        return "exempt-candidate", "tests the Python test harness itself"
    if row["fns"] and not uncovered:
        text = "case: " + _fn_list(with_case) if with_case else ""
        if port_only:
            text += ("; " if text else "") + "ported, no own case: " + _fn_list(port_only)
        return "function-covered", text
    note = []
    if uncovered:
        note.append("no parity case: " + _fn_list(uncovered))
    else:
        note.append("references no function of a ported module")
    if not_mirrored.get(cls):
        note.append("listed as not mirrored in " + _cite(not_mirrored[cls]))
    return "needs-verdict", "; ".join(note)


def build():
    defs = module_defs()
    rows = collect_classes(defs)
    named, not_mirrored = collect_mentions()
    case_fns, cli_modules = collect_case_functions()
    rust_fns = collect_rust_fns()
    manual = load_manual()
    keys = {f"{r['module']}::{r['cls']}" for r in rows}
    stale = sorted(set(manual) - keys)
    if stale:
        raise LedgerError(f"{VERDICTS_PATH}: no such test class: {', '.join(stale)}")
    shared = collections.defaultdict(set)
    for r in rows:
        shared[r["cls"]].add(r["module"])
    for r in rows:
        r["verdict"], r["evidence"] = decide(
            r, named, not_mirrored, case_fns, cli_modules, rust_fns, manual, shared
        )
    return rows


# ---------------------------------------------------------------------------------------------
# Rendering.


def _short(module):
    return module[len("workflow_"):-len("_test.py")] if module.startswith("workflow_") else module


def _cell(rows):
    if not rows:
        return "-"
    return f"{len(rows)} / {sum(r['tests'] for r in rows)}"


def _summary(rows, key, values, title):
    out = [f"| {title} | classes / tests | " + " | ".join(VERDICTS) + " |",
           "|---|---|" + "---|" * len(VERDICTS)]
    for v in values:
        sel = [r for r in rows if r[key] == v]
        if not sel:
            continue
        out.append(f"| {v} | {_cell(sel)} | "
                   + " | ".join(_cell([r for r in sel if r["verdict"] == x]) for x in VERDICTS) + " |")
    out.append(f"| **total** | {_cell(rows)} | "
               + " | ".join(_cell([r for r in rows if r["verdict"] == x]) for x in VERDICTS) + " |")
    return out


def render(rows):
    modules = sorted({r["module"] for r in rows})
    lines = [
        "# Test-coverage ledger: the frozen Python test classes against the Rust port",
        "",
        "> GENERATED by `rust/coverage/ledger.py` from `scripts/*_test.py`, the parity cases, the Rust",
        "> sources and port documents, and the manual verdicts in `rust/coverage/verdicts.toml`. Do not",
        "> edit by hand: run `python3 rust/coverage/ledger.py --write`. `rust/coverage/test_ledger.py`",
        "> fails when this file is stale.",
        "",
        "**What this ledger is not.** The owner has not yet decided what \"covered\" means for cutover",
        "criterion (c) (Q-O5): whether D-004's per-public-function coverage counts, and which",
        "exemptions (command and document text, live-repository tests, Python against older Python, the",
        "test harness's own tests) apply. The ledger records evidence per test class. It does not",
        "declare the criterion met, and a verdict below is not an owner decision.",
        "",
        "## Method",
        "",
        "- **Universe:** every top-level class with `test*` methods (own methods, not inherited) in the",
        "  `scripts/*_test.py` modules.",
        "- **Category** (by class name and body): `generator` (names `prepare-ai-review.sh`), `backlog`",
        "  and `retention` (named so or referencing those modules), `doc-text` (Command, Conformance,",
        "  Wording, Text, Document, ... in the name), `live-repo` (RealRepository, Live, RealMilestone),",
        "  else `behaviour`.",
        "- **Verdict**, first match wins:",
        "  1. a manual verdict (`rust/coverage/verdicts.toml`, with a reason; the computed one is kept",
        "     in the evidence);",
        "  2. `mirrored`: the class name appears in a git-tracked `.rs`, `.md`, `.py` or `.toml` file",
        "     under " + ", ".join(f"`{p}/`" for p in EVIDENCE_ROOTS) + " (the cases and this ledger",
        "     excluded), outside a \"Not mirrored, and why:\" list;",
        "  3. `not-ported`: a generator, backlog or retention class, or a class whose only functions",
        "     without a case are the fingerprint generator half;",
        "  4. `exempt-candidate`: doc-text, live-repo, or the test harness's own tests;",
        "  5. `function-covered`: every function of a ported module the class body references as",
        "     `alias.function` has a parity function case, matched by name (the case's Python function,",
        "     its wrapper name less the slice prefix, or its Rust op's last segment; `main` and `run`",
        "     when the module has command-line cases with a Rust side). A function with no case of",
        "     its own but a Rust function of the same name (leading underscores dropped, at least",
        f"     {MIN_STRIPPED_NAME} characters left) counts as ported under D-004's slice exit, and is",
        "     listed apart as \"ported, no own case\";",
        "  6. `needs-verdict`: none of the above.",
        "- **Known limits of `function-covered`:** it says the class's functions are ported, not that",
        "  the class's scenarios are mirrored, and it matches by name across modules (both optimistic).",
        "  It reads the class body only, not the test module's helpers or base classes, nor functions",
        "  patched or named in strings: a class working through helpers shows \"references no",
        "  function of a ported module\" (pessimistic) or misses a helper's unported function",
        "  (optimistic).",
        "- **Known limits of `mirrored`:** a mention outside a \"Not mirrored\" list counts, whatever",
        "  the sentence says (\"waits for slice P9\", \"its other half is ...\"), and names are matched",
        "  without their module: a name two modules share is flagged in the evidence.",
        "",
        "## Summary by module",
        "",
        *_summary([dict(r, m=_short(r["module"])) for r in rows], "m",
                  [_short(m) for m in modules], "module"),
        "",
        "## Summary by category",
        "",
        *_summary(rows, "category", CATEGORIES, "category"),
        "",
        "## Needs a verdict",
        "",
    ]
    nv = [r for r in rows if r["verdict"] == "needs-verdict"]
    if nv:
        for m in modules:
            names = [r["cls"] for r in nv if r["module"] == m]
            if names:
                lines.append(f"- `{m}`: " + ", ".join(f"`{n}`" for n in names))
    else:
        lines.append("None.")
    lines += ["", "## Classes", ""]
    for m in modules:
        lines += [f"### `{m}`", "", "| class | tests | category | verdict | evidence |",
                  "|---|---|---|---|---|"]
        for r in rows:
            if r["module"] == m:
                lines.append(f"| `{r['cls']}` | {r['tests']} | {r['category']} | {r['verdict']} "
                             f"| {r['evidence']} |")
        lines.append("")
    return "\n".join(lines).rstrip("\n") + "\n"


def generate():
    return render(build())


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    g = ap.add_mutually_exclusive_group()
    g.add_argument("--write", action="store_true", help=f"rewrite {LEDGER_PATH}")
    g.add_argument("--check", action="store_true", help=f"exit 1 when {LEDGER_PATH} is stale")
    args = ap.parse_args(argv)
    try:
        text = generate()
    except LedgerError as e:
        print(f"ledger: {e}", file=sys.stderr)
        return 2
    path = os.path.join(ROOT, LEDGER_PATH)
    if args.write:
        with open(path, "w", encoding="utf-8", newline="\n") as fh:
            fh.write(text)
        return 0
    if args.check:
        try:
            current = _read(LEDGER_PATH)
        except FileNotFoundError:
            current = None
        if current != text:
            print(f"ledger: {LEDGER_PATH} is stale; run python3 {os.path.relpath(__file__, ROOT)} --write",
                  file=sys.stderr)
            return 1
        return 0
    sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
