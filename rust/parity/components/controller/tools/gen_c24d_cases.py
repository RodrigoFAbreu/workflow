#!/usr/bin/env python3
"""Write the c24d-command-lines-* and the c24d-workflow-* cases.

    gen_c24d_cases.py              write every case.json
    gen_c24d_cases.py --check      exit 1 when the committed ones differ
    gen_c24d_cases.py --fixtures   write the scripts of the older Workflow releases from the tags of this repository

It never touches expected/.

c24d-command-lines-*: command lines that the documents of the Controller state, and those that its tests of the
documents hold for right or wrong, each as a whole command. DOCUMENTED is every command line that `tools/check_docs.py` and
`tests/test_plan_document_consistency.py` of v1.35.1 find in the pages that they read, with their fixed word for a
<placeholder>. Each case runs its lines one after the other through `fixtures/run_command.py`.

The settings file is damaged, and PATH leads nowhere. So a line that the parser takes ends at the settings with exit code
20, before the command does anything, and a line that it does not take ends with a usage error and exit code 2.

c24d-workflow-<release>-<rule>: the questions of the guards-* cases, asked of the older releases that Python's tests compare
with. QUESTIONS leaves out what a release cannot answer: 2.7.0 does not read pull requests, and only 2.12.0 counts plan
rounds itself. 2.6.0 is not here, because the Rust Controller refuses it (D-031).
"""
import argparse
import gzip
import io
import json
import shlex
import subprocess
import sys
import tarfile
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
START = ["{PYTHON}", "{COMPONENT}/fixtures/run_command.py"]
PYTHON = ["{PYTHON}", "-s", "-S", "-B", "-P", "-m", "controller"]
RUST = ["{RUST_TARGET}/workflow-controller-parity-cli"]

#: Without `--version`, which does not look the same on purpose: tests/documents.rs has it.
DOCUMENTED = [
    # docs/install.md
    "status", "settings path", "settings show",
    # docs/run.md
    "inspect .", "explain .", "step .", "run --follow .", "follow .", "resume .", "run --max-steps 1 .",
    "run --review-external-round-cap 6 .", "notifications", "notifications --test",
    # docs/common-problems.md
    "usage --refresh --provider codex", "usage --check --provider codex",
    # README.md
    "--work-item placeholder explain placeholder", "--role-effort review-implementation=max run placeholder",
    # docs/guide/commands.md, how-it-works.md, troubleshooting.md, workers.md
    "inspect placeholder", "--work-item placeholder milestone-binding --new-pr placeholder",
    "--work-item placeholder milestone-binding --abandon placeholder", "--routing-config routing.json run placeholder",
    "run placeholder", "explain placeholder", "resume placeholder", "resume --abandon placeholder placeholder",
    "follow placeholder", "resume --abandon JOB_ID placeholder",
    "resume --abandon JOB_ID --acknowledge-unverifiable-worker placeholder", "step --follow placeholder",
    "run --follow placeholder",
    # docs/ai-workflow/CONTROLLER_GEN1_PLAN.md
    "--runtime-dir placeholder run placeholder --pause-file placeholder", "step placeholder",
    "--permission-mode bypassPermissions step placeholder",
]
#: test_docs.py::CommandRuleTest and test_plan_document_consistency.py::CommandLineHalfInstantiationTest,
#: ::OperatorDocumentCommandLineTest.
#: `milestone-binding . --new-pr` ends with 2 for want of --work-item, which `main` asks after the parser took the line.
RIGHT = [
    "--help", "step --help", "settings --help", "milestone-binding . --help", "step . --help", "step .",
    "run . --follow --max-steps 3", "--json inspect placeholder", "run placeholder --max-steps 1",
    "follow --run placeholder", "status", "settings show", "milestone-binding . --new-pr",
    "--runtime-dir x status", "--permission-mode X step placeholder",
]
#: The parser itself takes the first four, because `--help` ends it: `tools/check_docs.py` refuses what comes after.
WRONG = [
    "--help --bogus", "step --help --bogus", "milestone-binding . --help --bogus",
    "milestone-binding . --help --new-pr --abandon", "stpe --help", "step", "milestone-binding .", "step . --nope",
    "run . --max-steps zero", "settings", "", "step placeholder --permission-mode X", "follow --bogus placeholder",
]


