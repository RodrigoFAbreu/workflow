#!/usr/bin/env python3
"""Run the slice P7 mutants (mutants.py) with the parity harness's `check` against the
`protocol-p7-*` cases of CASESDIR (the shim and the protocol binary are rebuilt for each); write {mutant: [killed case ids]} to OUT.json. A case is killed
when `check` reports it as neither PASS nor DIVERGED (a divergence case is held to its
expected-rust/). WORKDIR receives a copy of this checkout's rust/ (without target/ and the cases)
and the mutants' cargo target; the checkout itself is never modified. WORKDIR must not lie inside the
checkout's rust/ (the copy would otherwise copy itself), nor hold tracked files where it
writes (cases/, mutws/, mut-target/); the checks are explicit tests, not `assert`s, so
`python3 -O` does not skip them. Run it under the D-013 memory cap with TMPDIR outside the repository.
A mutant is first run against the cases of its group (`mutants.group(name, file)`: the cases of the
function it changes); one that survives its group is run against every case of CASESDIR before it is
reported as a survivor.
Usage: run_mutants.py CASESDIR WORKDIR OUT.json [only-mutant-name ...]"""
import json, os, pathlib, shutil, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mutants

REPO = pathlib.Path(__file__).resolve().parents[4]
cases_src = pathlib.Path(sys.argv[1]).resolve()
work = pathlib.Path(sys.argv[2]).resolve()
out = sys.argv[3]
only = set(sys.argv[4:])
if work == REPO / "rust" or REPO / "rust" in work.parents or work in (REPO, *REPO.parents):
    sys.exit("run_mutants.py: WORKDIR must not be inside rust/ (the copy would copy itself), nor hold the checkout")
if REPO in work.parents and subprocess.run(
        ["git", "-C", str(REPO), "ls-files", "--", str(work / "cases"), str(work / "mutws"),
         str(work / "mut-target")], capture_output=True, text=True, check=True).stdout:
    sys.exit("run_mutants.py: WORKDIR holds tracked files in cases/, mutws/ or mut-target/, which this run replaces")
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
    for d in sorted(cases_src.glob("protocol-p7-*")):
        shutil.copytree(d, CASES / d.name, symlinks=True)


env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET), CARGO_BUILD_JOBS="4")


def build():
    for rel in {m[1] for m in mutants.M}:
        os.utime(WS / rel, None)
    r = subprocess.run(["cargo", "build", "-q", "-p", "workflow-core", "--bin", "workflow-core-parity-shim",
                        "--bin", "workflow-core-protocol-cli"],
                       cwd=WS / "rust", env=env, capture_output=True, text=True, timeout=1800)
    return r.returncode == 0, r.stderr[:1800]


def killed(ids=None):
    report = work / "mut-report.json"
    select = []
    if ids is not None:
        listing = work / "mut-cases.txt"
        listing.write_text("\n".join(ids) + "\n")
        select = ["--cases-from", str(listing)]
    cenv = dict(os.environ, PARITY_RUST_TARGET=str(TARGET / "debug"))
    # `check` runs the cases with the caller's TMPDIR (set it outside /tmp and the repository).
    subprocess.run([sys.executable, str(REPO / "rust/parity/parity.py"), "check", str(CASES), *select, "--jobs", "8",
                    "--report", str(report)], env=cenv, capture_output=True, timeout=1800)
    rep = json.loads(report.read_text())
    return sorted(r[0] for r in rep["cases"] if r[1] not in ("PASS", "DIVERGED"))


sync()
all_ids = sorted(d.name for d in CASES.glob("protocol-p7-*"))
ok, err = build()
if not ok:
    sys.exit("control build failed:\n" + err)
base = killed(all_ids)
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
        results[name] = {"bad_text": src.count(old)}
        print(name, "BAD TEXT: occurs", src.count(old), "times", flush=True)
        continue
    path.write_text(src.replace(old, new))
    try:
        ok, err = build()
        if not ok:
            results[name] = {"build_error": err}
            print(name, "BUILD ERROR", err[:300], flush=True)
        else:
            infixes = mutants.group(name, rel)
            group = [c for c in all_ids if any(i in c for i in infixes)]
            k = killed(group)
            if not k and len(group) < len(all_ids):
                k = killed(all_ids)
            results[name] = k
            print(name, len(k), flush=True)
    finally:
        path.write_text(src)
pathlib.Path(out).write_text(json.dumps(results))
survivors = [n for n, v in results.items() if v == []]
bad = [n for n, v in results.items() if isinstance(v, dict)]
print("killed %d of %d; survivors: %s; bad: %s" % (len(results) - len(survivors) - len(bad), len(results), survivors, bad))
