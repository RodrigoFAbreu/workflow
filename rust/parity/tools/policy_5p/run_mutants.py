#!/usr/bin/env python3
"""Run the slice 5p mutants (mutants.py) with the parity harness's `check` against the `ps5p-*` cases of
CASESDIR (or only those listed in `--cases-from FILE`, the kept set); write {mutant: [killing case
ids]} to OUT.json. A case kills a mutant when `check` reports it as neither PASS nor DIVERGED (a
divergence case is held to its expected-rust/). WORKDIR receives a copy of this checkout's rust/
(without target/ and the cases) and the mutants' cargo target; the checkout itself is never modified.
WORKDIR must not lie inside the checkout's rust/ (the copy would otherwise copy itself), nor hold
tracked files where it writes (cases/, mutws/, mut-target/); the checks are explicit tests, not
`assert`s. Run it under the D-013 memory cap. A mutant is first run against the cases whose id holds
one of its `groups` infixes; one that survives them is run against every selected case before it is
reported as a survivor.
Usage: run_mutants.py CASESDIR WORKDIR OUT.json [--cases-from FILE] [only-mutant-name ...]"""
import json, os, pathlib, shutil, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mutants

REPO = pathlib.Path(__file__).resolve().parents[4]
args = sys.argv[1:]
select = None
if "--cases-from" in args:
    i = args.index("--cases-from")
    select = set(pathlib.Path(args[i + 1]).read_text().split())
    del args[i:i + 2]
cases_src = pathlib.Path(args[0]).resolve()
work = pathlib.Path(args[1]).resolve()
out = args[2]
only = set(args[3:])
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
    shutil.rmtree(CASES, ignore_errors=True)
    CASES.mkdir()
    for d in sorted(cases_src.glob("ps5p-*")):
        if select is None or d.name in select:
            shutil.copytree(d, CASES / d.name, symlinks=True)


env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET), CARGO_BUILD_JOBS="4")


def build():
    for rel in {m[1] for m in mutants.M}:
        os.utime(WS / rel, None)
    r = subprocess.run(["cargo", "build", "-q", "-p", "workflow-core", "--bin", "workflow-core-parity-shim"],
                       cwd=WS / "rust", env=env, capture_output=True, text=True, timeout=1800)
    return r.returncode == 0, r.stderr[:1800]


def killed(ids):
    report = work / "mut-report.json"
    listing = work / "mut-cases.txt"
    listing.write_text("\n".join(ids) + "\n")
    cenv = dict(os.environ, PARITY_RUST_TARGET=str(TARGET / "debug"))
    # `check` runs the cases with the default TMPDIR, as they were recorded.
    cenv.pop("TMPDIR", None)
    subprocess.run([sys.executable, str(REPO / "rust/parity/parity.py"), "check", str(CASES), "--cases-from", str(listing),
                    "--jobs", "8", "--report", str(report)], env=cenv, capture_output=True, timeout=3600)
    rep = json.loads(report.read_text())
    return sorted(r[0] for r in rep["cases"] if r[1] not in ("PASS", "DIVERGED"))


sync()
all_ids = sorted(d.name for d in CASES.glob("ps5p-*"))
ok, err = build()
if not ok:
    sys.exit("control build failed:\n" + err)
base = killed(all_ids)
print("control: %d cases differ" % len(base), base[:5], flush=True)
if base:
    sys.exit("the unmutated shim must pass every case")
results = {}
for name, rel, old, new, groups in mutants.M:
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
            group = [c for c in all_ids if any(i in c for i in groups)]
            k = killed(group) if group else []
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
