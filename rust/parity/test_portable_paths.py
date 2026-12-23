"""Portable case paths (README.md, "Portable case paths"): the codec, the materialiser, the
guard that no tracked path under rust/parity is one Windows or macOS cannot check out, and the
byte-equality tool of Refactor B2 (`tools/refactor_b2/path_equality.py`)."""
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import parity  # noqa: E402

#: Tracked paths that are longer than MAX_PATH once a Windows checkout prefix is put before them
#: (but not from the repository root). A Windows checkout needs `core.longpaths` for them; no
#: other may be added.
LONG_PATHS = {
    b'rust/parity/cases/protocol-p9d-autoadd-s13-r23-reconcile-no-progress-proof-last-completed-null/expected/files/.ai-review/wi/review-baselines/MANUAL_EXTERNAL_PLAN_REVIEW/pin/docs/ai-workflow/requirements/wi-mapping.json',
    b'rust/parity/cases/protocol-p9d-pin-reconcile-history-state-nesting-1001-levels-divergence/expected-rust/files/.ai-review/wi/review-baselines/MANUAL_EXTERNAL_PLAN_REVIEW/pin/docs/ai-workflow/requirements/wi-mapping.json',
    b'rust/parity/cases/protocol-p9d-trfloor-s02-r14a-reconcile-no-progress-w-commit-gate-policy-floor/expected/files/.ai-review/wi/review-baselines/MANUAL_EXTERNAL_PLAN_REVIEW/pin/docs/ai-workflow/requirements/wi-mapping.json',
    b'rust/parity/cases/protocol-p9d-trwithdraw-s03-r9-reconcile-progress-w-publish-and-bind-plan-bundle/expected/files/.ai-review/wi/review-baselines/MANUAL_EXTERNAL_PLAN_REVIEW/pin/docs/ai-workflow/registry/wi-registry.json',
    b'rust/parity/cases/protocol-p9d-trwithdraw-s03-r9-reconcile-progress-w-publish-and-bind-plan-bundle/expected/files/.ai-review/wi/review-baselines/MANUAL_EXTERNAL_PLAN_REVIEW/pin/docs/ai-workflow/requirements/wi-mapping.json',
}

HOSTILE = [b"q\"uote.txt", b"plan.md ", b"a.", b"x\ny", b"t\tab", b"ctl\x01", b":x", b"a*b", b"<>|?",
           b"back\\slash", b"CON", b"con.txt", b"Nul.tar.gz", b"COM1", b"lpt9.x", b"aux ", b"\xff\xfe",
           b"%", b"%%", b"%%x", b"%2F", b"100%", b"%41", b"w\xc2\xa0\xf0\x9f\x98\x80'\"\\", b"..x"]


def merged_names(stored):
    """True when two stored names of a tree decode to one name: the stored and the decoded paths
    (every prefix of each) are counted, and a collision, in a directory or between directories,
    makes the decoded count the smaller."""
    def prefixes(paths):
        return {b"/".join(parts[:i + 1]) for parts in (p.split(b"/") for p in paths) for i in range(len(parts))}
    decoded = [b"/".join(parity.decode_component(c) for c in s.split(b"/")) for s in stored]
    return len(prefixes(decoded)) != len(prefixes(stored))


def tracked():
    out = subprocess.run(["git", "ls-files", "-z", "--", "."], cwd=HERE, capture_output=True, check=True).stdout
    top = subprocess.run(["git", "rev-parse", "--show-prefix"], cwd=HERE, capture_output=True, check=True).stdout
    return [top.strip() + p for p in out.split(b"\0") if p]


def in_work_tree():
    if shutil.which("git") is None:
        return False
    r = subprocess.run(["git", "rev-parse", "--is-inside-work-tree"], cwd=HERE, capture_output=True)
    return r.returncode == 0 and r.stdout.strip() == b"true"


