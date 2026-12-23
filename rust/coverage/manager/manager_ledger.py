#!/usr/bin/env python3
"""Generate the Manager's test-class ledger, docs/rust-port/MANAGER_COVERAGE.md.

    manager_ledger.py                       print the ledger
    manager_ledger.py --write               rewrite the document
    manager_ledger.py --check               exit 1 when the document is stale
    manager_ledger.py --refresh CHECKOUT    rebuild inventory.json from a Manager checkout

The universe is `inventory.json`: every class unittest loads from the Manager's
tests/test_*.py. Reading the sources is not enough, because some classes take their tests from a
mixin. `--refresh` therefore imports the test modules (it runs no test) of a clean checkout at the
pinned commit. It gives them an empty list of tested releases beyond the pins, because the real
list needs each of those releases downloaded; that changes no class. Only a new reference needs it.

A class is `not-ported` until a file of `verdicts/` says otherwise; nothing is computed from
names. A slice writes only its own `verdicts/<slice>.toml`:

    ["test_bootstrap.py::TestInstallationRecord"]
    verdict = "mirrored"
    reason = "what the class checks and how that is covered"
    evidence = ["rust/crates/workflow-manager/src/installation.rs"]

A key that is only a module, `["test_docs.py"]`, stands for every class of it. Only an
`exempt-candidate` may use it: a module that tests one tool has one reason.
"""
import argparse
import collections
import json
import os
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
#: The Manager reference: v1.23.2.
COMMIT = "4480f79a48ff7bc662dc15c9329add2f086102da"
INVENTORY = HERE / "inventory.json"
VERDICTS = HERE / "verdicts"
LEDGER = "docs/rust-port/MANAGER_COVERAGE.md"
NOT_PORTED, EXEMPT = "not-ported", "exempt-candidate"
#: verdict: (whether it needs evidence, its meaning)
MEANING = {
    "mirrored": (True, "Rust tests or parity cases cover the class's scenarios (cited)"),
    "function-covered": (True, "every ported function the class uses has a parity case (cited)"),
    EXEMPT: (False, "it checks something the port does not replace; an exemption is the owner's decision"),
    NOT_PORTED: (False, "open: its slice has not landed, or left it for later"),
}


class LedgerError(Exception):
    pass


# ------------------------------------------------------------------- inventory

#: Prints {module: {class: [own, inherited]}} for the tests/test_*.py of the directory it runs in.
COLLECT = """
import collections, json, pathlib, sys, unittest
sys.path.insert(0, "tests")
names = sorted(".".join(path.relative_to("tests").with_suffix("").parts)
               for path in pathlib.Path("tests").rglob("test_*.py"))
loader, found = unittest.TestLoader(), collections.defaultdict(set)
pending = [loader.loadTestsFromNames(names)]
while pending:
    for item in pending.pop():
        if isinstance(item, unittest.TestSuite):
            pending.append(item)
        else:
            found[type(item)].add(item.id().rpartition(".")[2])
if loader.errors:
    sys.exit("\\n".join(loader.errors))
rows = {name: {} for name in names}
for kind, tests in sorted(found.items(), key=lambda pair: (pair[0].__module__, pair[0].__qualname__)):
    own = sum(name in vars(kind) for name in tests)
    rows.setdefault(kind.__module__, {})[kind.__qualname__] = [own, len(tests) - own]
json.dump({name.replace(".", "/") + ".py": row for name, row in rows.items()}, sys.stdout)
"""


def collect(checkout):
    """The test classes unittest loads there. The modules are imported and no test is run."""
    with tempfile.TemporaryDirectory() as home:
        lock = Path(home) / "tested_releases.json"
        lock.write_text('{"schema_version": 1, "releases": {}}', "utf-8")
        done = subprocess.run([sys.executable, "-B", "-c", COLLECT], cwd=checkout, stdin=subprocess.DEVNULL,
                              env={"PATH": os.environ["PATH"], "HOME": home, "TMPDIR": home,
                                   "WORKFLOW_MANAGER_TESTED_RELEASES": str(lock)},
                              capture_output=True, text=True, timeout=300)
    if done.returncode:
        raise LedgerError(f"cannot load the tests: {done.stderr.strip()}")
    return json.loads(done.stdout)


def require_reference(checkout):
    """Refuse a checkout that is not exactly COMMIT, before anything in it is imported."""
    def git(*args):
        return subprocess.run(["git", "-C", str(checkout), *args], stdin=subprocess.DEVNULL, check=True,
                              capture_output=True, text=True, timeout=60).stdout.strip()
    if git("rev-parse", "HEAD") != COMMIT or git("status", "--porcelain"):
        raise LedgerError(f"the checkout must be clean and at {COMMIT}")


def inventory_text(inventory):
    blocks = []
    for path, rows in inventory.items():
        lines = ",\n".join(f"      {json.dumps(name)}: {json.dumps(counts)}" for name, counts in rows.items())
        blocks.append(f"    {json.dumps(path)}: {{\n{lines}\n    }}" if rows else f"    {json.dumps(path)}: {{}}")
    return f'{{\n  "commit": "{COMMIT}",\n  "modules": {{\n' + ",\n".join(blocks) + "\n  }\n}\n"