def spec(label, note, lines):
    more = [part for line in lines for part in ("--then", json.dumps(shlex.split(line)))]

    def side(program, extra=()):
        return [*START, "--step", json.dumps(["write", "user/.config/workflow-controller/settings.json", "{x"]),
                "--env", "PATH={CWD}/nothing", *more, "--program", str(len(program)),
                "--discard", "user/.local", "--discard", "placeholder", "--discard", "x",
                *extra, "--", *program, "settings", "path"]

    return {"id": f"c24d-command-lines-{label}", "kind": "cli", "note": note,
            "argv": {"python": side(PYTHON, ["--pythonpath", "{ORACLE}"]), "rust": side(RUST)}, "cwd_tree": True}


FIELDS = ["checkpoint-fields", "self-review-fields", "ready-phases", "claims"]
QUESTIONS = {"2.7.0": FIELDS, "2.9.0": [*FIELDS, "pull-request"], "2.12.0": [*FIELDS, "pull-request", "plan-count"]}
#: The scripts that a release installs. The others in its folder are its own tests.
SCRIPTS = ["prepare-ai-review.sh", *(f"workflow_{name}.py" for name in (
    "fingerprint", "forge", "gate_policy", "protocol", "state", "test_harness"))]


def fixture(release):
    """The scripts of `release` as an archive that is the same each time for one version of zlib."""
    def git(*args):
        return subprocess.run(["git", *args], cwd=COMPONENT, check=True, capture_output=True).stdout

    plain = io.BytesIO()
    with tarfile.open(fileobj=plain, mode="w") as archive:
        for line in git("ls-tree", "--full-tree", f"v{release}", "payload/scripts/").decode().splitlines():
            mode, _, blob, path = line.split()
            if Path(path).name in SCRIPTS:
                entry = tarfile.TarInfo(f"scripts/{Path(path).name}")
                entry.mode, data = int(mode[-3:], 8), git("cat-file", "blob", blob)
                entry.size = len(data)
                archive.addfile(entry, io.BytesIO(data))
    return gzip.compress(plain.getvalue(), mtime=0)


def workflow_spec(release, rule):
    start = ["{PYTHON}", "{COMPONENT}/adapters/c24d_wrappers.py", rule,
             f"{{COMPONENT}}/fixtures/workflow-{release}-scripts.tar.gz", "--"]
    return {"id": f"c24d-workflow-{release}-{rule}", "kind": "cli",
            "note": f"What guards-{rule} asks the scripts of 2.29.22, asked of those of {release}.",
            "argv": {"python": [*start, "{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}",
                                "--path", "{COMPONENT}/adapters"],
                     "rust": [*start, "{RUST_TARGET}/workflow-controller-parity-shim"]}}


#: Slow cases: each gets a limit of its own (`../test_limits.py`).
LIMITED = frozenset((
    "command-lines-documented",
))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--fixtures", action="store_true")
    args = parser.parse_args(argv)
    if args.fixtures:
        for release in QUESTIONS:
            (COMPONENT / f"fixtures/workflow-{release}-scripts.tar.gz").write_bytes(fixture(release))
        return 0
    stale = []
    for found in (spec("documented", "Every command line that the documents state.", DOCUMENTED),
                  spec("right", "The command lines that the tests of the documents hold for right.", RIGHT),
                  spec("wrong", "The command lines that the tests of the documents hold for wrong.", WRONG),
                  *(workflow_spec(release, rule) for release, rules in QUESTIONS.items() for rule in rules)):
        if found["id"].removeprefix("c24d-") in LIMITED:
            found["timeout"] = 300
        path = COMPONENT / "cases" / found["id"] / "case.json"
        text = json.dumps(found, indent=2, ensure_ascii=False) + "\n"
        if args.check:
            if not path.is_file() or path.read_text("utf-8") != text:
                stale.append(found["id"])
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, "utf-8")
    if stale:
        print("stale:", *stale, file=sys.stderr)
    return 1 if stale else 0


if __name__ == "__main__":
    sys.exit(main())
