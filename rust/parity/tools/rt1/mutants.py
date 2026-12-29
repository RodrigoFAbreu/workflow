#!/usr/bin/env python3
"""Build a one-site Rust mutant, check its RT1 pins and restore the original.
Usage: mutants.py SCRATCH OUT.json [LABEL ...]"""
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[4]
SRC = ROOT / "rust/crates/workflow-core/src"
R = "retention.rs"
W = "retention/walk.rs"
C = "retention/cli.rs"
UNIT_PINS = {
    "proc-missing-is-absent": "retention::walk::tests::missing_proc_descriptor_is_unreadable",
}
MUTANTS = [
    ("approval-precedence", R, '&& py_truthy(&approval["approved_review_content_id"])', "",
     ["anchor-approval-empty-id", "anchor-approval-empty-head"]),
    ("strict-ls-files-utf8", R, "std::str::from_utf8(&stdout)", "std::str::from_utf8(&stdout[..0])",
     ["tracked-invalid-utf8", "tracked-nul-filter"]),
    ("family-open", R, "any(|key| !phase(items, key))", "any(|key| phase(items, key))",
     ["report-family"]),
    ("candidate-tie", R, "a.1.cmp(b.1)", "b.1.cmp(a.1)",
     ["report-family"]),
    ("query-none", R, '&items[id], "no_pull_request"', '&items[id], "pr_not_merged:none"',
     ["report-query-reasons"]),
    ("keep-recent", R, "if index < KEEP_RECENT {", "if index <= KEEP_RECENT {",
     ["report-full", "main-full-text", "main-full-json"]),
    ("ttl-boundary", R, "age > i128::from(ttl_days)", "age >= i128::from(ttl_days)",
     ["archive-exact-ttl", "archive-before-prunable", "archive-first-prunable"]),
    ("future-age", R, "(i128::from(now) - i128::from(modified)).max(0)", "i128::from(now) - i128::from(modified)",
     ["archive-future"]),
    ("archive-class", R, 'classes.get(stem).copied().unwrap_or("other")',
     'classes.get(stem).copied().unwrap_or("finished")',
     ["report-full", "main-full-json"]),
    ("present-archive-type", R, "Ok(info) if info.is_file() => {", "Ok(info) if !info.is_dir() => {",
     ["archive-link", "report-full"]),
    ("root-link", W, "O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC", "O_DIRECTORY | O_CLOEXEC",
     ["report-review-root-link"]),
    ("root-requires-directory", W, "O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC", "O_NOFOLLOW | O_CLOEXEC",
     ["report-review-root-file"]),
    ("proc-stat-follows-links", W, "        fs::symlink_metadata(path)\n", "        fs::metadata(path)\n",
     ["report-full", "main-full-json"]),
    ("proc-missing-is-absent", W, "            unreadable(self.errors, self.root, &error);\n"
     "            self.complete = false;\n            return;",
     "            let _ = error;\n            return;", []),
    ("special-files", W, "Ok(info) if info.is_file() => {", "Ok(info) if !info.is_dir() => {",
     ["report-full", "main-full-text"]),
    ("partial-folder", C, 'let complete = folder["complete"] != false;', 'let complete = true;',
     ["main-incomplete", "text-partial-views"]),
    ("cli-warning", C, 'if report["complete"] == false {', 'if report["complete"] == true {',
     ["main-incomplete-json", "main-empty-text"]),
    ("max-ttl", C, "const MAX_TTL_DAYS: i64 = 3650;", "const MAX_TTL_DAYS: i64 = 3651;",
     ["main-ttl-overflow"]),
]


def main():
    scratch, output = map(Path, sys.argv[1:3])
    scratch = scratch.resolve()
    wanted = set(sys.argv[3:])
    env = {**os.environ, "CARGO_BUILD_JOBS": "4", "TMPDIR": str(scratch),
           "PYTHONDONTWRITEBYTECODE": "1"}
    build = ["cargo", "build", "--locked", "--offline", "-p", "workflow-core",
             "--bin", "workflow-core-parity-shim"]
    suite = ROOT / "rust/parity"
    results = {}
    manifest = scratch / "mutant-cases.txt"
    try:
        for label, file, old, new, cases in MUTANTS:
            if wanted and label not in wanted:
                continue
            path = SRC / file
            original = path.read_text()
            assert original.count(old) == 1, (label, original.count(old))
            try:
                path.write_text(original.replace(old, new, 1))
                if label in UNIT_PINS:
                    pin = UNIT_PINS[label]
                    checked = subprocess.run(
                        ["cargo", "test", "--locked", "--offline", "-p", "workflow-core",
                         "--lib", pin, "--", "--exact"],
                        cwd=ROOT / "rust", env=env, capture_output=True, text=True)
                    if checked.returncode == 0:
                        if f"test {pin} ... ok" not in checked.stdout:
                            raise RuntimeError(f"{label}: unit pin did not run")
                        failures = []
                    elif f"test {pin} ... FAILED" in checked.stdout:
                        failures = [pin]
                    else:
                        raise RuntimeError(f"{label}:\n{checked.stdout}\n{checked.stderr}")
                    results[label] = failures
                    print(f"{label}: {len(failures)} kill(s) {', '.join(failures)}", flush=True)
                    continue
                compiled = subprocess.run(build, cwd=ROOT / "rust", env=env, capture_output=True, text=True)
                if compiled.returncode:
                    raise RuntimeError(f"{label} did not compile:\n{compiled.stderr}")
                manifest.write_text("".join(f"rt1-{case}\n" for case in cases))
                checked = subprocess.run(
                    [sys.executable, "parity.py", "check", "cases", "--cases-from", str(manifest),
                     "--require-rust"], cwd=suite, env=env, capture_output=True, text=True)
                if checked.returncode not in (0, 1) or "ERROR" in checked.stdout:
                    raise RuntimeError(f"{label}:\n{checked.stdout}\n{checked.stderr}")
                failures = [line.split()[1].removesuffix(":") for line in checked.stdout.splitlines()
                            if line.startswith("FAIL ")]
                results[label] = failures
                print(f"{label}: {len(failures)} kill(s) {', '.join(failures)}", flush=True)
            finally:
                path.write_text(original)
    finally:
        subprocess.run(build, cwd=ROOT / "rust", env=env, check=True)
        output.write_text(json.dumps(results, indent=2) + "\n")
    return 0 if all(results.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
