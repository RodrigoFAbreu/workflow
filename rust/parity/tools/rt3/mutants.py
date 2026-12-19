#!/usr/bin/env python3
"""Build and test each RT3 source mutation, restoring the original bytes.

Usage: mutants.py SCRATCH OUT.json [LABEL ...]
"""

import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[4]
SRC = ROOT / "rust/crates/workflow-core/src"
COMMON = "retention/apply.rs"
ARCHIVE = "retention/apply/archive.rs"
REMOVE = "retention/apply/remove.rs"
PRUNE = "retention/apply/prune.rs"
CLI = "retention/cli.rs"
MUTANTS = [
    ("accept-invalid-id", COMMON, "if !valid_id(id) {", "if false && !valid_id(id) {",
     ["archive-selection-runtime"]),
    ("ignore-tracked", COMMON, "if stdout.iter().any(|&byte| byte != 0) {", "if stdout.contains(&0xff) {",
     ["archive-tracked", "remove-tracked"]),
    ("ignore-partial", ARCHIVE, "if check_partial\n", "if false && check_partial\n",
     ["archive-partial"]),
    ("accept-index-link", ARCHIVE, "info.nlink() != 1", "info.nlink() > 2",
     ["archive-index-hardlink"]),
    ("skip-rescan", ARCHIVE, 'if !same_entries(&tar::scan(review, item, "archive")?, &records) {',
     'if false && !same_entries(&tar::scan(review, item, "archive")?, &records) {',
     ["archive-apply-folder-changed"]),
    ("no-temp-sync", ARCHIVE,
     'sync(\n            &tmp,\n            partial,\n            "place_failed",\n            "nothing was kept",\n            "partial.sync",\n        )?;',
     'let _ = sync(\n            &tmp,\n            partial,\n            "place_failed",\n            "nothing was kept",\n            "partial.sync",\n        );',
     ["archive-undo-partial-sync"]),
    ("leave-final-on-undo", ARCHIVE, "if self.placed {", "if false && self.placed {",
     ["archive-undo-archive-sync"]),
    ("leave-index-on-undo", ARCHIVE, "file.set_len(before)?;", "file.set_len(file.metadata()?.size().max(before))?;",
     ["archive-undo-existing-index-write", "archive-undo-existing-index-sync"]),
    ("undo-parent-order", ARCHIVE, "self.created.iter().rev()", "self.created.iter()",
     ["archive-undo-chain-sync_dir"]),
    ("append-mode-unset", ARCHIVE, ".append(write)", ".write(write)",
     ["archive-apply-append-text"]),
    ("drop-leftover-note", REMOVE, "if has_leftover(dest, id)", "if false && has_leftover(dest, id)",
     ["remove-leftover-missing-index"]),
    ("ignore-leftover-conflict", REMOVE, "if !real || in_place {", "if !real && in_place {",
     ["remove-leftover-conflict-two", "remove-leftover-conflict-file"]),
    ("skip-device-check", REMOVE, 'let device_check = probe("remove.device");',
     'let device_check = probe("remove.device").or(Ok::<_, io::Error>(()));',
     ["remove-cross-device-selection"]),
    ("skip-directory-identity", REMOVE, "if identity(&dir.metadata()?) != identity(&now_dir.metadata()?) {",
     "if false && identity(&dir.metadata()?) != identity(&now_dir.metadata()?) {",
     ["remove-reselect-archive-replaced"]),
    ("require-complete-leftover", REMOVE, "tar::differences(&table, &records, leftover)",
     "tar::differences(&table, &records, !leftover)", ["remove-leftover-apply"]),
    ("skip-restore", REMOVE, "match restore(removing, ai, id, left, &ai_place) {",
     "match if created { Ok(()) } else { restore(removing, ai, id, left, &ai_place) } {",
     ["remove-mismatch-restore"]),
    ("ignore-changed-entry", REMOVE,
     "let (Some(kind), Some(expected)) = (tar::kind_of(&info), expected) else {\n                return Err(changed());",
     "let (Some(kind), Some(expected)) = (tar::kind_of(&info), expected) else {\n                continue;",
     ["remove-changed-after-verification"]),
    ("allow-ttl-equality", PRUNE, 'if entry["prunable"] != true {',
     'if entry["age_days"].as_i64().unwrap() < ttl_days {', ["prune-ttl-equal"]),
    ("ignore-leftover-under-lock", PRUNE, "if leftovers.iter().any(|item| item == id) {",
     "if false && leftovers.iter().any(|item| item == id) {", ["prune-apply-leftover-appeared"]),
    ("no-prune-preflight", PRUNE, "self.check_unchanged(dir, entry, &[], self.ids)?;",
     "let _ = self.check_unchanged(dir, entry, &[], self.ids);",
     ["prune-apply-file-changed-before-delete"]),
    ("coarse-prune-mtime", PRUNE, "info.mtime(), info.mtime_nsec()", "info.mtime(), 0",
     ["prune-apply-file-nanoseconds-changed"]),
    ("prune-wrong-progress", PRUNE, "&pending[1..]", "pending",
     ["prune-fault-prune-sync-1", "prune-fault-prune-sync-2"]),
    ("apply-by-default", CLI, 'apply: parsed.get("apply") == Some(&ArgValue::Bool(true)),',
     'apply: parsed.get("apply") != Some(&ArgValue::Bool(true)),',
     ["archive-dry", "remove-dry", "prune-dry-text-sorted"]),
]