class CodecTest(unittest.TestCase):
    def test_every_name_round_trips_and_its_stored_form_is_portable(self):
        for name in HOSTILE + [b"ok", b"README.md", b"Z.py", "r\u00e9gistry.json".encode()]:
            for fold in (False, True):
                with self.subTest(name=name, fold=fold):
                    stored = parity.encode_component(name, fold)
                    self.assertEqual(parity.decode_component(stored), name)
                    self.assertEqual(parity.portable_classes(stored), [])
                    stored.decode("utf-8")

    def test_safe_names_stay_plain_and_encoded_ones_carry_the_mark(self):
        for name in (b"ok", b"a%b", b"100%", b"README.md", b".gitignore", b"gitattributes", b".gitattributes2"):
            self.assertEqual(parity.encode_component(name), name)
        self.assertEqual(parity.encode_component(b'q"uote.txt'), b"%%q%22uote.txt")
        self.assertEqual(parity.encode_component(b"plan.md "), b"%%plan.md%20")
        self.assertEqual(parity.encode_component(b"con.txt"), b"%%%63on.txt")
        self.assertEqual(parity.encode_component(b"%%x"), b"%%%25%25x")  # a plain name never looks encoded
        self.assertEqual(parity.encode_component(b"\xff"), b"%%%FF")

    def test_attributes_names_round_trip(self):
        for path in (b".gitattributes", b".GITATTRIBUTES", b"a/.gitattributes/b",
                     b"gitattributes", b".gitattributes2", b".gitignore"):
            stored = parity.stored_paths([path])[path]
            self.assertEqual(b"/".join(parity.decode_component(c) for c in stored.split(b"/")), path)
            if b".gitattributes" in path.lower().split(b"/"):
                self.assertIn(b"%%%2E", stored)
            else:
                self.assertEqual(stored, path)
        self.assertEqual(parity.encode_component(b".gitattributes"), b"%%%2Egitattributes")

    def test_attributes_path_guard_is_limited_to_cases(self):
        inside = b"rust/parity/cases/c/input/.GitAttributes"
        component = b"rust/parity/components/x/cases/c/input/.gitattributes"
        outside = [b"rust/parity/.gitattributes", b"rust/parity/components/x/.gitattributes",
                   b"rust/parity/components/x/fixtures/cases/c/input/.gitattributes"]
        self.assertEqual(parity.portable_problems([inside, component, *outside], 0),
                         {"git-attributes": [inside, component]})

    @unittest.skipUnless(shutil.which("git"), "git is required")
    def test_recorded_attributes_do_not_rewrite_siblings_in_git(self):
        files = {b".gitattributes": b"* text eol=lf\n", b"sibling": b"one\r\ntwo\r\n"}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for encoded in (False, True):
                repo = root / str(encoded)
                repo.mkdir()
                def git(*args):
                    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True)
                git("init", "-q")
                git("config", "user.name", "Test")
                git("config", "user.email", "test@example.com")
                tree = repo / "recorded"
                if encoded:
                    parity.store_tree(tree, files)
                else:
                    tree.mkdir()
                    for name, data in files.items():
                        (tree / os.fsdecode(name)).write_bytes(data)
                git("add", ".")
                git("commit", "-qm", "record")
                clone = root / (str(encoded) + "-clone")
                subprocess.run(["git", "clone", "-q", "--no-local", str(repo), str(clone)],
                               check=True, capture_output=True)
                actual = (clone / "recorded" / "sibling").read_bytes()
                if encoded:
                    self.assertEqual(actual, files[b"sibling"])
                    out = root / "materialised"
                    parity.materialise_tree(clone / "recorded", out)
                    self.assertEqual((out / ".gitattributes").read_bytes(), files[b".gitattributes"])
                else:
                    self.assertNotEqual(actual, files[b"sibling"])
                    self.assertEqual(actual, b"one\ntwo\n")

    def test_siblings_that_differ_only_in_case_or_normalization_are_stored_apart(self):
        nfc, nfd = "\u00e9.txt", "e\u0301.txt"
        paths = ["src/Z.py", "src/z.py", "A/x", "a", "d/" + nfc, "d/" + nfd, "keep/Upper"]
        stored = parity.stored_paths(paths)
        self.assertEqual(stored["src/z.py"], "src/z.py")
        self.assertEqual(stored["src/Z.py"], "src/%%%5A.py")
        self.assertEqual(stored["A/x"], "%%%41/x")
        self.assertEqual(stored["keep/Upper"], "keep/Upper")  # no sibling collides with it
        self.assertEqual(parity.portable_problems([p.encode() for p in stored.values()]), {})
        for p, s in stored.items():
            self.assertEqual(b"/".join(parity.decode_component(c) for c in s.encode().split(b"/")), p.encode())

    def test_a_pair_that_differs_in_case_and_normalization_is_one_name(self):
        got = parity.portable_problems(["d/\u00c9".encode(), "d/e\u0301".encode()])
        self.assertEqual(got["case-collision"], [b"d/e\xcc\x81", b"d/\xc3\x89"])
        self.assertNotIn("nfc-collision", got)

    def test_a_bad_escape_is_refused(self):
        for name in (b"%%%4", b"%%%zz", b"%%%4a", b"%%", b"%%%2E", b"%%%2E%2E", b"%%a%2Fb", b"%%a%00"):
            with self.assertRaises(parity.HarnessError):
                parity.decode_component(name)

    def test_the_classes(self):
        got = parity.portable_problems([b"a/CON.txt", b"a/x:y", b"a/t.", b"a/c\x01", b"a/\xff", b"b/A", b"b/a",
                                        "c/\u00e9".encode(), "c/e\u0301".encode(), b"d/" + b"x" * 300])
        self.assertEqual(sorted(got), ["case-collision", "control", "long-path", "nfc-collision", "non-utf8",
                                       "reserved", "trailing-dot-space", "windows-char"])


