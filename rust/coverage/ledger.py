#!/usr/bin/env python3
"""Generate the per-test-class coverage ledger, docs/rust-port/COVERAGE.md.

Standard library only. The frozen Python test modules are read with `ast`, never imported.

    python3 rust/coverage/ledger.py            # print the ledger
    python3 rust/coverage/ledger.py --write    # rewrite docs/rust-port/COVERAGE.md
    python3 rust/coverage/ledger.py --check    # exit 1 when the committed ledger is stale

The universe is every top-level class with `test*` methods in the `scripts/*_test.py` modules.
Each class gets a category (a hint from its name, module and body) and a verdict, in this order
of precedence:

1. a manual verdict from `verdicts.toml` (each with a reason; a manual `function-covered` still
   passes the function check);
2. `mirrored`: the class is named in a Rust source, a port tool or a port document in a positive
   sentence: not inside a "Not mirrored" list, not in a sentence that leaves it for later (the
   files are cited);
3. `exempt-candidate`: the test harness's own tests (by module);
4. `not-ported`: a class in an explicitly listed unported component category;
5. `function-covered`: every function of a ported module the class references has a parity case
   or a same-named Rust port (D-004; a static proxy, see the ledger's "Method");
6. `exempt-candidate`: a doc-text or live-repository name, only for a class that calls no ported
   function and whose body names what it reads;
7. `needs-verdict`: none of the above.

Q-O5 = A (owner, 2026-12-11): cutover criterion (c) is function-level coverage (D-004) plus this
class ledger, with exemptions that state their reason.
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
SCRIPTS_DIR = "scripts"  # its name in the ledger text; the files are read from `_frozen_scripts()`

# Where a test class counts as "named" (git-tracked files under these roots). One constant, so
# that refactor B2's document split is a one-line change here.
EVIDENCE_ROOTS = ("rust", "docs/rust-port")
# The decision log names classes to decide about them (D-033 lists the exempt ones), never to say
# that a slice mirrors them.
DECISIONS_PATH = "docs/rust-port/DECISIONS.md"
# The other programs' ports have test classes of the same names, and ledgers of their own.
EVIDENCE_EXCLUDE_PREFIXES = (CASES_DIR + "/", "rust/coverage/", LEDGER_PATH, DECISIONS_PATH, "rust/parity/components/",
                             "rust/crates/workflow-controller/", "rust/crates/workflow-manager/",
                             "docs/rust-port/CONTROLLER_COVERAGE.md", "docs/rust-port/MANAGER_COVERAGE.md")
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

# The fingerprint generator half (PHASE0-STEP7 section 7) is ported: slice FG1 the manifest
# writers, the closing check and the finalizers, slice FG2 the changes since review and the stage
# baseline reader, slice FG3 the command line (`main`, credited by its `fg3-*` cases).

# A module's command-line entry points, covered by its command-line cases (those with a Rust side).
CLI_ENTRY_POINTS = ("main", "run")

DOC_NAME = re.compile(
    r"Command|Conformance|Wording|Text|Document|Specification|Sentence|Listing|Prose|Guide|Readme"
    r"|Docs?\b|Agreement",
    re.I,
)
# A class that reads this repository's own history: the two demo suites, or a name that says so.
LIVE_NAME = re.compile(r"RealRepository|RealMilestone|Live$")
LIVE_MODULE_SUFFIX = "_demo_test.py"
HARNESS_TEST_MODULE = "workflow_test_harness_test.py"
HARNESS_MODULE = "workflow_test_harness"
CATEGORIES = ("behaviour", "doc-text", "generator", "backlog", "retention", "live-repo")
VERDICTS = ("mirrored", "function-covered", "not-ported", "exempt", "exempt-candidate", "needs-verdict")
# Category -> component explanation; add entries only for components that have not landed.
UNPORTED_COMPONENTS = {}
NOT_MIRRORED_START = re.compile(r"^\s*(?:-\s+)?Not mirrored, and why:")
WORD = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")

# A mention in a sentence carrying one of these phrases (case ignored) is not evidence that the
# class is mirrored: the sentence leaves the class, or a part of it, for later or outside.
NEGATIVE_PHRASES = (
    "not mirrored",
    "not yet mirrored",
    "left for later",
    "waiting:",
    "waits for",
    "remain outside",
    "remains outside",
    "stays in python",
    "stay in python",
)
SENTENCE_END = re.compile(r"(?<=[.!?])\s+(?=[A-Z`*(\[])")
ABBREVIATIONS = ("e.g.", "i.e.", "cf.", "etc.")
BLOCK_START = re.compile(r"^\s*(?:[-*+]|\d+\.)\s|^\s*[#|]")

# The bundle generator run as a command: `[..., "scripts/prepare-ai-review.sh", ...]`.
GENERATOR_RUN = re.compile(r"/prepare-ai-review\.sh$")
HELPER_SKIP_PREFIXES = ("test", "setUp", "tearDown", "__")
MD_NAME = re.compile(r"[A-Za-z0-9_.-]+\.md\b")


class LedgerError(Exception):
    pass


def _read(rel):
    with open(os.path.join(ROOT, rel), encoding="utf-8", errors="replace") as fh:
        return fh.read()


def _frozen_scripts():
    """The frozen Python's `scripts/` (`oracle.frozen_scripts()`, rust/parity/README.md, "Which
    Python tree"): the reference whose test classes the ledger counts, never the installed tree."""
    if os.path.join(ROOT, "rust", "parity") not in sys.path:
        sys.path.append(os.path.join(ROOT, "rust", "parity"))
    from oracle import frozen_scripts
    return str(frozen_scripts())


