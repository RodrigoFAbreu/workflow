#!/usr/bin/env python3
"""Refactor B2: store every case's file trees (`input/`, `expected*/files/`) with portable names
(`parity.stored_paths`, README.md, "Portable case paths"). Rewrites only the trees whose stored
names differ; file bytes, modes and symlink targets are kept. Idempotent: an encoded tree is left
alone. Prints the cases and paths it renamed.
Usage: reencode.py CASESDIR"""
import json
import os
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import parity  # noqa: E402


def tree_files(root):
    """{relative path (bytes): (kind, mode, payload)} of the files and symlinks under root."""
    out = {}
    rb = os.fsencode(root)
    for dirpath, dirnames, filenames in os.walk(rb):
        for n in dirnames + filenames:
            full = os.path.join(dirpath, n)
            rel = os.path.relpath(full, rb)
            st = os.lstat(full)
            if os.path.islink(full):
                out[rel] = ("symlink", None, os.readlink(full))
            elif os.path.isfile(full):
                with open(full, "rb") as f:
                    out[rel] = ("file", st.st_mode & 0o7777, f.read())
    return out


def decoded(stored):
    return b"/".join(parity.decode_component(c) for c in stored.split(b"/"))


def reencode(tree, wanted):
    """Rewrite `tree` so that each file's stored name is `wanted`'s ({original: stored})."""
    files = tree_files(tree)
    by_original = {decoded(rel): v for rel, v in files.items()}
    if set(by_original) != set(wanted):
        raise SystemExit("%s: the tree's files are not the expected set: %r" % (
            tree, sorted(set(by_original) ^ set(wanted))[:5]))
    if all(wanted[decoded(rel)] == rel for rel in files):
        return []
    shutil.rmtree(tree)
    for original, stored in sorted(wanted.items()):
        kind, mode, payload = by_original[original]
        path = os.path.join(os.fsencode(tree), stored)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        if kind == "symlink":
            os.symlink(payload, path)
        else:
            with open(path, "wb") as f:
                f.write(payload)
            os.chmod(path, mode)
    return sorted((o, s) for o, s in wanted.items() if o != s)


def main():
    cases = Path(sys.argv[1])
    total = 0
    for d in sorted(p for p in cases.iterdir() if (p / "case.json").is_file()):
        renamed = []
        if (d / "input").is_dir():
            originals = [decoded(rel) for rel in tree_files(d / "input")]
            renamed += reencode(d / "input", parity.stored_paths(originals))
        for exp in sorted(d.glob("expected*")):
            if not (exp / "files.json").is_file():
                continue
            entries = json.loads((exp / "files.json").read_bytes())["entries"]
            listed = [os.fsencode(rel) for rel, e in entries.items() if e["type"] == "file" and not e.get("unreadable")]
            if (exp / "files").is_dir():
                renamed += reencode(exp / "files", parity.stored_paths(listed))
            elif listed:
                raise SystemExit("%s lists files but has no files/" % exp)
        if renamed:
            total += 1
            print(d.name, len(renamed))
            for o, s in renamed:
                print("   %r -> %r" % (o, s))
    print("cases re-encoded:", total)


main()
