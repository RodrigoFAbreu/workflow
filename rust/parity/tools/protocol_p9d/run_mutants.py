#!/usr/bin/env python3
"""Slice P9d: slice P9c's runner over protocol-p9d-* and mutants.py of this directory.
Build each mutant of mutants.py once, keep its two binaries, then check any case set against
them: the full and the kept set are checked against the same binaries.

  run_mutants.py build SCRATCH [mutant ...]   copies rust/ to SCRATCH (outside the checkout),
                                              builds the clean control and each mutant, keeps
                                              SCRATCH/bins/<name>/{shim, cli}
  run_mutants.py check CASESDIR SCRATCH OUT.json
                                              runs `parity.py check --require-rust` on every
                                              protocol-p9d-* case of CASESDIR against each
                                              kept build; OUT.json maps each mutant to the
                                              cases that kill it (the control must pass)
"""
import json
import os
import pathlib
import shutil
import subprocess
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from mutants import ACCEPTED, EQUIVALENT, MUTANTS, mutate  # noqa: E402  (slice P9d's own)

REPO = pathlib.Path(__file__).resolve().parents[4]
BINS = ("workflow-core-parity-shim", "workflow-core-protocol-cli")


def build(scratch, only):
    root, target = scratch / "rust", scratch / "target"
    assert not scratch.is_relative_to(REPO), scratch
    root.mkdir(parents=True, exist_ok=True)
    subprocess.run(["rsync", "-a", "--delete", "--exclude=target", "--exclude=parity",
                    str(REPO / "rust") + "/", str(root) + "/"], check=True)
    env = dict(os.environ, CARGO_BUILD_JOBS="4", CARGO_TARGET_DIR=str(target))
    sources = {m.path: (root / m.path).read_text() for m in MUTANTS}

    def compile_into(name):
        for path in sources:
            os.utime(root / path, None)
        result = subprocess.run(["cargo", "build", "--locked", "-q", "-p", "workflow-core", "--bin", BINS[0],
                                 "--bin", BINS[1]], cwd=root, env=env, capture_output=True, timeout=1200)
        assert result.returncode == 0, (name, result.stderr.decode()[-2000:])
        dest = scratch / "bins" / name
        dest.mkdir(parents=True, exist_ok=True)
        for binary in BINS:
            shutil.copy2(target / "debug" / binary, dest / binary)
        print("built", name, flush=True)

    if not only:
        compile_into("control")
    for mutant in MUTANTS:
        if only and mutant.name not in only:
            continue
        src, clean = root / mutant.path, sources[mutant.path]
        src.write_text(mutate(clean, mutant))
        try:
            compile_into(mutant.name)
        finally:
            src.write_text(clean)


def check(cases, scratch, out):
    report, picks = scratch / "report.json", scratch / "cases.txt"
    ids = sorted(p.name for p in cases.glob("protocol-p9d-*"))
    picks.write_text("\n".join(ids) + "\n")

    def failing(name):
        env = dict(os.environ, PARITY_RUST_TARGET=str(scratch / "bins" / name))
        env.pop("TMPDIR", None)
        subprocess.run([sys.executable, str(REPO / "rust/parity/parity.py"), "check", str(cases), "--require-rust",
                        "--jobs", "4", "--cases-from", str(picks), "--report", str(report)],
                       env=env, capture_output=True, timeout=1800)
        rows = json.loads(report.read_text())["cases"]
        assert {row[0] for row in rows} == set(ids), name
        return sorted(row[0] for row in rows if row[1] not in ("PASS", "DIVERGED"))

    assert not failing("control"), "the unmodified control differs"
    results = {}
    for mutant in MUTANTS:
        killed = failing(mutant.name)
        results[mutant.name] = killed
        print(mutant.name, len(killed), killed[:2], flush=True)
    out.write_text(json.dumps(results, indent=2) + "\n")
    survivors = sorted(name for name, killed in results.items() if not killed)
    unexpected = [name for name in survivors if name not in EQUIVALENT | ACCEPTED]
    print(len(ids), "cases;", sum(1 for k in results.values() if k), "of", len(results), "killed; survivors",
          survivors, "unexpected", unexpected)
    return 1 if unexpected or set(EQUIVALENT) - set(survivors) else 0


if __name__ == "__main__":
    if sys.argv[1] == "build":
        build(pathlib.Path(sys.argv[2]).resolve(), set(sys.argv[3:]))
    else:
        sys.exit(check(*(pathlib.Path(x).resolve() for x in sys.argv[2:5])))