def _read_frozen(name):
    with open(os.path.join(_frozen_scripts(), name), encoding="utf-8", errors="replace") as fh:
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


def _sentences(text):
    """Split a block of text into sentences (not after `e.g.` and the like)."""
    out, start = [], 0
    for m in SENTENCE_END.finditer(text):
        if text[:m.start()].lower().endswith(ABBREVIATIONS):
            continue
        out.append(text[start:m.start()])
        start = m.end()
    out.append(text[start:])
    return out


def is_negative(sentence):
    """True when a sentence leaves what it names for later or outside (NEGATIVE_PHRASES)."""
    low = " ".join(sentence.split()).lower()
    return any(p in low for p in NEGATIVE_PHRASES)


def _split_sentences(units, yes, no):
    for unit in units:
        for sentence in _sentences(unit):
            (no if is_negative(sentence) else yes).update(WORD.findall(sentence))


def _markdown_split(text):
    """Return (mirrored_words, not_mirrored_words) of a Markdown file.

    A "Not mirrored, and why:" list runs from its line to the next heading or to the first
    non-blank, non-list, unindented line after a blank line; every word in it is not mirrored.
    Elsewhere, a paragraph, list item, heading or table row is split into sentences, and the
    words of a negative sentence (`is_negative`) are not mirrored either."""
    yes, no = set(), set()
    inside = False
    blank = False
    units, cur = [], []

    def flush():
        if cur:
            units.append(" ".join(cur))
            cur.clear()

    for line in text.splitlines():
        if NOT_MIRRORED_START.match(line):
            flush()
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
            if inside:
                no.update(WORD.findall(line))
                continue
        if not line.strip() or BLOCK_START.match(line):
            flush()
        if line.strip():
            cur.append(line.strip())
        if line.lstrip().startswith(("#", "|")):
            flush()
    flush()
    _split_sentences(units, yes, no)
    return yes, no


def _source_split(text):
    """Return (mirrored_words, not_mirrored_words) of a source file: one line is one unit."""
    yes, no = set(), set()
    _split_sentences(text.splitlines(), yes, no)
    return yes, no


def collect_mentions():
    """Map word -> (files naming it positively, files naming it only negatively: inside "Not
    mirrored" lists or in negative sentences)."""
    named = collections.defaultdict(set)
    not_mirrored = collections.defaultdict(set)
    for rel in _evidence_files():
        text = _read(rel)
        if rel.endswith(".md"):
            yes, no = _markdown_split(text)
        else:
            yes, no = _source_split(text)
        for w in yes:
            named[w].add(rel)
        for w in no - yes:
            not_mirrored[w].add(rel)
    return named, not_mirrored


# ---------------------------------------------------------------------------------------------
# Parity cases: which module functions have one.


#: The Python reference steps of the step subcommands (slice A2a): a step case runs
#: `step.py <noun> <verb>`, and the step module calls the frozen functions through these aliases.
STEPS_DIR = "rust/parity/tools/steps"
STEP_ENTRY = "tools/steps/step.py"
STEP_ALIASES = {"ws": "workflow_state", "fp": "workflow_fingerprint", "gp": "workflow_gate_policy",
                "backlog": "workflow_backlog"}