def main():
    scratch, output = map(Path, sys.argv[1:3])
    scratch = scratch.resolve()
    wanted = set(sys.argv[3:])
    env = {**os.environ, "CARGO_BUILD_JOBS": "4", "TMPDIR": str(scratch),
           "PYTHONDONTWRITEBYTECODE": "1"}
    build = ["cargo", "build", "--locked", "--offline", "-p", "workflow-core",
             "--bin", "workflow-core-parity-shim"]
    manifest = scratch / "mutant-cases.txt"
    results = {}
    originals = {name: (SRC / name).read_bytes() for _, name, *_ in MUTANTS}
    try:
        for label, name, old, new, cases in MUTANTS:
            if wanted and label not in wanted:
                continue
            path = SRC / name
            original = originals[name]
            assert path.read_bytes() == original
            assert original.count(old.encode()) == 1, (label, original.count(old.encode()))
            try:
                path.write_bytes(original.replace(old.encode(), new.encode(), 1))
                compiled = subprocess.run(build, cwd=ROOT / "rust", env=env, capture_output=True, text=True)
                if compiled.returncode:
                    raise RuntimeError(f"{label} did not compile:\n{compiled.stderr}")
                manifest.write_text("".join(f"rt3-{case}\n" for case in cases))
                checked = subprocess.run(
                    [sys.executable, "rust/parity/parity.py", "check", "rust/parity/cases",
                     "--cases-from", str(manifest), "--require-rust"],
                    cwd=ROOT, env=env, capture_output=True, text=True)
                if checked.returncode not in (0, 1) or "ERROR" in checked.stdout:
                    raise RuntimeError(f"{label}:\n{checked.stdout}\n{checked.stderr}")
                failures = [line.split()[1].removesuffix(":") for line in checked.stdout.splitlines()
                            if line.startswith("FAIL ")]
                results[label] = failures
                print(f"{label}: {len(failures)} kill(s) {', '.join(failures)}", flush=True)
            finally:
                path.write_bytes(original)
                assert path.read_bytes() == original
    finally:
        assert all((SRC / name).read_bytes() == source for name, source in originals.items())
        subprocess.run(build, cwd=ROOT / "rust", env=env, check=True)
        output.write_text(json.dumps(results, indent=2) + "\n")
    return 0 if all(results.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