class MaterialiseTest(unittest.TestCase):
    def test_two_stored_names_that_decode_alike_are_refused(self):
        self.assertFalse(merged_names([b"input/abc", b"input/%%%64"]))
        self.assertTrue(merged_names([b"input/abc", b"input/%%abc"]))
        self.assertTrue(merged_names([b"d/x", b"%%d/y"]))
        for pair in ((b"abc", b"%%abc"), (b"d/x", b"%%d/y")):
            with tempfile.TemporaryDirectory() as tmp:
                src = Path(tmp) / "src"
                for rel in pair:
                    (src / os.fsdecode(rel)).parent.mkdir(parents=True, exist_ok=True)
                    (src / os.fsdecode(rel)).write_bytes(b"x")
                with self.assertRaises(parity.HarnessError) as cm:
                    parity.materialise_tree(src, Path(tmp) / "out")
                self.assertIn("decode to the same name", str(cm.exception))

    def test_the_materialised_tree_is_the_original_bytes_modes_and_links(self):
        files = {b"plain.txt": b"p", b'q"/x\ny': b"n", b"A": b"upper", b"a": b"lower", b"run.sh": b"#!/bin/sh\n",
                 b"link": {"symlink": "plain.txt"}, b"\xff\xfe": b"bytes"}
        with tempfile.TemporaryDirectory() as tmp:
            stored, out = Path(tmp) / "stored", Path(tmp) / "out"
            parity.store_tree(stored, files)
            os.chmod(stored / "run.sh", 0o755)
            names = {os.fsencode(p.relative_to(stored)) for p in stored.rglob("*")}
            self.assertEqual(parity.portable_problems(names), {})
            parity.materialise_tree(stored, out)
            for rel, content in files.items():
                path = os.path.join(os.fsencode(out), rel)
                if isinstance(content, dict):
                    self.assertEqual(os.readlink(path), os.fsencode(content["symlink"]))
                else:
                    with open(path, "rb") as f:
                        self.assertEqual(f.read(), content)
            self.assertTrue(os.stat(os.path.join(os.fsencode(out), b"run.sh")).st_mode & stat.S_IXUSR)

    def test_a_case_with_a_hostile_input_name_runs_on_the_original_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp) / "c1"
            parity.store_tree(d / "input", {b'q"uote.txt': b"x"})
            argv = [sys.executable, "-c", "import os; print(sorted(os.listdir('.')))"]
            (d / "case.json").write_text(json.dumps({"id": "c1", "kind": "cli", "cwd_tree": True,
                                                     "argv": {"python": argv, "rust": None}}))
            res = parity.run_side(parity.Case(d), "python")
            self.assertEqual(res["stdout"], b"['q\"uote.txt']\n")
            parity.write_expected(parity.Case(d), res)
            self.assertTrue((d / "expected/files/%%q%22uote.txt").is_file())
            self.assertEqual(parity.read_expected(parity.Case(d))["files"]['q"uote.txt']["data"], b"x")


