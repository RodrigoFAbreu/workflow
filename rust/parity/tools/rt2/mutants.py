#!/usr/bin/env python3
"""Build a one-site Rust mutant, check its RT2 pins, and restore the original.
Usage: mutants.py SCRATCH OUT.json [LABEL ...]"""
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[4]
SRC = ROOT / "rust/crates/workflow-core/src"
WRITER = "tar_writer.rs"
ARCHIVE = "retention_archive.rs"
WALK = "retention_archive/walk.rs"
PROC = "retention_archive/process.rs"
MUTANTS = [
    ("checksum", WRITER, "put_octal(&mut block[148..155], sum);",
     "put_octal(&mut block[148..155], sum + 1);", ["header-plain"]),
    ("no-binary-pax", WRITER, 'records.extend_from_slice(b"21 hdrcharset=BINARY\\n");',
     "", ["header-binary-target", "pack-mixed"]),
    ("pax-length", WRITER, 'format!("{len} {key}=")', 'format!("{} {key}=", len - 1)',
     ["header-pax-length-carry"]),
    ("pax-overflow-zero", WRITER, "put_octal(slot, 0);", "put_octal(slot, 1);",
     ["header-numeric-pax"]),
    ("file-padding", WRITER, "padding(info.size, BLOCKSIZE)", "0", ["pack-boundaries"]),
    ("one-end-block", WRITER, "self.write(&[0; 2 * BLOCKSIZE])", "self.write(&[0; BLOCKSIZE])",
     ["pack-trailer-record-boundary"]),
    ("mtime-truncation", WALK, "record.mtime_ns.div_euclid(1_000_000_000) as i64",
     "(record.mtime_ns / 1_000_000_000) as i64", ["header-binary-path", "pack-mixed"]),
    ("mask-special-modes", WALK, "mode: record.mode,", "mode: record.mode & 0o777,",
     ["header-plain", "pack-mixed"]),
    ("hardlink-accepted", WALK, "Some(Kind::File) if stat.nlink() > 1",
     "Some(Kind::File) if stat.nlink() > 2", ["pack-hardlink", "hash_folder-hardlink"]),
    ("forget-hash", ARCHIVE, "self.digest.update(&buf[..count]);", "", ["hashing-bounded"]),
    ("wrong-verify-name", ARCHIVE, "if member.name() != expected {", "if false {",
     ["verify-wrong-name"]),
    ("ignore-verify-size", ARCHIVE, "member.is_reg() && member.size() == i128::from(record.size)",
     "member.is_reg()", ["verify-wrong-size"]),
    ("ignore-verify-target", ARCHIVE, "member.is_sym() && Some(member.linkname()) == record.target.as_deref()",
     "member.is_sym()", ["verify-wrong-target"]),
    ("ignore-verify-content", ARCHIVE, "count != record.size || Some(digest) != record.sha256",
     "count != record.size", ["verify-wrong-content"]),
    ("ignore-extra", ARCHIVE, "if let Some(extra) = next_member(archive, read_error)? {",
     "if let Some(extra) = next_member(archive, read_error)?.filter(|_| false) {", ["verify-extra-member"]),
    ("allow-duplicate", ARCHIVE, "if table.contains_key(rel) {", "if false {", ["archive_table-duplicate"]),
    ("ignore-missing-flag", ARCHIVE, "if allow_missing {", "if !allow_missing {",
     ["differences-all-reasons", "differences-allow-missing"]),
    ("unbounded-mismatch", ARCHIVE, ".take(10)", ".take(11)", ["differences-mismatch-first-ten"]),
    ("compress-argv", PROC, '.args(["-q", "-T1", "-c"])', '.args(["-q", "-c"])',
     ["pack_to-exit-status"]),
    ("decompress-argv", PROC, '.arg("-dc")', '.args(["-d", "-c"])',
     ["verify-zstd-exit", "archive_table-zstd-exit"]),
    ("stderr-cap", PROC, ".take(200)", ".take(201)", ["stderr-trim-replace-cap"]),
    ("signal-status", PROC, "-status.signal().unwrap_or(1)", "status.signal().unwrap_or(1)",
     ["pack_to-signal-exit"]),
]


def main():
    scratch, output = map(Path, sys.argv[1:3])
    scratch = scratch.resolve()
    wanted = set(sys.argv[3:])
    env = {**os.environ, "CARGO_BUILD_JOBS": "4", "TMPDIR": str(scratch),
           "PYTHONDONTWRITEBYTECODE": "1", "PARITY_RUST_TARGET": str(ROOT / "rust/target/debug")}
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
                compiled = subprocess.run(build, cwd=ROOT / "rust", env=env, capture_output=True, text=True)
                if compiled.returncode:
                    raise RuntimeError(f"{label} did not compile:\n{compiled.stderr}")
                manifest.write_text("".join(f"rt2-{case}\n" for case in cases))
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
