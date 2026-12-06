#!/usr/bin/env python3
"""Run the slice P1 mutants (mutants.py) against the `protocol-p1-*` cases of CASESDIR; write
{mutant: [killed case ids]} to OUT.json. A case is killed when the mutated shim's stdout differs
from its recorded one (expected-rust/ for a divergence case, else expected/). WORKDIR (outside the
repository) receives a copy of this checkout's rust/ and scripts/ and the mutants' cargo target;
the checkout itself is never modified. Run it under the D-013 memory cap.
Usage: run_mutants.py CASESDIR WORKDIR OUT.json [only-mutant-name ...]"""
import json, os, pathlib, subprocess, sys
from concurrent.futures import ThreadPoolExecutor
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mutants
WT = pathlib.Path(__file__).resolve().parents[4]
cases_dir = pathlib.Path(sys.argv[1]); work = pathlib.Path(sys.argv[2]).resolve(); out = sys.argv[3]
only = set(sys.argv[4:])
if WT in work.parents or work == WT:
    # Not an `assert`: `python3 -O` would drop it. rsync would copy the checkout into itself.
    sys.exit("WORKDIR must be outside the checkout: %s" % work)
WS = work / "mutws"
TARGET = work / "mut-target"

def sync():
    WS.mkdir(parents=True, exist_ok=True)
    for sub in ("rust",):
        subprocess.run(["rsync", "-a", "--delete", "--exclude", "target", "--exclude", "parity/cases", str(WT / sub) + "/", str(WS / sub) + "/"], check=True)
    subprocess.run(["rsync", "-a", "--delete", str(WT / "scripts") + "/", str(WS / "scripts") + "/"], check=True)

env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET), CARGO_BUILD_JOBS="4")
def touch():
    for rel in {m[1] for m in mutants.M}:
        os.utime(WS / rel, None)

def build():
    touch()
    r = subprocess.run(["cargo", "build", "-q", "-p", "workflow-core", "--bin", "workflow-core-parity-shim"], cwd=WS / "rust", env=env, capture_output=True, text=True)
    return r.returncode == 0, r.stderr[:1800]

cases = []
for d in sorted(cases_dir.glob("protocol-p1-*")):
    c = json.loads((d / "case.json").read_text())
    exp = (d / ("expected-rust" if (d / "expected-rust").is_dir() else "expected") / "stdout").read_bytes()
    req = json.dumps({"op": c["function"]["rust_op"], "args": c["args"], "kwargs": c["kwargs"]}).encode()
    cases.append((c["id"], req, exp))
SHIM = str(TARGET / "debug" / "workflow-core-parity-shim")

def run(case):
    cid, req, exp = case
    try:
        r = subprocess.run([SHIM], input=req, capture_output=True, timeout=20)
        return cid, (r.stdout != exp)
    except subprocess.TimeoutExpired:
        return cid, True

def killed():
    with ThreadPoolExecutor(4) as ex:
        return sorted(cid for cid, bad in ex.map(run, cases) if bad)

sync()
ok, err = build()
assert ok, err
base = killed()
print("control: %d cases differ" % len(base), base[:5], flush=True)
assert not base
results = {}
for name, rel, old, new in mutants.M:
    if only and name not in only:
        continue
    path = WS / rel
    src = path.read_text()
    assert src.count(old) == 1, (name, src.count(old))
    path.write_text(src.replace(old, new))
    try:
        ok, err = build()
        if not ok:
            results[name] = {"build_error": err}
            print(name, "BUILD ERROR", err[:200], flush=True)
        else:
            k = killed()
            results[name] = k
            print(name, len(k), flush=True)
    finally:
        path.write_text(src)
pathlib.Path(out).write_text(json.dumps(results))
