#!/usr/bin/env python3
"""Run refactor B1's mutants (mutants.py) against every case of CASESDIR and the workflow-core unit
tests; write {mutant: [killed case ids and test:<name>]} to OUT.json. `--equivalent` runs
`EQUIVALENT` instead, `--probes` the whole-corpus probes `PROBES` (cases only: a probe kills the
cases that reach its site). A case kills a mutant when
`parity.py check --require-rust` reports it neither PASS nor DIVERGED (a divergence case is held to
its expected-rust/, so a mutant that changes a pin's Rust output is a kill). WORKDIR (outside the
checkout) receives a copy of rust/ without target/ and the cases, and the mutants' cargo target;
the checkout is never modified. Run it under the D-013 memory cap.
Usage: run_mutants.py CASESDIR WORKDIR OUT.json [--equivalent | --probes] [only-mutant-name ...]"""
import json, os, pathlib, re, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mutants


def main():
    wt = pathlib.Path(__file__).resolve().parents[4]
    cases = pathlib.Path(sys.argv[1]).resolve()
    work = pathlib.Path(sys.argv[2]).resolve()
    out = pathlib.Path(sys.argv[3])
    flags = {a for a in sys.argv[4:] if a.startswith("--")}
    only = {a for a in sys.argv[4:] if not a.startswith("--")}
    chosen = (mutants.EQUIVALENT if "--equivalent" in flags else mutants.PROBES if "--probes" in flags
              else mutants.MUTANTS)
    with_tests = "--probes" not in flags
    if work == wt or wt in work.parents:
        sys.exit("WORKDIR must be outside the checkout: %s" % work)
    ws, target, report = work / "rust", work / "target", work / "report.json"
    ws.mkdir(parents=True, exist_ok=True)
    subprocess.run(["rsync", "-a", "--delete", "--exclude=target", "--exclude=parity/cases",
                    str(wt / "rust") + "/", str(ws) + "/"], check=True)
    # the unit tests read a few case inputs (pyfmt::tarfile): the copy links the cases, read only
    link = ws / "parity" / "cases"
    if not link.is_symlink():
        link.symlink_to(cases)
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_BUILD_JOBS="4")

    def build():
        for rel in {m[1] for m in mutants.MUTANTS + mutants.EQUIVALENT + mutants.PROBES}:
            os.utime(ws / rel, None)
        r = subprocess.run(["cargo", "build", "-q", "-p", "workflow-core", "--bins"], cwd=ws, env=env,
                           capture_output=True, text=True, timeout=1800)
        return r.returncode == 0, r.stderr[-1800:]

    def failing_tests():
        r = subprocess.run(["cargo", "test", "-q", "-p", "workflow-core", "--lib", "--", "--format", "terse"],
                           cwd=ws, env=env, capture_output=True, text=True, timeout=3600)
        return sorted({"test:" + m for m in re.findall(r"^---- (\S+) stdout ----$", r.stdout, re.M)}
                      | ({"test:<build>"} if "error[" in r.stderr else set()))

    def killed():
        cenv = {k: v for k, v in os.environ.items() if k != "TMPDIR"}
        cenv["PARITY_RUST_TARGET"] = str(target / "debug")
        subprocess.run([sys.executable, str(wt / "rust/parity/parity.py"), "check", str(cases), "--require-rust",
                        "--jobs", "8", "--report", str(report)], env=cenv, capture_output=True, timeout=3600)
        rows = json.loads(report.read_text())["cases"]
        return sorted(r[0] for r in rows if r[1] not in ("PASS", "DIVERGED", "SKIP"))

    ok, err = build()
    assert ok, err
    base = killed()
    assert not base, base[:5]
    assert not with_tests or not failing_tests()
    results = json.loads(out.read_text()) if out.exists() else {}
    for name, rel, old, new in chosen:
        if only and name not in only:
            continue
        path = ws / rel
        src = path.read_text()
        assert src.count(old) == 1, (name, src.count(old))
        path.write_text(src.replace(old, new))
        try:
            ok, err = build()
            if not ok:
                results[name] = {"build_error": err}
            else:
                results[name] = killed() + (failing_tests() if with_tests else [])
            print(name, len(results[name]) if isinstance(results[name], list) else "BUILD ERROR", flush=True)
        finally:
            path.write_text(src)
        out.write_text(json.dumps(results, indent=1))


main()
