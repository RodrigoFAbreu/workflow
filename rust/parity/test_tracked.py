"""Self-test: every recorded output of a case is tracked by git.

A fixture's own `.gitignore` snapshotted under `expected*/files/` is a real
ignore file once committed, and it can hide recorded files from a plain
`git add` (see README.md, "`.ai-review/` inside cases"). A case whose outputs
are only in one work tree cannot be checked from the commit, so this fails
when a file under a case's `expected*/` tree is untracked or ignored, or when
a file that an `expected*/files.json` lists is not tracked. It also fails when
any tracked path of the repository is not valid UTF-8: git on macOS and
Windows cannot check such a name out, so a case that needs one creates it at
run time instead (an archive input, or the wrapper's `setup_entries`).
"""
import json
import re
import shutil
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import components  # noqa: E402
import parity  # noqa: E402

CASES = Path(__file__).resolve().parent / "cases"
CORPORA = [component.cases for component in components.discover().values()]
EXPECTED = re.compile(r"^[^/]+/expected[^/]*/")


def git_paths(*args, cases=CASES):
    out = subprocess.run(["git", "ls-files", "-z", *args, "--", "."], cwd=cases,
                         capture_output=True, check=True).stdout
    return [p for p in out.decode("utf-8", "surrogateescape").split("\0") if p]


def untracked_expected():
    # without --exclude-standard, --others lists ignored files too
    return sorted(p for cases in CORPORA for p in git_paths("--others", cases=cases) if EXPECTED.match(p))


def listed_but_untracked(cases, tracked):
    missing = []
    for fj in sorted(cases.glob("*/expected*/files.json")):
        base = fj.parent.relative_to(cases).as_posix() + "/files/"
        entries = json.loads(fj.read_bytes())["entries"]
        # the recorded files are stored under their portable names (README.md, "Portable case paths")
        stored = parity.stored_paths(rel for rel, e in entries.items() if e.get("type") == "file" and not e.get("unreadable"))
        for rel, e in entries.items():
            if e.get("type") == "file" and not e.get("unreadable") and base + stored[rel] not in tracked:
                missing.append(base + stored[rel])
    return missing


def non_utf8_tracked_paths():
    """Every tracked path of the repository (not only the cases) that is not valid UTF-8, as bytes."""
    top = subprocess.run(["git", "rev-parse", "--show-toplevel"], cwd=CASES, capture_output=True,
                         check=True).stdout.strip()
    out = subprocess.run(["git", "ls-files", "-z"], cwd=top, capture_output=True, check=True).stdout
    bad = []
    for path in out.split(b"\0"):
        try:
            path.decode("utf-8")
        except UnicodeDecodeError:
            bad.append(path)
    return bad


def in_work_tree():
    if shutil.which("git") is None:
        return False
    r = subprocess.run(["git", "rev-parse", "--is-inside-work-tree"], cwd=CASES, capture_output=True)
    return r.returncode == 0 and r.stdout.strip() == b"true"


@unittest.skipUnless(in_work_tree(), "the cases are not in a git work tree")
class RecordedOutputsTrackedTest(unittest.TestCase):
    FIX = "track them with `git add -f` (README.md, \"`.ai-review/` inside cases\")"

    def test_no_untracked_or_ignored_file_under_expected(self):
        hits = untracked_expected()
        self.assertEqual(hits, [], "%d untracked or ignored files under expected*/ (%s):\n%s"
                         % (len(hits), self.FIX, "\n".join(hits[:20])))

    def test_every_listed_file_is_tracked(self):
        hits = [hit for cases in CORPORA for hit in listed_but_untracked(cases, set(git_paths(cases=cases)))]
        self.assertEqual(hits, [], "%d files listed in files.json are not tracked (%s):\n%s"
                         % (len(hits), self.FIX, "\n".join(hits[:20])))

    def test_every_tracked_path_is_valid_utf8(self):
        hits = non_utf8_tracked_paths()
        self.assertEqual(hits, [], "%d tracked paths are not valid UTF-8 (a clone on macOS or Windows would "
                         "fail; carry the name in an archive or the wrapper's `setup_entries`):\n%s"
                         % (len(hits), "\n".join(repr(p) for p in hits[:20])))


if __name__ == "__main__":
    unittest.main()
