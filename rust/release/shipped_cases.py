#!/usr/bin/env python3
"""Run the recorded parity cases with the packed program, not a debug build.

    shipped_cases.py --component workflow-manager --program PATH [--repo .] [--jobs N] [--report FILE]

The program is copied alone into an empty folder, and `parity.py check` runs there
(PARITY_RUST_TARGET) every case that runs `{RUST_TARGET}/<component>` and no other program of the
build. A case that needs a parity-only program cannot use the packed one: it is counted and its
program is named, and `--report` lists every such case. `shipped_cases.json` beside this file holds,
for each component, the smallest number of cases that must pass and the cases whose recording is
that of a build without a version (a release has one, so they cannot match).

It fails when no case ran, when a case fails, when fewer pass than the data file says, and when
the data file names a case that would not run anyway. A case that hits its time limit is run once
more, alone. Exit codes: 0 good, 1 failed, 2 usage. Standard library only.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

DATA = Path(__file__).resolve().with_name("shipped_cases.json")
CASES = {
    "workflow": "rust/parity/cases",
    "workflow-manager": "rust/parity/components/manager/cases",
    "workflow-controller": "rust/parity/components/controller/cases",
}
BINARY = re.compile(r"\{RUST_TARGET\}/([A-Za-z0-9_-]+)")
TIMED_OUT = re.compile(r"^ERROR +(\S+?):.* side timed out after ")
PASSED = ("PASS", "DIVERGED")


class Failed(Exception):
    pass


def binaries(spec: dict) -> set[str]:
    """The programs of the Rust build that the Rust side of a case runs."""
    if spec.get("kind") == "cli":
        argv = (spec.get("argv") or {}).get("rust")
    else:
        argv = (spec.get("function") or {}).get("rust_shim")
    return {name for part in argv or [] for name in BINARY.findall(part)}


def classify(cases: Path, component: str,
             versioned: list[str]) -> tuple[list[str], dict[str, list[str]]]:
    """(the cases to run, {why not: the others})."""
    run, left = [], {}
    for path in sorted(cases.rglob("case.json")):
        case = path.parent.name
        used = binaries(json.loads(path.read_text(encoding="utf-8")))
        others = sorted(used - {component})
        if not used:
            why = "runs no program of the build"
        elif others:
            why = "needs " + " and ".join(others)
        elif case in versioned:
            why = "records a build without a version"
        else:
            run.append(case)
            continue
        left.setdefault(why, []).append(case)
    unused = sorted(set(versioned) - set(left.get("records a build without a version", [])))
    if unused:
        raise Failed(f"the data file names cases that would not run anyway: {', '.join(unused)}")
    return run, left


def check(parity: Path, cases: Path, ids: list[str], folder: Path, jobs: int,
          scratch: Path) -> tuple[dict[str, str], list[str]]:
    """Run `ids` once: ({case: status}, the cases that hit their time limit)."""
    listed, report = scratch / "cases.txt", scratch / "report.json"
    listed.write_text("".join(f"{case}\n" for case in ids), encoding="utf-8")
    report.unlink(missing_ok=True)
    env = {**os.environ, "PARITY_RUST_TARGET": str(folder), "PYTHONDONTWRITEBYTECODE": "1"}
    argv = [sys.executable, str(parity), "check", str(cases), "--cases-from", str(listed),
            "--require-rust", "--jobs", str(jobs), "--report", str(report)]
    slow = []
    with subprocess.Popen(argv, env=env, stdout=subprocess.PIPE, text=True,
                          errors="replace") as running:
        for line in running.stdout:
            # The passes are thousands of lines; everything else is shown.
            if not line.startswith(("PASS ", "normalizers: ")):
                sys.stdout.write(line)
            found = TIMED_OUT.match(line)
            if found:
                slow.append(found.group(1))
    if not report.is_file():
        raise Failed(f"parity.py exited {running.returncode} and wrote no report")
    return {row[0]: row[1] for row in json.loads(report.read_text(encoding="utf-8"))["cases"]}, slow


def judge(statuses: dict[str, str], ids: list[str], minimum: int) -> list[str]:
    problems = []
    passed = sum(statuses.get(case) in PASSED for case in ids)
    bad = [case for case in ids if statuses.get(case) not in PASSED]
    if bad:
        shown = ", ".join(f"{case} ({statuses.get(case, 'not run')})" for case in bad[:10])
        problems.append(f"{len(bad)} case(s) did not pass: {shown}")
    if passed < minimum:
        problems.append(f"{passed} case(s) passed, fewer than the {minimum} of the data file")
    return problems


def shipped(component: str, program: Path, repo: Path, data: Path, jobs: int,
            report: Path | None) -> int:
    wanted = json.loads(data.read_text(encoding="utf-8")).get(component)
    if wanted is None:
        raise Failed(f"{data.name} has no entry for {component}")
    if not (program.is_file() and os.access(program, os.X_OK)):
        raise Failed(f"{program} is not a program")
    repo = repo.resolve()
    cases, parity = repo / CASES[component], repo / "rust/parity/parity.py"
    ids, left = classify(cases, component, list(wanted.get("versioned", {})))
    for why, others in sorted(left.items()):
        print(f"not run: {len(others)} case(s): {why}")
    if not ids:
        raise Failed(f"no case ran: none under {CASES[component]} can use the packed {component}")
    print(f"running {len(ids)} case(s) with the packed {component}", flush=True)
    with tempfile.TemporaryDirectory(prefix="shipped-cases-") as scratch:
        folder = Path(scratch, "program")
        folder.mkdir()
        shutil.copy2(program, folder / component)
        statuses, slow = check(parity, cases, ids, folder, jobs, Path(scratch))
        if slow:
            print(f"running {len(slow)} case(s) again, alone: time limit", flush=True)
            statuses |= check(parity, cases, slow, folder, 1, Path(scratch))[0]
    problems = judge(statuses, ids, wanted["minimum"])
    passed = sum(statuses.get(case) in PASSED for case in ids)
    print(f"{component}: {passed} passed of {len(ids)} run, "
          f"{sum(map(len, left.values()))} not run")
    if report:
        report.write_text(json.dumps({"component": component, "statuses": statuses,
                                      "not_run": left, "problems": problems},
                                     indent=1, sort_keys=True) + "\n", encoding="utf-8")
    for problem in problems:
        print(f"shipped_cases.py: {problem}", file=sys.stderr)
    return 1 if problems else 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--component", required=True, choices=CASES)
    parser.add_argument("--program", type=Path, required=True, help="the program out of the archive")
    parser.add_argument("--repo", type=Path, default=Path("."))
    parser.add_argument("--data", type=Path, default=DATA)
    parser.add_argument("--jobs", type=int, default=3)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args(argv)
    try:
        return shipped(args.component, args.program.resolve(), args.repo, args.data, args.jobs,
                       args.report)
    except (Failed, OSError, ValueError) as error:
        print(f"shipped_cases.py: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
