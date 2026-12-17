#!/usr/bin/env python3
"""Build one G1 source mutation at a time and check it against its witness cases.

The working copy of the source is restored after each build. The final build
restores the original executable in the usual Cargo target directory.
"""

import argparse
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[4]
SOURCE = ROOT / "rust/crates/workflow-core/src/generator_g1.rs"

MUTANTS = [
    ("preflight-base",
     "metadata.base_commit.as_str().map(OsStr::new) != Some(base)",
     "metadata.base_commit.as_str().is_none() && base.is_empty()",
     "plan-preflight-base"),
    ("preflight-mirror",
     "if !py_eq(mirror, &metadata.plan_revision) {",
     "if py_eq(mirror, &metadata.plan_revision) {",
     "plan-preflight-revision"),
    ("bound-exemption",
     "assert_plan_checkpoint_anchors(git, root, item, None, Some(&pin), true)",
     "assert_plan_checkpoint_anchors(git, root, item, None, Some(&pin), false)",
     "plan-check-pin-ready-exemption"),
    ("pin-sweep",
     '.and_then(|()| assert_plan_governing_version_sweep(git, root, item, None, Some(&pin), true))',
     "",
     "plan-check-pin-sweep"),
    ("guard-accepted-step",
     "let next = revision.plus_one().to_value();",
     "let next = revision.plus_one().plus_one().to_value();",
     "implementation-guard-step"),
    ("guard-comparison-uses-head",
     "if previous == head {",
     "if recorded.as_str() == Some(previous) {",
     "implementation-guard-verified-fresh-step"),
    ("seed-relative-destination",
     "let bundle = py_join(root, path_arg(args, 2)?);\n    seed_plan_review_inputs(root, item, &bundle)?;",
     "let bundle = path_arg(args, 2)?;\n    seed_plan_review_inputs(root, item, bundle)?;",
     "plan-seed-inputs-priority"),
    ("refresh-relative-bundle",
     "let bundle = path_arg(args, 2)?;\n    let metadata",
     "let bundle = &py_join(root, path_arg(args, 2)?);\n    let metadata",
     "plan-refresh-pin-paths-use-different-roots"),
    ("amendment-delete-resolved",
     'if py_get(&latest, "resolved_at_plan_revision")?.is_some_and(|value| !value.is_null()) {',
     'if py_get(&latest, "resolved_at_plan_revision")?.is_some_and(|value| value.is_null()) {',
     "plan-amendment-diff-closed"),
    ("realpath-containment",
     'Ok(relative) if !relative.as_os_str().is_empty() => {',
     'Ok(relative) if relative.as_os_str().is_empty() => {',
     "realpath-normal"),
    ("realpath-accept-outside",
     '_ => (b"its real path lies outside the repository".to_vec(), 1),',
     '_ => (b"outside".to_vec(), 0),',
     "realpath-symlink-outside"),
    ("amendment-use-current-paths-only",
     "Ok(classification) => protected = classification.protected.union(&protected),",
     "Ok(_) => {}",
     "plan-amendment-diff-union-and-diff-opts"),
    ("amendment-git-environment",
     "GitEnv::NoDiffOpts, None",
     "GitEnv::Inherit, None",
     "plan-amendment-diff-union-and-diff-opts"),
    ("plan-changes-staging-operand",
     "staging_pin_dir: Some(path_arg(args, 5)?)",
     "staging_pin_dir: Some(path_arg(args, 4)?)",
     "plan-changes-both-sections"),
    ("implementation-changes-revision-spelling",
     "revision == implementation_revision(&new_text)",
     "revision.map(|v| v.trim_start_matches('0')) == implementation_revision(&new_text).map(|v| v.trim_start_matches('0'))",
     "implementation-changes-different-digit-spelling"),
    ("token-hex-case", 'write!(hex, "{byte:02x}")', 'write!(hex, "{byte:02X}")', "token-fixed"),
    ("realpath-lossy-output",
     "relative.as_os_str().as_bytes().to_vec()",
     "relative.to_string_lossy().as_bytes().to_vec()",
     "realpath-nonutf8"),
]


def run(command, cwd, env, log):
    with log.open("wb") as stream:
        return subprocess.run(command, cwd=cwd, env=env, stdout=stream, stderr=subprocess.STDOUT)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument("--only", action="append", choices=[m[0] for m in MUTANTS])
    opts = parser.parse_args()
    scratch = opts.scratch.resolve()
    scratch.mkdir(parents=True, exist_ok=True)
    baseline = SOURCE.read_bytes()
    source = baseline.decode()
    env = dict(os.environ, TMPDIR=str(scratch), CARGO_BUILD_JOBS="4", PYTHONDONTWRITEBYTECODE="1")
    build = ["cargo", "build", "--locked", "-p", "workflow"]
    parity = ["python3", "rust/parity/parity.py", "check"]
    killed = survived = errors = 0
    try:
        for name, old, new, witness in MUTANTS:
            if opts.only and name not in opts.only:
                continue
            if source.count(old) != 1:
                raise ValueError(f"{name}: mutation anchor must occur exactly once")
            SOURCE.write_text(source.replace(old, new))
            try:
                result = run(build, ROOT / "rust", env, scratch / f"{name}.build.log")
            finally:
                SOURCE.write_bytes(baseline)
            if result.returncode:
                errors += 1
                print(f"BUILD ERROR {name}", flush=True)
                continue
            case = f"g1-{witness}"
            log = scratch / f"{name}.check.log"
            run([*parity, case, "--require-rust"], ROOT, env, log)
            log_text = log.read_text()
            if "FAIL     " in log_text:
                killed += 1
                print(f"KILLED {name} by {case}", flush=True)
            elif "PASS     " in log_text or "DIVERGED " in log_text:
                survived += 1
                print(f"SURVIVED {name}", flush=True)
            else:
                errors += 1
                print(f"CHECK ERROR {name}", flush=True)
    finally:
        if SOURCE.read_bytes() != baseline:
            SOURCE.write_bytes(baseline)
        result = run(build, ROOT / "rust", env, scratch / "restore.build.log")
        if result.returncode:
            raise RuntimeError("the restored source failed to build")
    print(f"{killed} killed, {survived} survived, {errors} errors")
    return int(bool(survived or errors))


if __name__ == "__main__":
    raise SystemExit(main())
