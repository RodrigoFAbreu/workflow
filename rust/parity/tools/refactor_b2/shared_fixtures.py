#!/usr/bin/env python3
"""Refactor B2's measurement for shared fixtures: group the cases' `input/` trees (the fixture
the harness copies into the run's cwd) by the content hash of the materialised tree (decoded
path, mode, content), and the recorded `expected*/files/` trees the same way; print the corpus
size, the top groups and what sharing each identical tree once would save.
Usage: shared_fixtures.py CASESDIR [TOP]"""
import hashlib
import os
import stat
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import parity  # noqa: E402

BLOCK = 4096


def tree(root):
    """(hash, files, bytes, blocks) of the tree under root, names decoded."""
    h, files, size, blocks = hashlib.sha256(), 0, 0, 0
    rb = os.fsencode(root)
    for dirpath, dirnames, filenames in os.walk(rb):
        dirnames.sort()
        for n in sorted(filenames + [d for d in dirnames if os.path.islink(os.path.join(dirpath, d))]):
            full = os.path.join(dirpath, n)
            rel = b"/".join(parity.decode_component(c) for c in os.path.relpath(full, rb).split(b"/"))
            st = os.lstat(full)
            if stat.S_ISLNK(st.st_mode):
                h.update(b"L" + rel + b"\0" + os.readlink(full) + b"\0")
                continue
            with open(full, "rb") as f:
                data = f.read()
            h.update(b"F" + rel + b"\0" + oct(stat.S_IMODE(st.st_mode)).encode() + hashlib.sha256(data).digest())
            files += 1
            size += len(data)
            blocks += max(1, -(-len(data) // BLOCK))
    return h.hexdigest(), files, size, blocks


def main():
    cases = Path(sys.argv[1])
    top = int(sys.argv[2]) if len(sys.argv) > 2 else 20
    total_files = total_bytes = total_blocks = 0
    groups = {"input": {}, "expected": {}}
    for d in sorted(p for p in cases.iterdir() if (p / "case.json").is_file()):
        for dirpath, _, filenames in os.walk(d):
            for n in filenames:
                st = os.lstat(os.path.join(dirpath, n))
                total_files += 1
                total_bytes += st.st_size
                total_blocks += max(1, -(-st.st_size // BLOCK))
        roots = [("input", d / "input")] + [("expected", e / "files") for e in sorted(d.glob("expected*"))]
        for kind, root in roots:
            if root.is_dir():
                digest, files, size, blocks = tree(root)
                if files:
                    groups[kind].setdefault(digest, [files, size, blocks, []])[3].append(d.name)
    print("corpus: %d files, %.1f MB of content, %.1f MB in 4 KiB blocks" % (
        total_files, total_bytes / 1e6, total_blocks * BLOCK / 1e6))
    for kind, g in groups.items():
        trees = sum(len(v[3]) for v in g.values())
        save_b = sum((len(v[3]) - 1) * v[1] for v in g.values())
        save_k = sum((len(v[3]) - 1) * v[2] for v in g.values())
        save_f = sum((len(v[3]) - 1) * v[0] for v in g.values())
        print("%s trees: %d in %d distinct; sharing each once saves %d files, %.1f MB of content (%.1f%%), "
              "%.1f MB in blocks (%.1f%%)" % (kind, trees, len(g), save_f, save_b / 1e6, 100 * save_b / total_bytes,
                                              save_k * BLOCK / 1e6, 100 * save_k / total_blocks))
        ranked = sorted(g.items(), key=lambda kv: -(len(kv[1][3]) - 1) * kv[1][2])
        for digest, (files, size, blocks, ids) in ranked[:top]:
            print("  %s x%-5d %4d files %8d B  saves %7.2f MB in blocks  e.g. %s" % (
                digest[:12], len(ids), files, size, (len(ids) - 1) * blocks * BLOCK / 1e6, ids[0]))


main()
