#!/usr/bin/env python3
"""Run the slice P2 mutants (mutants.py) with the parity harness's `check` against the
`protocol-p2-*` cases of CASESDIR; write {mutant: [killed case ids]} to OUT.json. A case is killed
when `check` reports it as neither PASS nor DIVERGED (a divergence case is held to its
expected-rust/). WORKDIR receives a copy of this checkout's rust/ (without target/ and the cases)
and the mutants' cargo target; the checkout itself is never modified. WORKDIR must lie outside the
checkout (the copy would otherwise copy itself); the check is an explicit test, not an `assert`, so
`python3 -O` does not skip it. Run it under the D-013 memory cap with TMPDIR outside the repository.
Usage: run_mutants.py CASESDIR WORKDIR OUT.json [only-mutant-name ...]"""
import json, os, pathlib, shutil, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mutants

REPO = pathlib.Path(__file__).resolve().parents[4]
cases_src = pathlib.Path(sys.argv[1]).resolve()
work = pathlib.Path(sys.argv[2]).resolve()
out = sys.argv[3]
only = set(sys.argv[4:])
if work == REPO or REPO in work.parents:
    sys.exit("run_mutants.py: WORKDIR must be outside the checkout")
WS = work / "mutws"
TARGET = work / "mut-target"
CASES = work / "cases"


def sync():
    WS.mkdir(parents=True, exist_ok=True)
    subprocess.run(["rsync", "-a", "--delete", "--exclude", "target", "--exclude", "parity/cases",
                    str(REPO / "rust") + "/", str(WS / "rust") + "/"], check=True)
    # Only the slice's cases: `check` on a directory of them.
    shutil.rmtree(CASES, ignore_errors=True)
    CASES.mkdir()
    for d in sorted(cases_src.glob("protocol-p2-*")):
        shutil.copytree(d, CASES / d.name)


env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET), CARGO_BUILD_JOBS="4")


def build():
    for rel in {m[1] for m in mutants.M}:
        os.utime(WS / rel, None)
    r = subprocess.run(["cargo", "build", "-q", "-p", "workflow-core", "--bin", "workflow-core-parity-shim"],
                       cwd=WS / "rust", env=env, capture_output=True, text=True, timeout=1800)
    return r.returncode == 0, r.stderr[:1800]


def killed():
    report = work / "mut-report.json"
    cenv = dict(os.environ, PARITY_RUST_TARGET=str(TARGET / "debug"))
    # `check` runs the cases with the default TMPDIR, as they were recorded.
    cenv.pop("TMPDIR", None)
    subprocess.run([sys.executable, str(REPO / "rust/parity/parity.py"), "check", str(CASES), "--jobs", "8",
                    "--report", str(report)], env=cenv, capture_output=True, timeout=1800)
    rep = json.loads(report.read_text())
    return sorted(r[0] for r in rep["cases"] if r[1] not in ("PASS", "DIVERGED"))


sync()
ok, err = build()
if not ok:
    sys.exit("control build failed:\n" + err)
base = killed()
print("control: %d cases differ" % len(base), base[:5], flush=True)
if base:
    sys.exit("the unmutated shim must pass every case")
results = {}
for name, rel, old, new in mutants.M:
    if only and name not in only:
        continue
    path = WS / rel
    src = path.read_text()
    if src.count(old) != 1:
        sys.exit("mutant %s: its text occurs %d times" % (name, src.count(old)))
    path.write_text(src.replace(old, new))
    try:
        ok, err = build()
        if not ok:
            results[name] = {"build_error": err}
            print(name, "BUILD ERROR", err[:300], flush=True)
        else:
            k = killed()
            results[name] = k
            print(name, len(k), flush=True)
    finally:
        path.write_text(src)
pathlib.Path(out).write_text(json.dumps(results))
survivors = [n for n, v in results.items() if v == []]
print("killed %d of %d; survivors: %s" % (len(results) - len(survivors), len(results), survivors))