@unittest.skipUnless(in_work_tree(), "the cases are not in a git work tree")
class GuardTest(unittest.TestCase):
    def test_no_tracked_path_is_one_windows_or_macos_cannot_check_out(self):
        paths = tracked()
        self.assertEqual(parity.portable_problems(paths, 0), {})
        problems = parity.portable_problems(paths)
        self.assertEqual(set(problems), {"long-path"} if problems else set())
        self.assertEqual(set(problems.get("long-path", [])) - LONG_PATHS, set())

    def test_every_case_tree_is_stored_in_its_canonical_form(self):
        trees = {}
        for p in tracked():
            parts = p.split(b"/")
            top = 4 if parts[2:3] == [b"components"] else 2  # rust/parity/, or a component's folder
            if parts[:2] != [b"rust", b"parity"] or parts[top:top + 1] != [b"cases"] or len(parts) < top + 4:
                continue
            tree = top + 2
            if parts[tree] == b"input":
                root = tree + 1
            elif parts[tree].startswith(b"expected") and parts[tree + 1] == b"files" and len(parts) > tree + 2:
                root = tree + 2
            else:
                continue
            trees.setdefault(b"/".join(parts[:root]), []).append(b"/".join(parts[root:]))
        for root, stored in trees.items():
            self.assertFalse(merged_names(stored), root)
            decoded = {b"/".join(parity.decode_component(c) for c in s.split(b"/")): s for s in stored}
            self.assertEqual(parity.stored_paths(list(decoded)), decoded, root)


class PathEqualityToolTest(unittest.TestCase):
    TOOL = HERE / "tools" / "refactor_b2" / "path_equality.py"

    def make(self, root, encoded, data=b"x"):
        d = root / "c1"
        (d / "expected" / "files").mkdir(parents=True)
        (d / "case.json").write_text("{}")
        tree = {b'q"/a b.': data, b"A": b"1", b"a": b"2"}
        if encoded:
            parity.store_tree(d / "input", tree)
            parity.store_tree(d / "expected" / "files", {b'q"/a b.': data})
        else:
            for rel, content in tree.items():
                path = os.path.join(os.fsencode(d / "input"), rel)
                os.makedirs(os.path.dirname(path), exist_ok=True)
                with open(path, "wb") as f:
                    f.write(content)
            (d / "expected" / "files" / 'q"').mkdir()
            (d / "expected" / "files" / 'q"' / "a b.").write_bytes(data)
        (d / "expected" / "files.json").write_text(json.dumps({"entries": {
            'q"': {"type": "dir"}, 'q"/a b.': {"type": "file", "sha256": "", "exec": False}}, "deleted": []}))
        for name, text in (("stdout", ""), ("stderr", ""), ("exit_code", "0\n"), ("meta.json", "{}")):
            (d / "expected" / name).write_text(text)

    def run_tool(self, before, after, scratch):
        return subprocess.run([sys.executable, str(self.TOOL), str(before), str(after), str(scratch)],
                              capture_output=True, text=True)

    def test_an_encoded_copy_is_equal_and_a_changed_byte_is_not(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            self.make(tmp / "before", False)
            self.make(tmp / "after", True)
            r = self.run_tool(tmp / "before", tmp / "after", tmp / "s")
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn("cases 1, entries 15, differences 0", r.stdout)
            self.make(tmp / "changed", True, data=b"y")
            r = self.run_tool(tmp / "before", tmp / "changed", tmp / "s")
            self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
            self.assertIn("differences 1", r.stdout)


if __name__ == "__main__":
    unittest.main()