STEP_GLOBALS = ("--repo-root", "--now")
#: Frozen functions a reference step calls that the Rust step only recomposes (the runner's
#: `Txn::publish`/`Txn::commit` for `state_transaction` and `_run`, the shared hook body
#: `commit_gate_policy_floor_with` for `commit_gate_policy_floor`): a step case does not credit
#: the ported function of that name, which keeps the function cases it has.
STEP_RECOMPOSED = frozenset({"state_transaction", "_run", "commit_gate_policy_floor"})


def step_functions(base=None):
    """{(noun, verb): the frozen functions its reference step calls}, from the `steps_*.py`
    modules' AST: the `alias.function(...)` calls of the step's `run` function and of every
    module function it names, transitively. A name registered twice is run by its last
    definition (the registry's `find_step`), so only the last definition's calls count, plus
    those of an earlier definition the last one delegates to: a function it references by
    name, directly or through its module helpers, as the same module or a `from steps_x import
    name [as alias]` import."""
    out = {}
    base = base or os.path.join(ROOT, STEPS_DIR)
    if not os.path.isdir(base):
        return out
    #: (module, function) -> the frozen functions it calls, transitively through its helpers
    calls = {}
    #: (module, function) -> the (module, function) pairs it references by name, transitively
    delegates = {}
    #: step key -> definitions in registry order, each a (module, function)
    registered = {}
    for name in sorted(os.listdir(base)):
        if not (name.startswith("steps_") and name.endswith(".py")):
            continue
        module = name[:-3]
        with open(os.path.join(base, name), encoding="utf-8") as fh:
            tree = ast.parse(fh.read())
        defs = {n.name: n for n in tree.body if isinstance(n, ast.FunctionDef)}
        imported = {}
        for n in tree.body:
            if isinstance(n, ast.ImportFrom) and n.module and n.module.startswith("steps_"):
                for alias in n.names:
                    imported[alias.asname or alias.name] = (n.module, alias.name)
        frozen, local, refs = {}, {}, {}
        for fname, node in defs.items():
            frozen[fname], local[fname], refs[fname] = set(), set(), set()
            for sub in ast.walk(node):
                if isinstance(sub, ast.Call) and isinstance(sub.func, ast.Attribute) \
                        and isinstance(sub.func.value, ast.Name) and sub.func.value.id in STEP_ALIASES:
                    frozen[fname].add(sub.func.attr)
                elif isinstance(sub, ast.Name) and sub.id in defs and sub.id != fname:
                    local[fname].add(sub.id)
                elif isinstance(sub, ast.Name) and sub.id in imported:
                    refs[fname].add(imported[sub.id])

        def closure(fname, seen):
            if fname in seen:
                return set(), set()
            seen.add(fname)
            got, ref = set(frozen.get(fname, ())), set(refs.get(fname, ()))
            for callee in local.get(fname, ()):
                more, more_refs = closure(callee, seen)
                got |= more
                ref |= more_refs
            return got, ref

        for fname in defs:
            calls[(module, fname)], delegates[(module, fname)] = closure(fname, set())

        for node in ast.walk(tree):
            if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "Step" \
                    and len(node.args) >= 4 and all(isinstance(a, ast.Constant) for a in node.args[:2]) \
                    and isinstance(node.args[3], ast.Name):
                key = (node.args[0].value, node.args[1].value)
                registered.setdefault(key, []).append((module, node.args[3].id))
    for key, definitions in registered.items():
        winner = definitions[-1]
        used = {winner}
        pending = [winner]
        while pending:
            for target in delegates.get(pending.pop(), ()):
                if target not in used:
                    used.add(target)
                    pending.append(target)
        out[key] = set()
        for definition in definitions:
            if definition in used:
                out[key] |= calls.get(definition, set())
    return out


def step_call(argv):
    """`(noun, verb)` of a step case's Python argv (`... step.py [globals] <noun> <verb> ...`)."""
    for i, a in enumerate(argv):
        if str(a).endswith(STEP_ENTRY):
            rest = [str(x) for x in argv[i + 1:]]
            while rest[:1] and rest[0] in STEP_GLOBALS:
                rest = rest[2:]
            return tuple(rest[:2]) if len(rest) >= 2 else None
    return None


