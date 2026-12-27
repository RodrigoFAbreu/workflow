"""Self-tests for meta.json (no machine-specific absolute paths) and the
guard that keeps such paths out of every committed case file."""
import json
import re
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import components  # noqa: E402
import parity  # noqa: E402

CORPORA = [component.cases for component in components.discover().values()]

# Deny rule: a committed case file must not hold a path that only exists on one
# machine. /tmp/ is deliberately NOT denied: recorded outputs legitimately hold
# raw /tmp/parity-... paths, which the tmp-paths normalizer replaces in the
# compare. /etc/... and the like are not machine-specific.
DENY = [re.compile(p) for p in (rb"/home/", rb"/Users/", rb"/root/", rb"/opt/hostedtoolcache", rb"/usr/lib/python3", rb"/usr/local/lib/python3")]
STDLIB_DENY = (rb"/opt/hostedtoolcache", rb"/usr/lib/python3", rb"/usr/local/lib/python3")
# (case id, regex on the matched text): inputs that deliberately hold such a path.
ALLOW = [
    # the case's own temporary home directory
    ("c2-root-env", rb"/tmp/parity-[^/]+/side-[^/]+/home/ctl"),
    ("c2-root-home", rb"/tmp/parity-[^/]+/side-[^/]+/home/"),
    ("c2-root-no-repo", rb"/tmp/parity-[^/]+/side-[^/]+/home/workflow-controller"),
    ("c2-settings-target", rb"/tmp/parity-[^/]+/side-[^/]+/home/s\.json"),
    ("m6-plan-cache-from-home", rb"/tmp/parity-[^/]+/side-[^/]+/cwd/w/home/\.cache/workflow-manager"),
    ("m3-cache-root-home", rb"/tmp/parity-[^/]+/side-[^/]+/home/\.cache/workflow-manager"),
    ("c11-credentials-files", rb"/tmp/parity-[^/]+/side-[^/]+/home/\.\./cwd/keys/setting"),
    ("c11-credentials-order", rb"/tmp/parity-[^/]+/side-[^/]+/home/\.config/signalhub"),
    # ~root, from the password database
    ("c2-root-named-user", rb"/root/no-such-c2"),
]
FIX = "run `python3 rust/parity/parity.py scrub-meta rust/parity/cases` to strip meta.json, and re-record other files from a /tmp checkout"


def case_dir(path):
    for d in path.parents:
        if (d / "case.json").is_file():
            return d
        if d in CORPORA:
            break
    return None


class ScrubMetaTest(unittest.TestCase):
    def test_scrubbed_meta_drops_repo_and_non_tmp_root(self):
        self.assertEqual(parity.scrubbed_meta({"root": "/tmp/parity-x", "repo": "/home/u/r", "head": "a"}),
                         {"root": "/tmp/parity-x", "head": "a"})
        self.assertEqual(parity.scrubbed_meta({"root": "/home/u/.cache/p", "repo": "/home/u/r"}), {})

    def test_record_writes_no_absolute_repo(self):
        res = {"root": str(Path("/tmp/parity-x")), "repo": "/home/u/r", "stdout": b"", "stderr": b"",
               "exit_code": 0, "files": {}, "deleted": []}
        with tempfile.TemporaryDirectory() as t:
            class C:
                expected = Path(t) / "expected"
            parity.write_expected(C, res)
            meta = json.loads((C.expected / "meta.json").read_text())
        self.assertEqual(meta, {"root": "/tmp/parity-x"})

    def test_reader_tolerates_old_repo_key(self):
        with tempfile.TemporaryDirectory() as t:
            exp = Path(t) / "expected"
            (exp / "files").mkdir(parents=True)
            (exp / "meta.json").write_text(json.dumps({"root": "/home/u/.cache/p", "repo": "/home/u/r"}) + "\n")
            (exp / "stdout").write_bytes(b"")
            (exp / "stderr").write_bytes(b"")
            (exp / "exit_code").write_text("0\n")
            (exp / "files.json").write_text(json.dumps({"entries": {}, "deleted": []}))
            class C:
                id = "x"
                expected = exp
            got = parity.read_expected(C)
            (exp / "meta.json").write_text("{}\n")
            bare = parity.read_expected(C)
        for r in (got, bare):
            self.assertEqual(r["repo"], str(parity.REPO))  # the old recorded repo is ignored
            self.assertNotIn("/home", r["root"])
            self.assertTrue(r["root"] and r["repo"])  # never empty: an empty needle matches everything

    def test_scrub_meta_command(self):
        with tempfile.TemporaryDirectory() as t:
            f = Path(t) / "c" / "expected" / "meta.json"
            f.parent.mkdir(parents=True)
            f.write_text(json.dumps({"root": "/tmp/p", "repo": "/home/u/r", "head": "h"}) + "\n")
            self.assertEqual(parity.cmd_scrub_meta(t), 1)
            self.assertEqual(json.loads(f.read_text()), {"root": "/tmp/p", "head": "h"})
            self.assertEqual(parity.cmd_scrub_meta(t), 0)


class NoLocalPathsTest(unittest.TestCase):
    def scan(self, root, allow=ALLOW):
        hits = []
        for f in sorted(p for p in Path(root).rglob("*") if p.is_file()):
            data = f.read_bytes()
            for rx in DENY:
                m = rx.search(data)
                if not m:
                    continue
                cd = case_dir(f)
                cid = cd.name if cd else ""
                if any(cid == a and re.search(pat, data) for a, pat in allow):
                    continue
                if rx.pattern in STDLIB_DENY and cd and b"py-stdlib-path" in (cd / "case.json").read_bytes():
                    continue  # D-016: the stdlib prefix is normalized for this case
                hits.append("%s: %s" % (f, rx.pattern.decode()))
        return hits

    def test_cases_hold_no_machine_specific_paths(self):
        hits = [hit for cases in CORPORA for hit in self.scan(cases)]
        self.assertEqual(hits, [], "machine-specific absolute paths in committed cases (%s):\n%s"
                         % (FIX, "\n".join(hits[:20])))

    def test_guard_flags_a_stdlib_path_unless_normalized(self):
        with tempfile.TemporaryDirectory() as t:
            c = Path(t) / "c1"
            (c / "expected").mkdir(parents=True)
            (c / "case.json").write_text("{}")
            for prefix in ("/usr/lib/python3.14", "/usr/local/lib/python3.14", "/opt/hostedtoolcache/Python"):
                (c / "expected" / "stdout").write_text("File \"%s/unittest/loader.py\"\n" % prefix)
                self.assertEqual(len(self.scan(t)), 1, prefix)
                (c / "case.json").write_text('{"normalize": [{"name": "py-stdlib-path"}]}')
                self.assertEqual(self.scan(t), [], prefix)
                (c / "case.json").write_text("{}")

    def test_guard_fails_on_planted_path(self):
        with tempfile.TemporaryDirectory() as t:
            c = Path(t) / "c1"
            (c / "expected").mkdir(parents=True)
            (c / "case.json").write_text("{}")
            (c / "expected" / "stdout").write_text("see /tmp/parity-ab/x and /etc/passwd\n")
            self.assertEqual(self.scan(t), [])
            (c / "expected" / "meta.json").write_text('{"repo": "/home/someone/w"}\n')
            self.assertEqual(len(self.scan(t)), 1)
            self.assertEqual(self.scan(t, [("c1", rb"/home/someone")]), [])


if __name__ == "__main__":
    unittest.main()
