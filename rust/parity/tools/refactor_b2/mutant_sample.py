#!/usr/bin/env python3
"""Refactor B2's mutant check: the split register (defects/, merged by the harness) kills the
same cases as the single defects.toml did. For each sampled mutant (from the slices' own
`mutants.py`), build the Rust binaries once in WORKDIR (a copy of BEFORE's rust/, outside both
checkouts) and run `parity.py check --require-rust` twice: BEFORE's harness on BEFORE's cases and
AFTER's harness on AFTER's cases. A case kills a mutant when it is neither PASS nor DIVERGED nor
SKIP. Writes {mutant: {"before": [...], "after": [...]}} to OUT.json and exits 1 on any kill set
that differs. Run it under the memory cap (CARGO_BUILD_JOBS=4).
Usage: mutant_sample.py BEFORE AFTER WORKDIR OUT.json"""
import importlib.util
import json
import os
import pathlib
import subprocess
import sys

SAMPLE = [
    ("refactor_b1", "reach-refusal-no-blocker"), ("refactor_b1", "obligation-refusal-unapproved"),
    ("refactor_b1", "reader-refusal-absent"), ("refactor_b1", "feedback-enoent-at-open-only"),
    ("refactor_a", "loads-raw-unmarked"), ("refactor_a", "recon-refusal-is-empty"),
    ("refactor_a", "fb-any-oserror-absent"),
    ("protocol_p9d", "gr-reachable-always"), ("protocol_p9d", "ac-met-any"),
    ("protocol_p9d", "ap-pending-order-swapped"), ("protocol_p9d", "fs-checks-dropped"),
    ("protocol_p9c", "rc-allowed-inverted"), ("protocol_p9c", "tr-signature-inverted"),
    ("protocol_p9b", "gp-adopted-base-inverted"), ("protocol_p9b", "vc-invalid-file-passes"),
    ("protocol_p5f", "checklist-absent-passes"), ("protocol_p5f", "pr-no-keys-is-actionable"),
    ("protocol_p5f", "acceptance-mode-inverted"),
    ("bundle_id_nonutf8", "surrogate-upper-hex"), ("bundle_id_nonutf8", "key-lossy"),
]
BINS = ["workflow", "workflow-core-parity-shim", "workflow-core-protocol-cli", "workflow-core-state-cli"]


def load(tools, slice_dir, name):
    """(path under rust/, old, new) of one mutant of `tools/<slice_dir>/mutants.py`."""
    spec = importlib.util.spec_from_file_location("m_" + slice_dir, tools / slice_dir / "mutants.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    for m in mod.MUTANTS:
        if isinstance(m, tuple) and m[0] == name:
            rel = m[1] if "/" in m[1] else "crates/workflow-core/src/" + m[1]
            return rel, m[2], m[3]
        if not isinstance(m, tuple) and m.name == name:
            return m.path, m.old, m.new
    raise SystemExit("no mutant %s in %s" % (name, slice_dir))


def main():
    before, after = pathlib.Path(sys.argv[1]).resolve(), pathlib.Path(sys.argv[2]).resolve()
    work, out = pathlib.Path(sys.argv[3]).resolve(), pathlib.Path(sys.argv[4])
    for tree in (before, after):
        if work == tree or tree in work.parents:
            sys.exit("WORKDIR must be outside both checkouts")
    ws, target = work / "rust", work / "target"
    ws.mkdir(parents=True, exist_ok=True)
    subprocess.run(["rsync", "-a", "--delete", "--exclude=target", "--exclude=parity/cases",
                    str(before / "rust") + "/", str(ws) + "/"], check=True)
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_BUILD_JOBS="4")

    def build():
        argv = ["cargo", "build", "-q"] + [a for b in BINS for a in ("--bin", b)]
        r = subprocess.run(argv, cwd=ws, env=env, capture_output=True, text=True, timeout=3600)
        return r.returncode == 0, r.stderr[-1500:]

    def killed(tree, tag):
        report = work / ("report-%s.json" % tag)
        cenv = {k: v for k, v in os.environ.items() if k != "TMPDIR"}
        cenv["PARITY_RUST_TARGET"] = str(target / "debug")
        subprocess.run([sys.executable, str(tree / "rust/parity/parity.py"), "check", str(tree / "rust/parity/cases"),
                        "--require-rust", "--jobs", "12", "--report", str(report)],
                       env=cenv, capture_output=True, timeout=7200)
        rows = json.loads(report.read_text())["cases"]
        return sorted(r[0] for r in rows if r[1] not in ("PASS", "DIVERGED", "SKIP"))

    sample = [(s, n, *load(after / "rust/parity/tools", s, n)) for s, n in SAMPLE]
    ok, err = build()
    assert ok, err
    base = (killed(before, "before"), killed(after, "after"))
    assert base == ([], []), [b[:5] for b in base]
    results = json.loads(out.read_text()) if out.exists() else {}
    differ = 0
    for slice_dir, name, rel, old, new in sample:
        key = "%s/%s" % (slice_dir, name)
        if key in results:
            continue
        path = ws / rel
        src = path.read_text()
        assert src.count(old) == 1, (key, src.count(old))
        path.write_text(src.replace(old, new))
        try:
            ok, err = build()
            if not ok:
                results[key] = {"build_error": err}
            else:
                results[key] = {"before": killed(before, "before"), "after": killed(after, "after")}
        finally:
            path.write_text(src)
        r = results[key]
        same = r.get("before") == r.get("after")
        differ += not same
        print(key, len(r.get("before", [])), len(r.get("after", [])), "same" if same else "DIFFERENT", flush=True)
        out.write_text(json.dumps(results, indent=1))
    print("mutants %d, differing kill sets %d" % (len(results), differ))
    sys.exit(1 if differ else 0)


main()