def collect_case_functions():
    """Return the set of Python function names with at least one parity function case (or a step
    case whose reference step calls it), and the set of modules with command-line cases."""
    names = set()
    cli_modules = set()
    steps = step_functions()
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
            names |= steps.get(step_call(argv), set()) - STEP_RECOMPOSED
            for a in argv[:3]:
                m = re.search(r"(workflow_[a-z_]+)\.py$", str(a))
                if m:
                    cli_modules.add(m.group(1))
            # A runner behind a `sh -c` prelude (slice FG3) names the frozen script later.
            for a in argv[3:]:
                m = re.fullmatch(r"\{WF\}/scripts/(workflow_[a-z_]+)\.py", str(a))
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
        tree = ast.parse(_read_frozen(f"{m}.py"))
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


def _calls(node):
    """The names a node calls: `f(...)`, `x.f(...)`."""
    out = set()
    for x in ast.walk(node):
        if isinstance(x, ast.Call):
            if isinstance(x.func, ast.Name):
                out.add(x.func.id)
            elif isinstance(x.func, ast.Attribute):
                out.add(x.func.attr)
    return out


def _helper_calls(cls):
    """The names a class calls that can be a helper: `x.f(...)`, and `f(...)` unless `f` is
    bound inside the class (a parameter, a local, a nested function)."""
    bound = set()
    for x in ast.walk(cls):
        if isinstance(x, ast.Name) and isinstance(x.ctx, ast.Store):
            bound.add(x.id)
        elif isinstance(x, ast.arg):
            bound.add(x.arg)
        elif isinstance(x, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)) and x is not cls:
            if not isinstance(x, ast.Lambda) and x not in cls.body:
                bound.add(x.name)
    out = set()
    for x in ast.walk(cls):
        if isinstance(x, ast.Call):
            if isinstance(x.func, ast.Name) and x.func.id not in bound:
                out.add(x.func.id)
            elif isinstance(x.func, ast.Attribute):
                out.add(x.func.attr)
    return out


def _runs_generator(fn):
    """True when a function runs the bundle generator as a command: a list whose first element,
    or whose second after `bash`, is a `.../prepare-ai-review.sh` path."""
    for x in ast.walk(fn):
        if isinstance(x, ast.List) and x.elts:
            head = [e.value if isinstance(e, ast.Constant) and isinstance(e.value, str) else None
                    for e in x.elts[:2]]
            if head[0] and GENERATOR_RUN.search(head[0]):
                return True
            if len(head) > 1 and head[0] == "bash" and head[1] and GENERATOR_RUN.search(head[1]):
                return True
    return False


def _helpers(tree):
    """Name -> node of a module's helper functions and its non-test classes' helper methods
    (the first definition of a name wins)."""
    out = {}
    for n in tree.body:
        if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)):
            if not n.name.startswith(HELPER_SKIP_PREFIXES):
                out.setdefault(n.name, n)
        elif isinstance(n, ast.ClassDef):
            for m in n.body:
                if isinstance(m, (ast.FunctionDef, ast.AsyncFunctionDef)) and not m.name.startswith(
                    HELPER_SKIP_PREFIXES
                ):
                    out.setdefault(m.name, m)
    return out


def generator_helpers(tree, harness):
    """The helper names (of the test module, then of the harness) that run the bundle generator,
    directly or through other helpers (by name, to a fixed point)."""
    defs = dict(harness)
    defs.update(_helpers(tree))
    calls = {k: _calls(v) for k, v in defs.items()}
    gen = {k for k, v in defs.items() if _runs_generator(v)}
    while True:
        more = {k for k in defs if k not in gen and calls[k] & gen}
        if not more:
            return gen
        gen |= more


def _docstrings(node):
    """The docstring constants under `node`: the first statement of a module, class or function
    body when it is a string constant."""
    out = set()
    for x in ast.walk(node):
        if isinstance(x, (ast.Module, ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)):
            first = x.body[0] if x.body else None
            if (isinstance(first, ast.Expr) and isinstance(first.value, ast.Constant)
                    and isinstance(first.value.value, str)):
                out.add(id(first.value))
    return out


def _subjects(cls):
    """What a class reads, from its body: Markdown file names in its strings (docstrings
    skipped: they describe, they do not read), and the command files when it calls a
    command-file helper or names `COMMANDS`."""
    names = set()
    commands = False
    docs = _docstrings(cls)
    for x in ast.walk(cls):
        if isinstance(x, ast.Constant) and isinstance(x.value, str) and id(x) not in docs:
            names.update(MD_NAME.findall(x.value))
        elif isinstance(x, ast.Name) and x.id == "COMMANDS":
            commands = True
    if any("command" in c.lower() for c in _calls(cls)):
        commands = True
    out = ["the command files"] if commands else []
    return out + sorted(names)


