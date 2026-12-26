#!/usr/bin/env python3
"""Build a scratch copy of the CLI and check that A2c cases reject mutations.

Usage: python3 rust/parity/tools/a2c/mutants.py SCRATCH_DIRECTORY
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[4]
SOURCE = Path("rust/crates/workflow-core/src")
PARITY = ROOT / "rust/parity/parity.py"
MUTANTS = (
    (
        "release-rejects-confirmed-owner",
        "step_a2c.rs",
        '&option_value(ctx, "--confirmation"),',
        "&Value::Null,",
        "a2c-release-entry",
    ),
    (
        "complete-skips-durability-check",
        "step_a2c.rs",
        '!= Some("COMPLETE")',
        '== Some("never-complete")',
        "a2c-complete-not-durable",
    ),
    (
        "generation-omits-supersession",
        "step_a2c/generation.rs",
        "if let Some(superseded) = superseded {",
        "if let Some(superseded) = superseded.filter(|_| false) {",
        "a2c-generation-same-content",
    ),
    (
        "resume-changes-confirmation-line",
        "step_a2c/resume.rs",
        'format!("Resume-Confirmation: {text}")',
        'format!("Resume-Approval: {text}")',
        "a2c-resume-ok",
    ),
    (
        "recovery-uses-supplied-supersession",
        "step_a2c/provenance.rs",
        'Some(&observed)',
        'Some(ctx.opts.get("--superseded").expect("required option"))',
        "a2c-recover-superseded-mismatch",
    ),
    (
        "generation-answers-with-an-older-record",
        "step_a2c/generation.rs",
        'Err(error) if error.class_name() == "MissingWorkItemArtifactsDeclarationError" => {',
        "Err(_) => {",
        "a2c-generation-recorded-then-protected",
    ),
)


def check(case, target, report):
    env = dict(os.environ, PARITY_RUST_TARGET=str(target))
    result = subprocess.run(
        [sys.executable, str(PARITY), "check", case, "--require-rust", "--report", str(report)],
        cwd=ROOT, env=env, capture_output=True, text=True, timeout=120,
    )
    if not report.is_file():
        raise ValueError(f"{case}: harness did not write a report\n{result.stdout}{result.stderr}")
    info = json.loads(report.read_text())
    report.unlink()
    rows = info["cases"]
    if len(rows) != 1 or rows[0][0] != case or rows[0][1] not in {"PASS", "DIVERGED", "FAIL"}:
        raise ValueError(f"{case}: invalid check result\n{result.stdout}{result.stderr}")
    return rows[0][1]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("scratch", type=Path)
    dir_path = parser.parse_args().scratch.resolve()
    if dir_path.is_relative_to(ROOT):
        parser.error("scratch must be outside the checkout")
    dir_path.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, CARGO_BUILD_JOBS="4")
    with tempfile.TemporaryDirectory(prefix="a2c-mutants-", dir=dir_path) as directory:
        work = Path(directory)
        shutil.copytree(
            ROOT / "rust", work / "rust",
            ignore=shutil.ignore_patterns("target", "cases", "__pycache__"),
        )
        target = work / "target"
        env["CARGO_TARGET_DIR"] = str(target)
        command = ["cargo", "build", "--quiet", "-p", "workflow"]
        build_dir = work / "rust"
        report = work / "report.json"
        subprocess.run(command, cwd=build_dir, env=env, check=True, timeout=1800)
        control = {case: check(case, target / "debug", report) for *_, case in MUTANTS}
        if any(result not in {"PASS", "DIVERGED"} for result in control.values()):
            raise ValueError(f"unmodified CLI failed control cases: {control}")
        print(f"control: {len(control)} cases matched", flush=True)

        survivors = []
        for name, file, old, new, case in MUTANTS:
            path = work / SOURCE / file
            source = path.read_text()
            if source.count(old) != 1:
                raise ValueError(f"{name}: expected one occurrence in {file}")
            path.write_text(source.replace(old, new))
            try:
                subprocess.run(command, cwd=build_dir, env=env, check=True, timeout=1800)
                status = check(case, target / "debug", report)
                if status != "FAIL":
                    survivors.append(name)
                print(f"{name}: {'killed' if status == 'FAIL' else 'survived'} by {case}", flush=True)
            finally:
                path.write_text(source)
        print(f"{len(MUTANTS) - len(survivors)} of {len(MUTANTS)} mutants killed", flush=True)
        return bool(survivors)


if __name__ == "__main__":
    sys.exit(main())
