#!/usr/bin/env python3
"""Exact-oracle fuzz of the manual verdict ingest's feedback reader (`claims_io::existing_feedback`,
Python's `read_review_feedback` inside `_store_manual_verdict`): the frozen Python and the Rust shim
on the same random `REVIEW_FEEDBACK.md`, through the three ingests that store a verdict
(`_ingest_feedback_only_verdict`, and `ingest_manual_review_verdict` at a feedback-only and at a
two-stage row). Each case starts from a corpus case of that ingest and replaces the setup step
that writes the existing feedback file with a random one: bytes (the verdict itself, CRLF and CR
forms, a BOM, invalid UTF-8, encoded surrogates, NUL, another item's verdict, random text), a
directory, a symlink (dangling or to a file), no file, or a file without read permission.

`gen OUTDIR SEED COUNT` writes the cases (`case.json`, and the template's `input/`). `parity.py both` then compares the two
sides exactly (the frame and the files). The read-time errno is injected into both processes with
an `LD_PRELOAD` `read()` hook (`FAILREAD_ERRNO`, on `REVIEW_FEEDBACK.md` only), whose wrappers
`run` builds: `run OUTDIR HOOK.so SCRATCH` runs `both` with no hook and with `ENOENT`, `EIO`,
`EACCES` and `EISDIR` at `read()`, and prints each summary.

Usage: fuzz.py gen OUTDIR SEED COUNT | fuzz.py run OUTDIR HOOK.so SCRATCH"""
import base64
import copy
import json
import os
import pathlib
import random
import shutil
import subprocess
import sys
from collections import Counter

WT = pathlib.Path(__file__).resolve().parents[4]
CASES = WT / "rust/parity/cases"
TEMPLATES = ["git5f-ingest-existing-crlf-same-text", "git5g3-ing-fo-existing-crlf-same-text",
             "git5g3-ingb-impl-feedback-same"]
ERRNOS = {"none": None, "enoent": 2, "eio": 5, "eacces": 13, "eisdir": 21}


def feedback_step(setup):
    for n, step in enumerate(setup):
        if "write" in step and step["write"].endswith("/REVIEW_FEEDBACK.md"):
            return n, step["write"]
    raise AssertionError("no feedback write")


def random_bytes(rng, verdict):
    pieces = [verdict.encode(), b"\r\n", b"\r", b"\n", "é".encode(), b"\xff", b"\xef\xbb\xbf", b"\xed\xa0\x80",
              b"\x00", b"Status: APPROVE\n", b"Work item: other\n", b"Work item: wi\n", b"# Review feedback\n"]
    return b"".join(rng.choice(pieces) for _ in range(rng.randrange(0, 6)))


def variant(rng, path, verdict):
    """The setup steps that leave `path` in one random form, and the form's name."""
    kind = rng.choice(["same", "crlf", "cr", "bom", "other-item", "bytes", "bytes", "bytes", "empty", "dir",
                       "dangling", "symlink", "absent", "unreadable"])
    text = {"same": verdict.encode(), "crlf": verdict.replace("\n", "\r\n").encode(),
            "cr": verdict.replace("\n", "\r").encode(), "bom": b"\xef\xbb\xbf" + verdict.encode(),
            "other-item": verdict.replace("Work item: ", "Work item: other").encode(), "empty": b""}.get(kind)
    if kind == "bytes":
        text = random_bytes(rng, verdict)
    if text is not None:
        return kind, [{"write": path, "b64": base64.b64encode(text).decode()}]
    if kind == "dir":
        return kind, [{"mkdir": path}]
    if kind == "dangling":
        return kind, [{"symlink": path, "to": "missing.md"}]
    if kind == "symlink":
        return kind, [{"write": path + ".real", "text": verdict}, {"symlink": path, "to": "REVIEW_FEEDBACK.md.real"}]
    if kind == "unreadable":
        return kind, [{"write": path, "text": verdict}, {"chmod": path, "mode": "000"}]
    return kind, []


def gen(out, seed, count):
    rng = random.Random(seed)
    templates = [(t, json.loads((CASES / t / "case.json").read_text())) for t in TEMPLATES]
    for i in range(count):
        name, case = rng.choice(templates)
        case = copy.deepcopy(case)
        setup = case["kwargs"]["setup"]
        n, path = feedback_step(setup)
        kind, steps = variant(rng, path, case["args"][3])
        setup[n:n + 1] = steps
        case["id"] = "b1-fuzz-%d-%05d-%s" % (seed, i, kind)
        case["description"] = kind
        (out / case["id"]).mkdir(parents=True)
        if (CASES / name / "input").is_dir():
            shutil.copytree(CASES / name / "input", out / case["id"] / "input", symlinks=True)
        (out / case["id"] / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n")


def wrappers(scratch, hook, errno):
    """`python3` and the three binaries, each run with the hook (`parity.py` and its workers without)."""
    target = pathlib.Path(os.environ.get("PARITY_RUST_TARGET", WT / "rust/target/debug")).resolve()
    d = scratch / ("bin-%d" % errno)
    d.mkdir(parents=True, exist_ok=True)
    pre = "LD_PRELOAD=%s FAILREAD_ERRNO=%d" % (hook, errno)
    (d / "python3").write_text('#!/bin/sh\ncase "$*" in\n  *parity.py*|*multiprocessing*) exec -a "$0" %s "$@" ;;\n'
                               '  *) %s exec -a "$0" %s "$@" ;;\nesac\n' % (sys.executable, pre, sys.executable))
    for name in ("workflow-core-parity-shim", "workflow-core-protocol-cli", "workflow-core-state-cli"):
        (d / name).write_text('#!/bin/sh\n%s exec %s "$@"\n' % (pre, target / name))
    for p in d.iterdir():
        p.chmod(0o755)
    return d


def run(out, hook, scratch):
    env = {k: v for k, v in os.environ.items() if k != "TMPDIR"}
    for name, errno in ERRNOS.items():
        report = scratch / ("report-%s.json" % name)
        python, e = sys.executable, dict(env)
        if errno is not None:
            d = wrappers(scratch, pathlib.Path(hook).resolve(), errno)
            python, e["PARITY_RUST_TARGET"] = str(d / "python3"), str(d)
        p = subprocess.run([python, str(WT / "rust/parity/parity.py"), "both", str(out), "--jobs", "8",
                            "--report", str(report)], env=e, capture_output=True, text=True)
        summary = [line for line in p.stdout.splitlines() if line.startswith("summary:")]
        rows = json.loads(report.read_text())["cases"]
        print(name, summary, dict(Counter(r[1] for r in rows)), flush=True)
        if p.returncode:
            print(p.stdout[-3000:])


if __name__ == "__main__":
    if sys.argv[1] == "gen":
        gen(pathlib.Path(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4]))
    else:
        run(pathlib.Path(sys.argv[2]), sys.argv[3], pathlib.Path(sys.argv[4]))