def _category(name, module, used, generator):
    cat = "behaviour"
    if DOC_NAME.search(name):
        cat = "doc-text"
    if generator or "PrepareAiReviewSh" in name:
        cat = "generator"
    if name.startswith("Backlog") or any(m == "workflow_backlog" for m, _ in used):
        cat = "backlog"
    if name.startswith("Retention") or any(m == "workflow_retention" for m, _ in used):
        cat = "retention"
    if LIVE_NAME.search(name) or module.endswith(LIVE_MODULE_SUFFIX):
        cat = "live-repo"
    return cat


def _own_tests(node):
    return [
        m for m in node.body
        if isinstance(m, (ast.FunctionDef, ast.AsyncFunctionDef)) and m.name.startswith("test")
    ]


def collect_classes(defs, inherited=None):
    """The rows of the universe. When `inherited` is a list, it receives (module, class, test
    runs, has own tests) for each class that inherits `test*` methods it does not override from
    a class of its module: those runs are outside the universe's counts."""
    rows = []
    harness = _helpers(ast.parse(_read_frozen(f"{HARNESS_MODULE}.py")))
    for f in sorted(os.listdir(_frozen_scripts())):
        if not f.endswith("_test.py"):
            continue
        tree = ast.parse(_read_frozen(f))
        alias = _aliases(tree)
        gen_helpers = generator_helpers(tree, harness)
        local = {n.name: n for n in tree.body if isinstance(n, ast.ClassDef)}
        for n in tree.body:
            if not isinstance(n, ast.ClassDef):
                continue
            tests = _own_tests(n)
            if inherited is not None:
                own = {m.name for m in tests}
                names = [x for x in _inherited_tests(n, local) if x not in own]
                if names:
                    inherited.append((f, n.name, len(names), bool(tests)))
            if not tests:
                continue
            used, generator = _class_facts(n, alias, defs)
            via = sorted(_helper_calls(n) & gen_helpers)
            # Functions only: a capitalized def is an exception or another class.
            fns = sorted({(m, a) for m, a in used if not a[0].isupper()})
            rows.append(
                dict(
                    module=f,
                    cls=n.name,
                    tests=len(tests),
                    category=_category(n.name, f, used, generator or bool(via)),
                    fns=fns,
                    generator_run=_runs_generator(n),
                    generator_via=via,
                    subjects=_subjects(n),
                    repo_root="_repo_root" in _calls(n),
                )
            )
    return rows


def _inherited_tests(node, local, seen=None):
    """The `test*` method names a class inherits from classes of its module."""
    seen = set() if seen is None else seen
    names = set()
    for b in node.bases:
        if isinstance(b, ast.Name) and b.id in local and b.id not in seen:
            seen.add(b.id)
            base = local[b.id]
            names |= {m.name for m in _own_tests(base)} | set(_inherited_tests(base, local, seen))
    return sorted(names) if names else []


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


def function_check(row, case_fns, cli_modules, rust_fns):
    """Split the functions a class references into those with a parity case (`with_case`; `cli`
    those credited only through the command-line rule), those ported with no case of their own
    (`port_only`) and the rest (`uncovered`)."""
    with_case = [
        (m, a) for m, a in row["fns"]
        if a in case_fns or (a in CLI_ENTRY_POINTS and m in cli_modules)
    ]
    cli = [(m, a) for m, a in with_case if a not in case_fns]
    port_only = [u for u in row["fns"] if u not in with_case and _rust_port(u[1], rust_fns)]
    uncovered = [u for u in row["fns"] if u not in with_case and u not in port_only]
    return dict(with_case=with_case, cli=cli, port_only=port_only, uncovered=uncovered)


def _covered_text(check):
    text = "case: " + _fn_list(check["with_case"]) if check["with_case"] else ""
    if check["port_only"]:
        text += ("; " if text else "") + "ported, no own case: " + _fn_list(check["port_only"])
    return text


def _tiers(row, check):
    """The optimistic tiers a function-covered verdict rests on (see the ledger's "Optimism")."""
    tiers = []
    if check["port_only"]:
        tiers.append("ported, no own case")
    if len(row["fns"]) == 1:
        tiers.append("one function")
    if row["fns"] and len(check["cli"]) == len(row["fns"]):
        tiers.append("command-line rule only")
    return tiers


