#!/usr/bin/env python3
"""Write the shipped-* cases: the installed program `workflow-controller` itself, against the published Python Controller.

    gen_shipped_cases.py           write every case.json
    gen_shipped_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`, and for a case of a difference
`parity.py record-rust`. The Rust side of each case runs `{RUST_TARGET}/workflow-controller` and no other program of the
build, so that the packed program of a release can take its place. That program has its own version and commit, and no
switch for the cases, so a case only asks what does not depend on the build, or masks the program's identity as a whole
(`run_command.py --identity`). All run through `fixtures/run_command.py`.
"""
import argparse
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
START = ["{PYTHON}", "{COMPONENT}/fixtures/run_command.py"]
#: The release that the admission case installs, and its real scripts.
ADMITTED = "2.29.22"
SCRIPTS = f"{{COMPONENT}}/fixtures/workflow-{ADMITTED}-scripts.tar.gz"
INSTALLED = ["{PYTHON}", "{COMPONENT}/fixtures/installed_workflow.py", SCRIPTS, ADMITTED]
PYTHON = ["{PYTHON}", "-s", "-S", "-B", "-P", "-m", "controller"]
RUST = ["{RUST_TARGET}/workflow-controller"]
SELF_COPY = "DIV-CONTROLLER-SELF-COPY"
FOUND = {}

#: The record of an installation, as the Manager writes it; the Controller reads these fields of it.
INSTALLATION = {"schema_version": 1, "workflow_version": "2.29.22", "profile": "full"}
#: A stand-in for the Manager. It notes each call, and its `verify` fails when the installed file is not the shipped one.
MANAGER = """#!/bin/sh
echo "$1 $2" >> "$(dirname "$0")/../manager.log"
if [ "$1" = verify ] && [ "$(cat "$2/installed.md")" != shipped ]; then
  echo "modified: installed.md"
  exit 1
fi
echo "$1: ok"
"""
#: The pinned identity of a program is its own: each build writes another.
NO_IDENTITY = ["--discard", "rt/identity.json"]


def case(label, command, setup=(), then=(), defect=None, note=None, start=START):
    name = f"shipped-{label}"
    assert name not in FOUND, name

    def side(program, extra=()):
        more = [part for words in then for part in ("--then", json.dumps(words))]
        more += ["--program", str(len(program))] if then or "--identity" in setup else []
        return [*start, *setup, *more, *extra, "--", *program, *command]

    spec = {"id": name, "kind": "cli", "note": note,
            "argv": {"python": side(PYTHON, ["--pythonpath", "{ORACLE}"]), "rust": side(RUST)}, "cwd_tree": True}
    if defect:
        spec["defect"] = defect
    FOUND[name] = spec


def step(*parts):
    return ["--step", json.dumps(list(parts))]


def job(root, name, status, created, **fields):
    record = {"job_id": name, "status": status, "created_at": created, "target_repo": "{CWD}/repo",
              "work_item_id": "item-a", "selected_action": "/milestone-plan item-a", **fields}
    return step("write", f"{root}/jobs/{name}.json", json.dumps(record))


def cases():
    root = ["--runtime-dir", "rt"]
    case("help", ["--help"], note="The command list.")
    case("help-step", ["step", "--help"], note="The options of one command.")

    # A command of `status` pins its identity in the runtime root, and a later one shows that record, which is each build's
    # own, with the places of the machine. So the two forms get a runtime root each.
    def both_forms(label, setup, note, *extra):
        words = [*root, "status"]
        case(label, words, [*setup("rt"), *setup("rt2"), *extra, "--identity", *NO_IDENTITY, "--discard", "rt2/identity.json"],
             then=[["--runtime-dir", "rt2", "--json", "status"]], defect=SELF_COPY, note=note)

    both_forms("status-empty", lambda place: step("mkdir", place),
               "An empty runtime root. The program says what it is: a binary, where Python is a package.")
    jobs = (("shipped-finished", "FINISHED", "2016-01-01T00:00:00Z"), ("shipped-pending", "PLANNED", "2016-01-02T00:00:00Z"))
    both_forms("status-jobs", lambda place: [part for stored in jobs for part in job(place, *stored)],
               "A finished and a pending job: the program reads stored records.",
               *[part for _, _, created in jobs for part in ("--age", created)])

    repo = step("git", "repo")
    installed = [*repo, *step("write", "repo/.workflow-manager/installation.json", json.dumps(INSTALLATION)),
                 *step("write", "bin/workflow-manager", MANAGER, "755")]

    # The Manager is named from the working folder: `run_command.py` replaces `{CWD}` only in the first run of a case.
    def refusal(label, target, manager, setup, note):
        words = [*(["--workflow-manager", manager] if manager else []), *root]
        case(f"refuse-{label}", [*words, "inspect", target], [*setup, *NO_IDENTITY],
             then=[[*words, "--json", "inspect", target]], note=note)

    refusal("no-repo", "plain", None, step("mkdir", "plain"), "A folder that is in no repository.")
    refusal("not-installed", "repo", None, repo, "A repository without the Workflow.")
    refusal("changed", "repo", "bin/workflow-manager",
            [*installed, *step("write", "repo/installed.md", "edited\n")],
            "An installed file changed: the `verify` of the Manager refuses the repository.")
    refusal("no-manager", "repo", "nowhere/workflow-manager", installed,
            "--workflow-manager names nothing. No other Manager is looked for.")


    words = ["--workflow-manager", "bin/workflow-manager", *root]
    case("admit", [*words, "inspect", "repo"], [*step("write", "bin/workflow-manager", MANAGER, "755"), *NO_IDENTITY],
         start=INSTALLED,
         note=f"The scripts of Workflow {ADMITTED} are installed: the release is admitted. The Manager is a stand-in. Text form only:"
              " `--json` shows the identity of the program, which each build has its own.")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    cases()
    stale = []
    for name, spec in FOUND.items():
        path = CASES / name / "case.json"
        text = json.dumps({key: value for key, value in spec.items() if value is not None}, indent=2) + "\n"
        if args.check:
            stale += [] if path.exists() and path.read_text("utf-8") == text else [name]
        else:
            path.parent.mkdir(exist_ok=True)
            path.write_text(text, "utf-8")
    extra = sorted(path.parent.name for path in CASES.glob("shipped-*/case.json") if path.parent.name not in FOUND)
    if stale or extra:
        print("differ from the generator:", *stale, *extra, file=sys.stderr)
        return 1
    print(f"{len(FOUND)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
