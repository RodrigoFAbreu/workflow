#!/usr/bin/env python3
"""Slice P9d: slice P9c's runner over protocol-p9d-* and mutants.py of this directory.
Build each mutant of mutants.py once, keep its three binaries, then check any case set against
them: the full and the kept set are checked against the same binaries.

  run_mutants.py build SCRATCH [mutant ...]   copies rust/ to SCRATCH (outside the checkout),
                                              builds the clean control and each mutant, keeps
                                              SCRATCH/bins/<name>/{shim, protocol and state cli}
  run_mutants.py check CASESDIR SCRATCH OUT.json
                                              runs `parity.py check --require-rust` on every
                                              protocol-p9d-* case of CASESDIR against each
                                              kept build; OUT.json maps each mutant to the
                                              cases that kill it (the control must pass)
  run_mutants.py corpus CASESDIR SCRATCH OUT.json
                                              the same over EVERY case of CASESDIR (the whole
                                              corpus), for the control, PROBES and
                                              KILLED_ELSEWHERE only: each must be killed, by no
                                              protocol-p9d-* case, a probe by no protocol case
                                              (`protocol-*`, `p5b2-*`, `p5d-*`), a
                                              KILLED_ELSEWHERE mutant in each of its families
"""
import collections
import json
import os
import pathlib
import shutil
import subprocess
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from mutants import ACCEPTED, EQUIVALENT, KILLED_ELSEWHERE, MUTANTS, PROBES, mutate  # noqa: E402  (P9d's own)

REPO = pathlib.Path(__file__).resolve().parents[4]
BINS = ("workflow-core-parity-shim", "workflow-core-protocol-cli", "workflow-core-state-cli")  # `parity.py binaries`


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
        result = subprocess.run(["cargo", "build", "--locked", "-q", "-p", "workflow-core"]
                                + [arg for binary in BINS for arg in ("--bin", binary)],
                                cwd=root, env=env, capture_output=True, timeout=1200)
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


def failing_in(cases, scratch, ids, name, timeout=1800):
    """The cases of `ids` the build `name` fails (neither PASS nor DIVERGED; a SKIP of a case with
    no Rust argv is neither a failure nor a kill)."""
    report, picks = scratch / "report.json", scratch / "cases.txt"
    picks.write_text("\n".join(ids) + "\n")
    env = dict(os.environ, PARITY_RUST_TARGET=str(scratch / "bins" / name))
    env.pop("TMPDIR", None)
    subprocess.run([sys.executable, str(REPO / "rust/parity/parity.py"), "check", str(cases), "--require-rust",
                    "--jobs", "4", "--cases-from", str(picks), "--report", str(report)],
                   env=env, capture_output=True, timeout=timeout)
    rows = json.loads(report.read_text())["cases"]
    assert {row[0] for row in rows} == set(ids), name
    return sorted(row[0] for row in rows if row[1] not in ("PASS", "DIVERGED", "SKIP"))


def check(cases, scratch, out):
    ids = sorted(p.name for p in cases.glob("protocol-p9d-*"))

    def failing(name):
        return failing_in(cases, scratch, ids, name)

    assert not failing("control"), "the unmodified control differs"
    results = {}
    for mutant in MUTANTS:
        killed = failing(mutant.name)
        results[mutant.name] = killed
        print(mutant.name, len(killed), killed[:2], flush=True)
    out.write_text(json.dumps(results, indent=2) + "\n")
    survivors = sorted(name for name, killed in results.items() if not killed)
    expected = EQUIVALENT | PROBES | set(KILLED_ELSEWHERE)
    unexpected = [name for name in survivors if name not in expected | ACCEPTED]
    print(len(ids), "cases;", sum(1 for k in results.values() if k), "of", len(results), "killed; survivors",
          survivors, "unexpected", unexpected)
    return 1 if unexpected or expected - set(survivors) else 0


PROTOCOL_CASES = ("protocol-", "p5b2-", "p5d-")


def family(cid):
    """A case id without its last two words (`ps5p-mark-pr-key-applied-absent-evidence` ->
    `ps5p-mark-pr-key-applied`)."""
    return "-".join(cid.split("-")[:-2]) or cid


def corpus(cases, scratch, out):
    ids = sorted(p.name for p in cases.iterdir() if (p / "case.json").is_file())
    assert not failing_in(cases, scratch, ids, "control", 7200), "the unmodified control differs"
    results, wrong = {}, []
    for name in sorted(PROBES) + sorted(KILLED_ELSEWHERE):
        killed = failing_in(cases, scratch, ids, name, 7200)
        results[name] = killed
        families = collections.Counter(map(family, killed))
        print(name, len(killed), dict(sorted(families.items())), flush=True)
        if not killed or any(cid.startswith("protocol-p9d-") for cid in killed):
            wrong.append(name)
        if name in PROBES and any(cid.startswith(PROTOCOL_CASES) for cid in killed):
            wrong.append(name)
        if name in KILLED_ELSEWHERE and not all(any(cid.startswith(prefix) for cid in killed)
                                                for prefix in KILLED_ELSEWHERE[name]):
            wrong.append(name)
    out.write_text(json.dumps(results, indent=2) + "\n")
    print(len(ids), "cases; control passes; wrong", wrong)
    return 1 if wrong else 0


if __name__ == "__main__":
    if sys.argv[1] == "build":
        build(pathlib.Path(sys.argv[2]).resolve(), set(sys.argv[3:]))
    else:
        sys.exit({"check": check, "corpus": corpus}[sys.argv[1]](*(pathlib.Path(x).resolve() for x in sys.argv[2:5])))
