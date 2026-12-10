#!/usr/bin/env python3
"""Build mutants in a scratch copy. Verify a clean control over all cases,
then record at least one failing case per mutant. Try designated witnesses
first and fall back to the full input set if they all survive.

Usage: run_mutants.py CASESDIR SCRATCH OUT.json [mutant ...]
"""
import json
import os
import pathlib
import subprocess
import sys

import fixture as f
from mutants import ACCEPTED, EQUIVALENT, MUTANTS, mutate



def main(cases, scratch, out, only):
    root, target = scratch / "rust", scratch / "target"
    assert not scratch.is_relative_to(f.REPO), scratch
    root.mkdir(parents=True, exist_ok=True)
    subprocess.run(["rsync", "-a", "--delete", "--exclude=target", "--exclude=parity",
                    str(f.REPO / "rust") + "/", str(root) + "/"], check=True)
    sources = {mutant.path: (root / mutant.path).read_text() for mutant in MUTANTS}
    env = dict(os.environ, CARGO_BUILD_JOBS="4", CARGO_TARGET_DIR=str(target),
               PARITY_RUST_TARGET=str(target / "debug"))
    picks = scratch / "cases.txt"
    report = scratch / "report.json"
    all_cases = sorted(str(path.name) for path in cases.glob("protocol-p5f-*"))

    def build():
        # rsync restores checkout mtimes after the last mutant. Cargo's
        # cached binary must see this copy as newer even for the clean control.
        for path in sources:
            os.utime(root / path, None)
        result = subprocess.run(["cargo", "build", "--locked", "-q", "-p", "workflow-core",
                                 "--bin", "workflow-core-parity-shim", "--bin", "workflow-core-protocol-cli"],
                                cwd=root, env=env, capture_output=True, timeout=600)
        assert result.returncode == 0, result.stderr.decode()

    def check(ids):
        picks.write_text("\n".join(ids) + "\n")
        subprocess.run([sys.executable, str(f.REPO / "rust/parity/parity.py"), "check", str(cases),
                        "--require-rust", "--jobs", "4", "--cases-from", str(picks), "--report", str(report)],
                       env=env, capture_output=True, timeout=600)
        rows = json.loads(report.read_text())["cases"]
        assert {row[0] for row in rows} == set(ids)
        assert all(row[1] in ("PASS", "DIVERGED", "FAIL") for row in rows), rows
        return sorted(row[0] for row in rows if row[1] == "FAIL")

    build()
    assert not check(all_cases), "unmodified control differs"
    print(f"control: {len(all_cases)} cases", flush=True)
    results = {}
    for mutant in MUTANTS:
        if only and mutant.name not in only:
            continue
        src, clean = root / mutant.path, sources[mutant.path]
        src.write_text(mutate(clean, mutant))
        try:
            build()
            preferred = [cid for cid in all_cases if any(key in cid for key in mutant.witnesses)]
            killed = check(preferred) if preferred else []
            if not killed:
                killed = check(all_cases)
            results[mutant.name] = killed
            print(mutant.name, len(killed), killed[:2], flush=True)
            out.write_text(json.dumps(results, indent=2))
        finally:
            src.write_text(clean)
    unexpected = [name for name, ids in results.items() if not ids and name not in EQUIVALENT | ACCEPTED]
    if unexpected:
        print("unexpected survivors:", unexpected, file=sys.stderr)
    return bool(unexpected)


if __name__ == "__main__":
    sys.exit(main(*(pathlib.Path(x).resolve() for x in sys.argv[1:4]), set(sys.argv[4:])))