def decide(row, named, not_mirrored, case_fns, cli_modules, rust_fns, manual, shared):
    verdict, evidence = _computed(row, named, not_mirrored, case_fns, cli_modules, rust_fns, shared)
    key = f"{row['module']}::{row['cls']}"
    entry = manual.get(key)
    row["manual"] = entry is not None
    if entry is None:
        return verdict, evidence
    if entry["verdict"] == "function-covered":
        check = row["check"]
        if not row["fns"] or check["uncovered"]:
            missing = _fn_list(check["uncovered"]) or "it references no function of a ported module"
            raise LedgerError(
                f"{VERDICTS_PATH}: {key!r}: a manual function-covered verdict, but the function "
                f"check fails: {missing}"
            )
        row["tiers"] = _tiers(row, check)
        reason = f"{entry['reason']}; {_covered_text(check)}"
    else:
        row["tiers"] = []
        reason = entry["reason"]
    others = sorted(m for m in shared.get(row["cls"], ()) if m != row["module"])
    if verdict == "mirrored" and others and entry["verdict"] != "mirrored":
        computed = "mirrored by a name shared with " + ", ".join(f"`{m}`" for m in others)
    else:
        computed = f"{verdict}, {evidence}" if evidence else verdict
    return entry["verdict"], f"manual: {reason} (computed: {computed})"


def _computed(row, named, not_mirrored, case_fns, cli_modules, rust_fns, shared):
    """The computed verdict; any verdict but `mirrored` notes where the class is named only
    negatively."""
    verdict, evidence = _computed_verdict(
        row, named, not_mirrored, case_fns, cli_modules, rust_fns, shared
    )
    cls = row["cls"]
    if not named.get(cls) and not_mirrored.get(cls):
        note = "named only negatively in " + _cite(not_mirrored[cls])
        evidence = f"{evidence}; {note}" if evidence else note
    return verdict, _generator_evidence(row, evidence)


def _generator_evidence(row, evidence):
    via = row.get("generator_via", [])
    if row.get("generator_run") or via:
        note = "runs `prepare-ai-review.sh`"
        if via:
            note += " through helpers " + ", ".join(f"`{h}`" for h in via[:MAX_CITED])
            if len(via) > MAX_CITED:
                note += " and more"
        evidence = f"{evidence}; {note}" if evidence else note
    return evidence


def _computed_verdict(row, named, not_mirrored, case_fns, cli_modules, rust_fns, shared):
    cls = row["cls"]
    check = function_check(row, case_fns, cli_modules, rust_fns)
    row["check"] = check
    row["uncovered"] = check["uncovered"]
    row["tiers"] = []
    if named.get(cls):
        text = "named in " + _cite(named[cls])
        others = sorted(m for m in shared.get(cls, ()) if m != row["module"])
        if others:
            text += " (the name is shared with " + ", ".join(f"`{m}`" for m in others) + ")"
        return "mirrored", text
    if row["module"] == HARNESS_TEST_MODULE:
        return "exempt-candidate", (
            f"the Python test harness: tests `{SCRIPTS_DIR}/{HARNESS_MODULE}.py`'s own fixtures, "
            "which the port does not replace"
        )
    cat = row["category"]
    if cat in UNPORTED_COMPONENTS:
        return "not-ported", UNPORTED_COMPONENTS[cat]
    uncovered = check["uncovered"]
    if row["fns"] and not uncovered:
        row["tiers"] = _tiers(row, check)
        return "function-covered", _covered_text(check)
    calls_ported = bool(check["with_case"] or check["port_only"])
    note = []
    if cat == "doc-text" and not calls_ported and row["subjects"]:
        trigger = DOC_NAME.search(cls).group(0)
        shown = row["subjects"][:MAX_CITED]
        subjects = ", ".join(s if s == "the command files" else f"`{s}`" for s in shown)
        more = len(row["subjects"]) - len(shown)
        subjects += f" (+{more} more)" if more > 0 else ""
        return "exempt-candidate", (
            f"command or document text (the name contains `{trigger}`): reads {subjects}; "
            "calls no ported function"
        )
    if cat == "live-repo" and not calls_ported and row["repo_root"]:
        return "exempt-candidate", (
            "this repository's own history: runs against `_repo_root()`; calls no ported function"
        )
    if uncovered:
        note.append("no parity case: " + _fn_list(uncovered))
    else:
        note.append("references no function of a ported module")
    if cat in ("doc-text", "live-repo"):
        note.append(f"a {cat} name, but " + (
            "it calls a ported function" if calls_ported else "no subject found in its body"
        ))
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


