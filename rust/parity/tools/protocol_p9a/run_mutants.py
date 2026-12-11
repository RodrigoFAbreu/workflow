#!/usr/bin/env python3
"""Build mutants in a scratch copy and compare each to the full (or selected) P9a corpus.

Each mutant's result is the sorted list of failing case ids (its kill set). With `--kept FILE`
the report also holds each kill set restricted to the kept ids, and the run fails unless every
mutant the full corpus kills is killed by a kept case too."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

REPO = Path(__file__).resolve().parents[4]
PARITY = REPO / "rust/parity"
from mutants import EQUIVALENT, MUTANTS  # noqa: E402


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cases", type=Path)
    parser.add_argument("work", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--cases-from", type=Path)
    parser.add_argument("--only", nargs="+")
    parser.add_argument("--kept", type=Path, help="the kept ids: report each kill set restricted to them")
    parser.add_argument("--equivalent", action="store_true", help="run EQUIVALENT instead of MUTANTS")
    parser.add_argument("--jobs", default="8")
    args = parser.parse_args()
    mutants = ([(name, old, new, *extra) for name, (old, new, _reason, *extra) in EQUIVALENT.items()]
               if args.equivalent else MUTANTS)
    work = args.work.resolve()
    if work.is_relative_to(REPO):
        parser.error("work must be outside the checkout")
    work.mkdir(parents=True, exist_ok=True)
    workspace = work / "rust"
    if workspace.exists():
        shutil.rmtree(workspace)
    shutil.copytree(REPO / "rust", workspace,
                    ignore=lambda path, names: {n for n in names if n in {"target", "cases", "__pycache__"}})
    shutil.copytree(REPO / "scripts", work / "scripts", dirs_exist_ok=True,
                    ignore=shutil.ignore_patterns("__pycache__"))
    target = work / "target"
    env = dict(os.environ, CARGO_BUILD_JOBS="4", CARGO_TARGET_DIR=str(target),
               PARITY_RUST_TARGET=str(target / "debug"), TMPDIR=str(work), PYTHONDONTWRITEBYTECODE="1")
    sources = workspace / "crates/workflow-core/src"
    default = "protocol_reconcile.rs"
    report = work / "report.json"
    commands = [
        ["cargo", "build", "--locked", "-q", "-p", "workflow-core", "--bin", "workflow-core-parity-shim",
         "--bin", "workflow-core-protocol-cli"],
        [sys.executable, str(PARITY / "parity.py"), "check", str(args.cases.resolve()),
         "--require-rust", "--jobs", args.jobs, "--report", str(report)],
    ]
    if args.cases_from:
        commands[1] += ["--cases-from", str(args.cases_from.resolve())]

    def run(command, log):
        with log.open("w") as handle:
            return subprocess.run(command, cwd=workspace, env=env, stdout=handle,
                                  stderr=subprocess.STDOUT, timeout=600).returncode

    def check(name):
        report.unlink(missing_ok=True)
        status = run(commands[1], work / (name + "-check.log"))
        if status not in (0, 1) or not report.is_file():
            raise SystemExit(f"harness failed for {name}: exit {status}")
        rows = json.loads(report.read_text())["cases"]
        errors = [cid for cid, outcome, *_ in rows if outcome not in ("PASS", "DIVERGED", "FAIL")]
        if errors:
            raise SystemExit(f"harness errors for {name}: {errors[:10]}")
        return sorted(cid for cid, outcome, *_ in rows if outcome == "FAIL")

    for name in {default, *(extra[0] for _, _, _, *extra in mutants if extra)}:
        (sources / name).touch()  # A reused target may hold the last mutant from a previous run.
    if run(commands[0], work / "control-build.log"):
        raise SystemExit("control build failed")
    assert not check("control"), "control failed parity"
    results = {}
    for name, old, new, *extra in mutants:
        if args.only and name not in args.only:
            continue
        source = sources / (extra[0] if extra else default)
        original = source.read_text()
        assert original.count(old) == 1, (name, original.count(old))
        source.write_text(original.replace(old, new))
        try:
            if run(commands[0], work / (name + "-build.log")):
                results[name] = {"build_error": (work / (name + "-build.log")).read_text()}
            else:
                results[name] = check(name)
            print(name, len(results[name]) if isinstance(results[name], list) else "BUILD ERROR", flush=True)
            args.out.write_text(json.dumps(results, indent=2) + "\n")
        finally:
            source.write_text(original)
    if args.kept:
        kept = set(args.kept.read_text().split())
        restricted = {name: sorted(set(ids) & kept) for name, ids in results.items() if isinstance(ids, list)}
        args.out.write_text(json.dumps({"full": results, "kept": restricted}, indent=2) + "\n")
        lost = [name for name, ids in results.items() if isinstance(ids, list) and ids and not restricted[name]]
        print("killed on the full set:", sum(bool(ids) for ids in results.values() if isinstance(ids, list)),
              "on the kept set:", sum(bool(ids) for ids in restricted.values()), "lost:", lost)
        if lost:
            return 1
    return int(any(not isinstance(outcome, list) for outcome in results.values()))


if __name__ == "__main__":
    raise SystemExit(main())
