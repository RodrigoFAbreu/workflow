#!/usr/bin/env python3
"""Build a single G2 source mutation at a time and run its witness."""

import argparse
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[4]
SOURCE = ROOT / "rust/crates/workflow/src/generator_g2.rs"
FILES = SOURCE.with_suffix("") / "files.rs"
MUTANTS = [
    ("plan-id-required", SOURCE, 'if stage == "plan" && item.is_empty() {',
     'if stage == "plan" && false && item.is_empty() {', "args-plan-no-id"),
    ("slug-limit", SOURCE, "id.len() <= 64", "id.len() <= 65", "args-invalid-id-64"),
    ("skip-plan-preflight", SOURCE, "self.plan_preflight(item, requested_base, &base)?;",
     "let _ = self.plan_preflight(item, requested_base, &base);", "plan-wrong-base"),
    ("old-head-fallback", SOURCE, 'b"reviewed_implementation_head: "',
     'b"previous_head: "', "guard-old-manifest-fallback"),
    ("no-intent-to-add", SOURCE, 'self.index_intent("add", &untracked)?;',
     'let _ = &untracked;', "copy-rename-detached-modes"),
    ("no-intent-reset", SOURCE, 'let _ = self.index_intent("reset", &review.untracked);',
     'let _ = &review.untracked;', "paired:implementation-flat"),
    ("wrong-rename-path", FILES, "name = fields.next().ok_or(1)?;",
     "let _ = fields.next().ok_or(1)?;", "copy-rename-detached-modes"),
    ("allows-context-symlinks", FILES, "if is_link(path) {",
     "if is_link(path) && name.is_empty() {", "copy-containment"),
    ("context-trusts-intent", FILES, "|| review.untracked.iter().any(|file| file.as_bytes() == name)",
     "|| review.untracked.iter().any(|file| file.is_empty())", "copy-containment"),
    ("glob-keeps-old-staging", SOURCE, '"current.staging-",\n                ".pin.staging-",',
     '"current.testing-",\n                ".pin.staging-",', "finalize-plan-damaged-archive"),
    ("skip-staging-cleanup", SOURCE, "if !stage.done {", "if stage.done {",
     "plan-anchors-missing"),
    ("skip-amendment-archive-member", FILES, "if review.plan() && review.archive_root.join(AMENDMENT).is_file() {",
     "if !review.plan() && review.archive_root.join(AMENDMENT).is_file() {", "paired:p7-plan-amendment"),
    ("skip-changes-archive-member", FILES, 'tar.arg(CHANGES);',
     'let _ = CHANGES;', "paired:p7-post-fix-changes"),
    ("stale-manifest-warning", SOURCE, "} else if review.bundle.join(MANIFEST).is_file() {",
     "} else if !review.bundle.join(MANIFEST).is_file() {", "paired:p7-functional-inherited-manifest"),
    ("wrong-stage-finalize", SOURCE, '                review.stage,\n            ];',
     '                "implementation",\n            ];', "finalize-plan-damaged-archive"),
    ("output-only-at-the-end", SOURCE, "        self.flush().map_err(|error| {\n            self.out\n",
     "        Ok(()).map_err(|error: io::Error| {\n            self.out\n", "output-plan-closed-pipe"),
    ("output-only-at-the-end-in-place", SOURCE, "        self.flush().map_err(|error| {\n            self.out\n",
     "        Ok(()).map_err(|error: io::Error| {\n            self.out\n", "output-implementation-full"),
    ("closing-words-end-like-python", SOURCE, "Some(EPIPE) => 128 + 13,",
     "Some(EPIPE) => i32::from(crate::UNWRITTEN_STATUS),", "output-flat-closed-pipe"),
    ("every-start-failure-is-a-missing-git", SOURCE, "RunFailure::Spawn(error) if error.errno != SpawnError::ENOENT =>",
     "RunFailure::Spawn(error) if error.errno < 0 =>", "copy-intent-too-many-functional-review"),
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
    env = dict(os.environ, TMPDIR=str(scratch), CARGO_BUILD_JOBS="4", PYTHONDONTWRITEBYTECODE="1")
    build = ["cargo", "build", "--locked", "-p", "workflow"]
    killed = survived = errors = 0
    try:
        for name, file, old, new, witness in MUTANTS:
            if opts.only and name not in opts.only:
                continue
            original = file.read_bytes()
            source = original.decode()
            if source.count(old) != 1:
                print(f"ANCHOR ERROR {name}", flush=True)
                errors += 1
                continue
            try:
                file.write_text(source.replace(old, new))
                built = run(build, ROOT / "rust", env, scratch / f"{name}.build.log")
            finally:
                file.write_bytes(original)
            if built.returncode:
                print(f"BUILD ERROR {name}", flush=True)
                errors += 1
                continue
            paired = witness.startswith("paired:")
            if paired:
                command = [sys.executable, "rust/parity/tools/g2/paired.py", "--scratch",
                           str(scratch / "pairs"), "--only", witness.split(":")[1]]
            else:
                command = [sys.executable, "rust/parity/parity.py", "both",
                           f"rust/parity/cases/g2-{witness}", "--require-rust"]
            log = scratch / f"{name}.check.log"
            run(command, ROOT, env, log)
            output = log.read_text(errors="replace")
            if ("FAIL " if paired else "FAIL     ") in output or (
                paired and "AssertionError" in output and "archive_member" in output
            ):
                killed += 1
                print(f"KILLED {name} by {witness}", flush=True)
            elif ("PASS " if paired else "PASS     ") in output:
                survived += 1
                print(f"SURVIVED {name}", flush=True)
            else:
                errors += 1
                print(f"CHECK ERROR {name}", flush=True)
    finally:
        if run(build, ROOT / "rust", env, scratch / "restore.build.log").returncode:
            raise RuntimeError("restored source failed to build")
    print(f"{killed} killed, {survived} survived, {errors} errors")
    return int(bool(survived or errors))


if __name__ == "__main__":
    sys.exit(main())
