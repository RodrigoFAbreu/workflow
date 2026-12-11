#!/usr/bin/env python3
"""Refactor B2's proof that storing the case trees with portable names changed no byte a run
sees. For every case of BEFORE and AFTER (two checkouts' `rust/parity/cases`), materialise the
whole case directory with the harness's own materialiser (`parity.materialise_tree`, which
decodes every name) and list its (path bytes, type, mode, content sha256 or link target);
BEFORE's cases are listed as they are (`--before-encoded` materialises them too). Also compare
what `parity.read_expected` reads from each `expected*/` (the recorded outputs, through
`stored_paths`). Prints the differences and the totals; exit 1 on any difference.
Usage: path_equality.py BEFORE_CASES AFTER_CASES SCRATCH [--before-encoded] [--ids FILE]"""
import hashlib
import os
import shutil
import stat
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import parity  # noqa: E402


def listing(root):
    out = []
    rb = os.fsencode(root)
    for dirpath, dirnames, filenames in os.walk(rb):
        dirnames.sort()
        for n in sorted(dirnames + filenames):
            full = os.path.join(dirpath, n)
            rel = os.path.relpath(full, rb)
            st = os.lstat(full)
            if stat.S_ISLNK(st.st_mode):
                out.append((rel, "symlink", None, os.readlink(full)))
            elif stat.S_ISDIR(st.st_mode):
                out.append((rel, "dir", stat.S_IMODE(st.st_mode), None))
            else:
                with open(full, "rb") as f:
                    out.append((rel, "file", stat.S_IMODE(st.st_mode), hashlib.sha256(f.read()).hexdigest()))
    return out


def view(case_dir, scratch, materialise):
    if not materialise:
        return listing(case_dir)
    dest = scratch / "m"
    if dest.exists():
        shutil.rmtree(dest)
    parity.materialise_tree(case_dir, dest)
    try:
        return listing(dest)
    finally:
        shutil.rmtree(dest)


def recorded(case_dir, encoded):
    """What each `expected*/` records: `parity.read_expected` for an encoded tree, the same
    reads with the names as they are for a tree from before the encoding."""
    case = parity.Case.__new__(parity.Case)
    case.dir, case.id = Path(case_dir), Path(case_dir).name
    out = {}
    saved = parity.stored_paths
    try:
        if not encoded:
            parity.stored_paths = lambda paths: {p: p for p in paths}
        for exp in sorted(Path(case_dir).glob("expected*")):
            if (exp / "files.json").is_file():
                r = parity.read_expected(case, exp)
                out[exp.name] = {k: r[k] for k in ("stdout", "stderr", "exit_code", "files", "deleted")}
    finally:
        parity.stored_paths = saved
    return out


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    before, after, scratch = Path(args[0]), Path(args[1]), Path(args[2])
    ids_file = sys.argv[sys.argv.index("--ids") + 1] if "--ids" in sys.argv else None
    if ids_file:
        args = args[:3]
    scratch.mkdir(parents=True, exist_ok=True)
    ids_b = sorted(p.name for p in before.iterdir() if (p / "case.json").is_file())
    ids_a = sorted(p.name for p in after.iterdir() if (p / "case.json").is_file())
    bad = 0
    if ids_b != ids_a:
        print("case ids differ:", sorted(set(ids_b) ^ set(ids_a))[:20])
        bad += 1
    ids = ids_b
    if ids_file:
        ids = [i for i in Path(ids_file).read_text().split() if i in set(ids_b)]
    entries = 0
    for n, cid in enumerate(ids):
        lb = view(before / cid, scratch, "--before-encoded" in sys.argv)
        la = view(after / cid, scratch, True)
        entries += len(lb)
        if lb != la:
            bad += 1
            print("DIFF", cid, sorted(set(lb) ^ set(la))[:6])
        elif recorded(before / cid, "--before-encoded" in sys.argv) != recorded(after / cid, True):
            bad += 1
            print("DIFF recorded outputs", cid)
        if n % 5000 == 0:
            print("...", n, flush=True)
    print("cases %d, entries %d, differences %d" % (len(ids), entries, bad))
    sys.exit(1 if bad else 0)


main()
