#!/usr/bin/env python3
"""Count the tracked paths under rust/parity that Windows or macOS cannot check out, or that git
would read as attributes in a case tree, by class (`parity.portable_problems`): from the repository
root, and with a Windows checkout prefix of CHECKOUT_PREFIX characters. Also counts the case
directory names among them and the cases hit.
Usage: path_classes.py [REPO]"""
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import parity  # noqa: E402

repo = sys.argv[1] if len(sys.argv) > 1 else str(Path(__file__).resolve().parents[4])
out = subprocess.run(["git", "-C", repo, "ls-files", "-z", "--", "rust/parity"], capture_output=True, check=True).stdout
paths = [p for p in out.split(b"\0") if p]
print("tracked paths under rust/parity:", len(paths))
for prefix in (0, parity.CHECKOUT_PREFIX):
    print("with a checkout prefix of %d characters:" % prefix)
    for cls, hits in parity.portable_problems(paths, prefix).items():
        cases = {h.split(b"/")[3] for h in hits if h.startswith(b"rust/parity/cases/") and h.count(b"/") > 3}
        dirs = {h.split(b"/")[3] for h in hits if h.startswith(b"rust/parity/cases/") and h.count(b"/") == 3} | {
            h.split(b"/")[3] for h in hits if h.startswith(b"rust/parity/cases/")
            and cls in parity.portable_classes(h.split(b"/")[3])}
        print("  %-20s paths %5d  cases %4d  case directory names %d" % (cls, len(hits), len(cases), len(dirs)))
print("longest path:", max(len(p) for p in paths))