def load_inventory(path=INVENTORY):
    data = json.loads(path.read_text("utf-8"))
    if data["commit"] != COMMIT:
        raise LedgerError(f"{path.name} is of {data['commit']}, not {COMMIT}: run --refresh")
    return data["modules"]


# -------------------------------------------------------------------- verdicts

def load_verdicts(inventory, folder=VERDICTS, root=ROOT):
    """{"module::class": entry}, merged from every file of `folder`."""
    merged = {}
    for path in sorted(folder.glob("*.toml")):
        for key, entry in tomllib.loads(path.read_text("utf-8")).items():
            where = f"{path.name}: {key}"
            module, _, name = key.partition("::")
            names = [name] if name else list(inventory.get(module, {}))
            if not names or any(name not in inventory.get(module, {}) for name in names):
                raise LedgerError(f"{where}: no such test class")
            if not isinstance(entry, dict) or not {"verdict", "reason"} <= entry.keys() <= {
                    "verdict", "reason", "evidence"}:
                raise LedgerError(f"{where}: expected verdict, reason and optionally evidence")
            verdict, reason, evidence = entry["verdict"], entry["reason"], entry.get("evidence", [])
            if verdict not in MEANING:
                raise LedgerError(f"{where}: unknown verdict {verdict!r}")
            if key == module and verdict != EXEMPT:
                raise LedgerError(f"{where}: only {EXEMPT} may cover a whole module")
            if not isinstance(reason, str) or not reason.strip() or "|" in reason or "\n" in reason:
                raise LedgerError(f"{where}: the reason must be one line without a |")
            if not isinstance(evidence, list) or (MEANING[verdict][0] and not evidence):
                raise LedgerError(f"{where}: {verdict} needs a list of evidence paths")
            for cited in evidence:
                if (not isinstance(cited, str) or cited.startswith("/") or ".." in cited.split("/")
                        or not (root / cited).exists()):
                    raise LedgerError(f"{where}: no such evidence in the repository: {cited}")
            for name in names:
                if f"{module}::{name}" in merged:
                    raise LedgerError(f"{where}: another entry has a verdict for {name}")
                merged[f"{module}::{name}"] = {"verdict": verdict, "reason": reason, "evidence": evidence}
    return merged


# -------------------------------------------------------------------- document

def render(inventory, verdicts):
    # The Workflow's ledger (rust/coverage/ledger.py) reads this document too, and both projects have
    # classes of the same name. This phrase tells it that a row is no evidence for its own class.
    default = {"verdict": NOT_PORTED, "reason": "not yet mirrored", "evidence": []}
    rows = [(module, name, own, inherited, verdicts.get(f"{module}::{name}", default))
            for module, classes in inventory.items() for name, (own, inherited) in classes.items()]
    classes = collections.Counter(row[4]["verdict"] for row in rows)
    tests = collections.Counter()
    for row in rows:
        tests[row[4]["verdict"]] += row[2] + row[3]
    out = [
        "# Test ledger of the Manager port",
        "",
        "> GENERATED by `rust/coverage/manager/manager_ledger.py --write` from `inventory.json` and",
        "> `verdicts/*.toml` beside it. Do not edit by hand.",
        "",
        f"The Manager's test classes at v1.23.2 (`{COMMIT}`). The rules are in the script.",
        "\"Own\" counts the test methods a class defines, \"inherited\" those it takes from a base class",
        "(a base that unittest does not load itself has no row). A class that only inherits runs its tests",
        "in its own setting, so it needs its own verdict.",
        "",
        "| Verdict | Classes | Tests | Meaning |",
        "|---|---:|---:|---|",
        *(f"| `{v}` | {classes[v]} | {tests[v]} | {meaning} |" for v, (_, meaning) in MEANING.items()),
        f"| Total | {len(rows)} | {sum(tests.values())} | {len(inventory)} modules |",
        "",
        "| Module | Class | Own | Inherited | Verdict | Reason and evidence |",
        "|---|---|---:|---:|---|---|",
    ]
    for module, name, own, inherited, entry in rows:
        note = " ".join(filter(None, [entry["reason"], ", ".join(f"`{e}`" for e in entry["evidence"])]))
        out.append(f"| `{module}` | `{name}` | {own} | {inherited} | `{entry['verdict']}` | {note} |")
    out += [f"| `{module}` | (no test class) | 0 | 0 | | |" for module, rows_ in inventory.items() if not rows_]
    return "\n".join(out) + "\n"


def generate():
    inventory = load_inventory()
    return render(inventory, load_verdicts(inventory))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--write", action="store_true")
    group.add_argument("--check", action="store_true")
    group.add_argument("--refresh", type=Path, metavar="CHECKOUT")
    args = parser.parse_args(argv)
    try:
        if args.refresh is not None:
            require_reference(args.refresh)
            INVENTORY.write_text(inventory_text(collect(args.refresh)), "utf-8")
            return 0
        text = generate()
        document = ROOT / LEDGER
        if args.write:
            document.write_text(text, "utf-8")
        elif not args.check:
            sys.stdout.write(text)
        elif not document.is_file() or document.read_text("utf-8") != text:
            print(f"manager ledger: {LEDGER} is stale; run {Path(__file__).name} --write", file=sys.stderr)
            return 1
    except (LedgerError, OSError, ValueError, subprocess.SubprocessError) as exc:
        print(f"manager ledger: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