def _optimism(rows):
    fc = [r for r in rows if r["verdict"] == "function-covered"]

    def tier(name):
        return [r for r in fc if name in r["tiers"]]

    via = [r for r in rows if r["generator_via"]]
    via_mirrored = [r for r in rows if r["generator_via"] and r["verdict"] == "mirrored"]
    partly = [r for r in rows if r["manual"] and "partly mirrored" in r["evidence"]]
    cli_only = tier("command-line rule only")
    return [
        "## Optimism",
        "",
        f"Read `function-covered`'s total ({_cell(fc)} classes / tests) as an upper bound. Each",
        "row names the tier it rests on; the counts (classes / tests, a class can be in more than",
        "one):",
        "",
        "| tier | classes / tests |",
        "|---|---|",
        f"| rests partly on a function ported with no case of its own (\"ported, no own case\") "
        f"| {_cell(tier('ported, no own case'))} |",
        f"| references one function only | {_cell(tier('one function'))} |",
        f"| credited only through the command-line rule (`main`, `run`) | {_cell(cli_only)} |",
        "",
        "- Command-line rule only: "
        + (", ".join(f"`{r['module']}::{r['cls']}`" for r in cli_only) or "none") + ".",
        f"- {_cell(via)} classes / tests call a helper identified as running the bundle generator.",
        "  Helpers are matched by name, so this can miss calls or include unrelated helpers.",
        f"  {_cell(via_mirrored)} of those classes / tests are `mirrored`.",
        f"- Partly mirrored (a manual verdict): {_cell(partly)} classes / tests; the reason names",
        "  the part that waits.",
        "",
    ]


def inherited_only():
    """(module, class, inherited test runs, has own tests) of the classes rerunning inherited
    tests."""
    out = []
    collect_classes(module_defs(), out)
    return out


