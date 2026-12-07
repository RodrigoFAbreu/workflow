#!/usr/bin/env python3
"""Run the slice P8 mutants (mutants.py) against the `protocol-p8-*` cases of CASESDIR; write
{mutant: [killed case ids]} to OUT.json. A case is killed when `parity.py check` does not report
it PASS (or DIVERGED, for a divergence case held to its expected-rust/; a SKIP, a case whose
operation is not ported yet, is never a kill). The cases need their
input/ trees, repository fixtures and chmod maps, so they run through the harness, with
PARITY_RUST_TARGET at the mutated CLI binary. WORKDIR (outside the repository) receives a copy of this
checkout's rust/ and scripts/, the selected cases and the mutants' cargo target; the checkout
itself is never modified. Run it under the D-013 memory cap.
Usage: run_mutants.py CASESDIR WORKDIR OUT.json [only-mutant-name ...]"""
import json, os, pathlib, shutil, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mutants
WT = pathlib.Path(__file__).resolve().parents[4]
cases_dir = pathlib.Path(sys.argv[1]).resolve(); work = pathlib.Path(sys.argv[2]).resolve(); out = sys.argv[3]
only = set(sys.argv[4:])
if WT in work.parents or work == WT:
    # Not an `assert`: `python3 -O` would drop it. rsync would copy the checkout into itself.
    sys.exit("WORKDIR must be outside the checkout: %s" % work)
WS = work / "mutws"
TARGET = work / "mut-target"
CASES = work / "cases"
REPORT = work / "mut-report.json"


def sync():
    WS.mkdir(parents=True, exist_ok=True)
    subprocess.run(["rsync", "-a", "--delete", "--exclude", "target", "--exclude", "parity/cases",
                    str(WT / "rust") + "/", str(WS / "rust") + "/"], check=True)
    subprocess.run(["rsync", "-a", "--delete", str(WT / "scripts") + "/", str(WS / "scripts") + "/"], check=True)
    if CASES.exists():
        shutil.rmtree(CASES)
    CASES.mkdir(parents=True)
    for d in sorted(cases_dir.glob("protocol-p8-*")):
        shutil.copytree(d, CASES / d.name, symlinks=True)


env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET), CARGO_BUILD_JOBS="4")


def build():
    for rel in {m[1] for m in mutants.M}:
        os.utime(WS / rel, None)
    r = subprocess.run(["cargo", "build", "-q", "-p", "workflow-core", "--bin", "workflow-core-protocol-cli"],
                       cwd=WS / "rust", env=env, capture_output=True, text=True, timeout=1800)
    return r.returncode == 0, r.stderr[:1800]


def killed():
    cenv = dict(os.environ, PARITY_RUST_TARGET=str(TARGET / "debug"))
    subprocess.run([sys.executable, str(WT / "rust/parity/parity.py"), "check", str(CASES), "--jobs", "8",
                    "--report", str(REPORT)], env=cenv, capture_output=True, timeout=1800)
    rep = json.loads(REPORT.read_text())
    return sorted(r[0] if isinstance(r, list) else r["id"] for r in rep["cases"]
                  if (r[1] if isinstance(r, list) else r["status"]) not in ("PASS", "DIVERGED", "SKIP"))


sync()
ok, err = build()
assert ok, err
base = killed()
print("control: %d cases differ" % len(base), base[:5], flush=True)
assert not base
# OUT.json is rewritten after every mutant, and a rerun resumes it: the mutants it already
# holds are not run again.
results = json.loads(pathlib.Path(out).read_text()) if os.path.exists(out) else {}
for name, rel, old, new in mutants.M:
    if (only and name not in only) or name in results:
        continue
    path = WS / rel
    src = path.read_text()
    assert src.count(old) == 1, (name, src.count(old))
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
pathlib.Path(out).write_text(json.dumps(results))