def render(rows, inherited=None):
    if inherited is None:
        inherited = inherited_only()
    modules = sorted({r["module"] for r in rows})
    inh_only = [(c, n) for _, c, n, own in inherited if not own]
    inh_also = [(c, n) for _, c, n, own in inherited if own]
    inh_runs = sum(n for _, n in inh_only)
    also_runs = sum(n for _, n in inh_also)
    lines = [
        "# Test-coverage ledger: the frozen Python test classes against the Rust port",
        "",
        "> GENERATED by `rust/coverage/ledger.py` from `scripts/*_test.py`, the parity cases, the Rust",
        "> sources and port documents, and the manual verdicts in `rust/coverage/verdicts.toml`. Do not",
        "> edit by hand: run `python3 rust/coverage/ledger.py --write` (`--check` exits 1 when this",
        "> file is stale). `python3 -m unittest discover -s rust/coverage -p 'test_*.py'` fails when it",
        "> is stale. Every port pull request that names a Python test class in a port document or a",
        "> Rust source, adds or removes a parity case, or changes `verdicts.toml` must regenerate it",
        "> in the same pull request. The freshness test is not wired into CI yet.",
        "",
        "**The criterion (Q-O5 = A, owner, 2026-12-11).** Cutover criterion (c) is function-level",
        "coverage (D-004: every public function of a ported module has a parity case) plus this",
        "class ledger, with exemptions that state their reason. Under it a verdict means:",
        "",
        "- `mirrored`: a port document, port tool or Rust source says positively that the class's",
        "  scenarios are mirrored (cited); it counts as covered.",
        "- `function-covered`: every function of a ported module the class references has a parity",
        "  case or is ported (D-004); it counts as covered under the function-level arm, read with",
        "  the \"Optimism\" section below.",
        "- `not-ported`: the class needs an explicitly listed component the port has not reached;",
        "  it stays open until that component's slice",
        "  lands and the class is re-verdicted.",
        "- `exempt-candidate`: the class checks something the port does not replace (command or",
        "  document text, this repository's own history, the Python test harness, a comparison of",
        "  Python with an older Python release), but its class-specific reason is not confirmed. It",
        "  is open.",
        "- `exempt`: an exemption the owner accepted, with a confirmed class-specific reason",
        "  (D-033). Only a manual verdict sets it. Some of these classes check command or document",
        "  wording, which something must still check at cutover: D-033 lists them.",
        "- `needs-verdict`: no rule applies; it must reach zero before the criterion is met.",
        "",
        "The ledger records the evidence per test class. It does not declare the criterion met, and",
        "a computed verdict is not an owner decision.",
        "",
        "## Method",
        "",
        "- **Universe:** every top-level class with `test*` methods (own methods, not inherited) in the",
        "  `scripts/*_test.py` modules.",
        "- **Category** (a hint from the class name, module and body; the verdict decides):",
        "  `generator` (names `prepare-ai-review.sh`, or calls a helper that runs it), `backlog` and",
        "  `retention` (named so or referencing those modules), `live-repo` (a `*_demo_test.py`",
        "  module, or RealRepository, RealMilestone or a trailing Live in the name), `doc-text`",
        "  (Command, Conformance, Wording, Text, Document, ... in the name), else `behaviour`.",
        "- **Verdict**, first match wins:",
        "  1. a manual verdict (`rust/coverage/verdicts.toml`, with a class-specific reason; the",
        "     computed one is kept in the evidence). A manual `function-covered` still passes the",
        "     function check of rule 5, or the generator fails;",
        "  2. `mirrored`: the class name appears in a git-tracked `.rs`, `.md`, `.py` or `.toml` file",
        "     under " + ", ".join(f"`{p}/`" for p in EVIDENCE_ROOTS) + " (the cases, this ledger",
        "     and the decision log excluded) in a positive sentence: not inside a \"Not mirrored, and why:\" list, and not",
        "     in a sentence (a source file's line) with one of these phrases, case ignored: "
        + ", ".join(f"\"{p}\"" for p in NEGATIVE_PHRASES) + ";",
        "  3. `exempt-candidate`: a class of `" + HARNESS_TEST_MODULE + "` (the Python test",
        "     harness's own tests, by module);",
        "  4. `not-ported`: a category in the explicit unported-components table (currently empty);",
        "  5. `function-covered`: every function of a ported module the class body references as",
        "     `alias.function` has a parity function case, matched by name (the case's Python function,",
        "     its wrapper name less the slice prefix, or its Rust op's last segment; `main` and `run`",
        "     when the module has command-line cases with a Rust side; every frozen function a",
        "     Python reference step calls, when a step case with a Rust side runs that step,",
        "     `" + STEPS_DIR + "/`). A function with no case of",
        "     its own but a Rust function of the same name (leading underscores dropped, at least",
        f"     {MIN_STRIPPED_NAME} characters left) counts as ported under D-004's slice exit, and is",
        "     listed apart as \"ported, no own case\";",
        "     Generator command cases do not credit referenced functions or establish class coverage;",
        "     classes running the command follow the same function check, and command use is noted;",
        "  6. `exempt-candidate` by name: a doc-text class that calls no ported function and whose",
        "     body names what it reads (Markdown files, the command files), or a live-repo class that",
        "     calls no ported function and runs against `_repo_root()`. The reason names the trigger",
        "     and the subject. A class that calls a ported function is never exempted by its name;",
        "  7. `needs-verdict`: none of the above.",
        "- **Known limits of `function-covered`:** it says the class's functions are ported, not that",
        "  the class's scenarios are mirrored, and it matches by name across modules (both optimistic).",
        "  It reads the class body only, not the test module's helpers or base classes, nor functions",
        "  patched or named in strings: a class working through helpers shows \"references no",
        "  function of a ported module\" (pessimistic) or misses a helper's unported function",
        "  (optimistic). Generator command use is also detected through helpers, matched by name;",
        "  this static detection can miss indirect calls or mistake an unrelated helper for one.",
        "- **Known limits of `mirrored`:** the negative phrases are a short, fixed list, so a sentence",
        "  worded otherwise (\"its other half is ...\") still counts, and names are matched without",
        "  their module: a name two modules share is flagged in the evidence. A sentence is judged",
        "  whole, so a sentence naming one class positively and another negatively counts as",
        "  negative for both (pessimistic). A class named only negatively carries that note",
        "  whatever its verdict.",
        f"- **Inherited tests:** {len(inh_only)} classes have no `test*` method of their own and",
        f"  rerun {inh_runs} inherited tests (outside the universe, so the totals below are not",
        "  every executed test): "
        + ", ".join(f"`{c}` ({n})" for c, n in inh_only) + ". "
        + f"{len(inh_also)} classes of the universe also rerun {also_runs} inherited tests they do",
        "  not override, not counted either: "
        + ", ".join(f"`{c}` ({n})" for c, n in inh_also) + ".",
        "",
        *_optimism(rows),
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
                evidence = r["evidence"]
                if r["tiers"]:
                    evidence += " [tier: " + ", ".join(r["tiers"]) + "]"
                lines.append(f"| `{r['cls']}` | {r['tests']} | {r['category']} | {r['verdict']} "
                             f"| {evidence} |")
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
