"""`component_uses`: the cases that a changed adapter, defect entry, fixture or tool of a component
selects, and `tools/trace_uses.py`, which holds that rule against what the cases open."""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / "tools"))
import component_uses  # noqa: E402
import parity  # noqa: E402
import trace_uses  # noqa: E402
from test_components import Repository, git, write  # noqa: E402

ALPHA = "rust/parity/components/alpha/"


def case(*argv, note="", **spec):
    """The files of a case that runs `argv` on both sides."""
    return {"case.json": json.dumps({"kind": "cli", "note": note, "argv": {"python": list(argv)}, **spec}).encode()}


def function(python, *args):
    return {"case.json": json.dumps({"kind": "function", "function": {"python": python}, "args": args}).encode()}


def uses(helpers, cases, gone=()):
    return component_uses.Uses({path: text if isinstance(text, bytes) else text.encode()
                                for path, text in helpers.items()}, cases, gone)


class NamesTest(unittest.TestCase):
    """What a file names."""
    HELPERS = {"adapters/scenes_wrappers.py": "", "adapters/other.py": "", "fixtures/run.py": "", "fixtures/pack-1.2.tar.gz": b"\0\1",
               "fixtures/trees/old/deep/.hidden": "", "tools/gen_x_cases.py": ""}

    def named(self, source):
        return uses({**self.HELPERS, "adapters/it.py": source}, {}).named["adapters/it.py"]

    def test_every_way_to_name_a_module(self):
        for source in ("import scenes_wrappers", "import scenes_wrappers as s", "from scenes_wrappers import a as b",
                       "def f():\n    import scenes_wrappers.part as x", "x = __import__('scenes_wrappers')",
                       "import importlib\nx = importlib.import_module('scenes_wrappers')",
                       "import sys\nx = sys.modules['scenes_wrappers']",
                       "x = Path(__file__).with_name('scenes_wrappers.py')", "x = 'scenes' '_wrappers'",
                       "x = 'scenes_' + 'wrappers'", "x = '''import scenes_wrappers as s\ns.go()'''",
                       "x = f'{here}/adapters/scenes_wrappers.py'", "x = b'scenes_wrappers.py\\n'",
                       "x = f'{kind}_wrappers.py'", "x = kind + '_wrappers'", "x = '%s_wrappers' % kind",
                       "x = '{}_wrappers'.format(kind)", "x = 'exec python3 ${kind}_wrappers.py'",
                       "x = folder.glob('*_wrappers.py')", "x = f'scenes_{kind}'",
                       "x = 'scenes_wrappers.go'", "x = '{\"module\":\"scenes_wrappers\"}'", "x = 'python3 -m scenes_wrappers.part'"):
            with self.subTest(source=source):
                self.assertEqual(self.named(source), {"adapters/scenes_wrappers.py"})

    def test_every_way_to_name_another_file(self):
        for source, path in (("x = HERE / 'pack-1.2.tar.gz'", "fixtures/pack-1.2.tar.gz"),
                             ("x = f'pack-{version}.tar.gz'", "fixtures/pack-1.2.tar.gz"),
                             ("x = 'pack-' + version", "fixtures/pack-1.2.tar.gz"),
                             ("x = root / 'trees'", "fixtures/trees/old/deep/.hidden"),
                             ("x = 'cp -r trees/old .'", "fixtures/trees/old/deep/.hidden"),
                             ("x = root / '.hidden'", "fixtures/trees/old/deep/.hidden"),
                             ("x = 'fixtures/run.py.'", "fixtures/run.py"), ("x = dict(name='pack-1.2')", "fixtures/pack-1.2.tar.gz")):
            with self.subTest(source=source):
                self.assertEqual(self.named(source), {path})

    def test_what_names_nothing(self):
        for source in ("# scenes_wrappers", "'''scenes_wrappers'''", "def f():\n    'like scenes_wrappers.py'",
                       "x = 'my_scenes_wrappers'", "x = 'scenes_wrappers_2'", "x = f'{a}.py'", "x = f'{a}{b}'",
                       "x = folder.glob('*.py')", "x = folder.glob('*.tar.gz')", "import scenes", "x = f'{a}-{b}'"):
            with self.subTest(source=source):
                self.assertEqual(self.named(source), set())

    def test_a_name_made_up_where_it_is_run_may_be_any(self):
        everything = set(self.HELPERS)
        for source in ("import importlib\nimportlib.import_module(name + suffix)", "__import__(''.join(parts))",
                       "import runpy\nrunpy.run_path(str(folder / name))", "import runpy\nrunpy.run_module(f'{a}{b}')",
                       "exec(f'import {name}')", "eval('import ' + name)", "import sys\nsys.modules[a + b]",
                       "load = __import__", "from importlib import import_module as load",
                       "getattr(sys, 'modules')", "import builtins as b"):
            with self.subTest(source=source):
                self.assertEqual(self.named(source), everything)
        for source in ("__import__(plan['module'])", "import sys\nsys.modules[self.name]", "exec(text)",
                       "import re\nre.compile(f'a{b}')", "exec(compile(tree, 'x', 'exec'), space)"):
            with self.subTest(source=source):
                self.assertEqual(self.named(source), set())

    def test_an_archive_names_nothing_and_a_broken_module_is_refused(self):
        self.assertEqual(uses({**self.HELPERS, "fixtures/new.bin": b"\0 run.py other.py"}, {}).named["fixtures/new.bin"], set())
        for source in (b"def (", b"\xff\xfe", b"x = 1\0"):
            with self.subTest(source=source), self.assertRaises(component_uses.Unreadable):
                uses({"adapters/it.py": source}, {})
        for text in (b"{", b"[]", b"\xff"):
            with self.subTest(text=text), self.assertRaises(component_uses.Unreadable):
                uses({}, {"c": {"case.json": text}})


class UsesTest(unittest.TestCase):
    """From the files that a case names to all that it uses."""

    def setUp(self):
        self.uses = uses({
            "adapters/py_call.py": "import base", "adapters/base.py": "",
            # Looks like the helper of one family of cases; others import it under another name.
            "adapters/family_wrappers.py": "from base import x", "adapters/alias_wrappers.py": "import family_wrappers as scenes",
            "adapters/far_wrappers.py": "import alias_wrappers as near", "adapters/ring_a.py": "import ring_b",
            "adapters/ring_b.py": "import ring_a", "adapters/starts.py": "run([python, HERE / 'ring_a.py'])",
            "adapters/reads.py": "x = json.load(open(CASES / 'cli-family/input/scene.json'))",
            "adapters/loads.py": "__import__(plan['module'])", "fixtures/data.json": '{"module": "ring_b"}',
        }, {
            "cli-family": case("{PYTHON}", "{COMPONENT}/adapters/family_wrappers.py"),
            "cli-alias": case("sh", "-c", "exec python3 \"$1\"/alias_wrappers.py", "sh", "{COMPONENT}/adapters"),
            "fn-far": function("far_wrappers.run", {"x": 1}), "fn-other": function("base.run"),
            "cli-ring": case("{COMPONENT}/adapters/starts.py"), "cli-reads": case("{COMPONENT}/adapters/reads.py"),
            "cli-input": {**case("{COMPONENT}/adapters/loads.py"), "input/plan.json": b'{"module": "ring_a"}'},
            "cli-env": case("true", env={"WF_DATA": "{COMPONENT}/fixtures/data.json"}),
            "cli-note": case("true", note="like alias_wrappers.py and fixtures/data.json"),
            "cli-lines": case("sh", "-c", "a\nring_a.py\tb"),
        }, gone={"was-here"})

    def test_users(self):
        for path, want in (("adapters/family_wrappers.py", {"cli-family", "cli-alias", "fn-far"}),
                           ("adapters/alias_wrappers.py", {"cli-alias", "fn-far"}),
                           ("adapters/base.py", {"cli-family", "cli-alias", "fn-far", "fn-other"}),
                           ("adapters/py_call.py", {"fn-far", "fn-other"}), ("adapters/far_wrappers.py", {"fn-far"}),
                           ("adapters/ring_a.py", {"cli-ring", "cli-input", "cli-env", "cli-lines"}),
                           ("fixtures/data.json", {"cli-env"}), ("adapters/reads.py", {"cli-reads"})):
            with self.subTest(path=path):
                self.assertEqual(self.uses.users(path), want)

    def test_a_case_that_reads_the_files_of_another(self):
        self.assertEqual(self.uses.readers("cli-family"), {"cli-reads"})
        self.assertEqual(self.uses.readers("cli-reads"), set())
        found = uses({"adapters/a.py": ""}, {"one": case("cat", "{COMPONENT}/cases/gone/input/x")}, gone={"gone"})
        self.assertEqual(found.readers("gone"), {"one"})

    def select(self, path, base=b"old = 1\n", head=b"new = 1\n", shadowed=("oracle_module",)):
        return parity.helper_selection(path, base, head, self.uses, shadowed)[0]

    def test_the_safe_side(self):
        self.assertEqual(self.select("adapters/far_wrappers.py"), {"fn-far"})
        self.assertEqual(self.select("adapters/far_wrappers.py", base=None), {"fn-far"})
        self.assertIsNone(self.select("adapters/far_wrappers.py", head=None))
        self.assertIsNone(self.select("adapters/nobody.py"))
        self.assertIsNone(self.select("fixtures/nobody.json"))
        self.assertEqual(self.select("tools/nobody.py"), set())
        self.assertIsNone(self.select("tools/nobody.py", head=None))
        self.assertIsNone(self.select("adapters/json.py", base=None))
        self.assertIsNone(self.select("fixtures/oracle_module.py", base=None))
        self.assertIsNone(self.select("adapters/far_wrappers.py", base=b"\xff"))

    def test_a_module_that_takes_the_place_of_another(self):
        found = uses({"adapters/json.py": "", "fixtures/oracle_module.py": "", "tools/json.py": "", "fixtures/json.txt": ""},
                     {"one": case("json", "oracle_module"), "two": case("true")})
        for path, want in (("adapters/json.py", None), ("adapters/json/new.py", None), ("fixtures/oracle_module.py", None), ("tools/json.py", {"one"}),
                           ("fixtures/json.txt", {"one"})):
            with self.subTest(path=path):
                self.assertEqual(parity.helper_selection(path, None, b"", found, ("oracle_module",))[0], want)

    def test_an_append_leaves_out_only_the_cases_of_other_names(self):
        base = b"def run():\n    return 1\n"
        found = uses({"adapters/py_call.py": "", "adapters/m.py": "", "adapters/user.py": "import m"}, {
            "fn-a": function("m.run"), "fn-b": function("m.run"), "fn-new": function("m.fresh"),
            "fn-both": function("user.run"), "fn-twice": function("m.run", "user.py"), "cli": case("{COMPONENT}/adapters/m.py", "run")})
        def select(head):
            return parity.helper_selection("adapters/m.py", base, head, found, ())[0]
        self.assertEqual(select(base + b"\n\ndef fresh():\n    return 2\n"), {"fn-a", "fn-new", "fn-both", "fn-twice", "cli"})
        self.assertEqual(select(base + b"\nX = 1\n"), found.cases)
        self.assertEqual(select(base.replace(b"1", b"2")), found.cases)


class RepositoryTest(unittest.TestCase):
    """`parity.py changed` for a component, in a repository."""

    def setUp(self):
        self.enterContext(patch.dict(os.environ, {"PARITY_PYTHON_TREE": "oracle"}))
        self.repo = Repository(self.enterContext(tempfile.TemporaryDirectory()))
        self.repo.ensure("alpha")
        folder = self.repo.harness / "components/alpha"
        for path, text in {"adapters/family.py": "x = 1\n", "adapters/user.py": "import family as scenes\n",
                           "adapters/alone.py": "x = 1\n", "fixtures/data-1.json": "{}\n",
                           "tools/gen.py": "x = 1\n"}.items():
            write(folder / path, text)
        for cid, argv in (("c-family", "{COMPONENT}/adapters/family.py"), ("c-user", "{COMPONENT}/adapters/user.py"),
                          ("c-alone", "{COMPONENT}/adapters/alone.py"), ("c-data", "{COMPONENT}/fixtures/data-1.json"),
                          ("c-reads", "{COMPONENT}/cases/c-data/input/x")):
            self.repo.case(folder, cid, ["cat", argv], ["cat", argv])
        self.every = sorted(p.name for p in (folder / "cases").iterdir())
        self.base = self.repo.commit("helpers")

    def after(self, change):
        """What a change selects, which is then undone."""
        change(self.repo.root / ALPHA)
        head = self.repo.commit("change")
        found = self.repo.selected(self.base, "alpha")
        self.assertEqual(self.repo.selected(self.base, "workflow"), (False, []))
        git(self.repo.root, "revert", "--no-edit", head)
        self.assertEqual(self.repo.selected(self.base, "alpha"), (False, []))
        return found

    def test_the_rule(self):
        def text(path, new):
            return lambda folder: write(folder / path, new)
        def spec(**new):
            return lambda folder: write(folder / "component.json", json.dumps(
                {**json.loads((folder / "component.json").read_text()), **new}))
        everything = (True, self.every)
        for name, change, want in (
                ("an adapter that others import", text("adapters/family.py", "x = 2\n"), (False, ["c-family", "c-user"])),
                ("an adapter of one case", text("adapters/alone.py", "x = 2\n"), (False, ["c-alone"])),
                ("a fixture", text("fixtures/data-1.json", "[]\n"), (False, ["c-data"])),
                ("a case that another reads", text("cases/c-data/input/x", "new\n"), (False, ["c-data", "c-reads"])),
                ("that case deleted", lambda f: shutil.rmtree(f / "cases/c-data"), (False, ["c-reads"])),
                ("a tool that no case runs", text("tools/gen.py", "x = 2\n"), (False, [])),
                ("a defect entry", text("defects/base.toml", (self.repo.root / ALPHA / "defects/base.toml").read_text()
                                        + "# note\n[[defect]]\nid = \"X-2\"\ncases = [\"c-alone\"]\n"), (False, ["c-alone"])),
                ("a register that does not load", text("defects/base.toml", "x ="), everything),
                ("a deleted register file", lambda f: (f / "defects/base.toml").rename(f / "defects/new.toml"), everything),
                ("another file beside the register", text("defects/notes.txt", "x"), everything),
                ("the number of shards", spec(shards=2), (False, [])),
                ("the crates", spec(crates=["beta-crate"]), everything),
                ("the crates and the shards", spec(shards=2, crates=["beta-crate"]), everything),
                ("a renamed adapter", lambda f: (f / "adapters/alone.py").rename(f / "adapters/alone2.py"), everything),
                ("a deleted adapter", lambda f: (f / "adapters/alone.py").unlink(), everything),
                ("a deleted tool", lambda f: (f / "tools/gen.py").unlink(), everything),
                ("an adapter that nothing names", text("adapters/new.py", "x = 1\n"), everything),
                ("a fixture that nothing names", text("fixtures/new.json", "{}"), everything),
                ("an adapter that does not parse", text("adapters/alone.py", "def ("), everything),
                ("a link", lambda f: ((f / "fixtures/data-1.json").unlink(),
                                      (f / "fixtures/data-1.json").symlink_to("side.py")), everything),
                ("a file in the root of the cases", text("cases/shared.json", "{}"), everything),
                ("an unknown folder", text("scenes/new.py", "x = 1\n"), everything),
                ("the cost table", text("shard-costs.json", '{"c-user": 1}'), everything),
                ("the normalizers", text("normalizers.py", 'NORMALIZERS = {"build-id": r"build=[0-9]*"}\n'), everything)):
            with self.subTest(change=name):
                self.assertEqual(self.after(change), want)

    def test_a_changed_case_when_the_adapters_cannot_be_read(self):
        base = self.repo.change(ALPHA + "adapters/alone.py", "def (")
        self.repo.change(ALPHA + "cases/c-user/expected/stdout", "x")
        self.assertEqual(self.repo.selected(base, "alpha"), (True, self.every))

    def test_the_shared_module_is_an_input_of_every_component(self):
        self.repo.change("rust/parity/component_uses.py", (HERE / "component_uses.py").read_text() + "# x\n")
        self.assertEqual(self.repo.selected(self.base, "alpha"), (True, self.every))
        self.assertTrue(self.repo.selected(self.base, "workflow")[0])

    def test_a_helper_beside_a_file_for_every_case_changes_nothing_of_that(self):
        write(self.repo.root / ALPHA / "adapters/alone.py", "x = 2\n")
        write(self.repo.harness / "parity_ci.py", "# x\n")
        self.repo.commit("both")
        self.assertEqual(self.repo.selected(self.base, "alpha"), (True, self.every))


class TraceTest(unittest.TestCase):
    """The proof: what the cases open, against the rule."""
    FOLDER = "rust/parity/components/none/"

    def judge(self, files, status="PASS", **other):
        found = uses({"adapters/named.py": "", "adapters/listed.py": ""},
                     {"one": case("{COMPONENT}/adapters/named.py"), "two": case("true")})
        entry = {"status": status, "files": {"python": [], "rust": files}, **other}
        with patch.object(trace_uses.components, "known_at", return_value={"none", "else"}):
            return trace_uses.judge({"one": entry}, found, self.FOLDER)

    def test_a_file_that_does_not_select_its_case_is_a_fault(self):
        good = [self.FOLDER + p for p in ("adapters/named.py", "cases/one/input/x", "component.json", "cases/shared.py")]
        self.assertEqual(self.judge([*good, "rust/parity/parity.py"]), ([], {}))
        for path in ("cases/two/input/x", "README.md", "test_x.py", "defects/a.toml"):
            with self.subTest(path=path):
                faults, _ = self.judge([*good, self.FOLDER + path])
                self.assertEqual(faults, ["one: its rust side opened %s, which does not select it" % (self.FOLDER + path)])
        # Nothing names it, so the rule selects every case; once something does, only that something.
        self.assertEqual(self.judge([self.FOLDER + "adapters/listed.py"])[0], [])
        found = uses({"adapters/listed.py": ""}, {"one": case("true"), "two": case("{COMPONENT}/adapters/listed.py")})
        self.assertEqual(len(trace_uses.judge({"one": {"status": "PASS", "files": {"python": [], "rust": [
            self.FOLDER + "adapters/listed.py"]}}}, found, self.FOLDER)[0]), 1)

    def test_other_faults_and_files_outside(self):
        self.assertIn("another component", self.judge(["rust/parity/components/else/adapters/x.py"])[0][0])
        self.assertIn("another component", self.judge(["rust/parity/cases/x/case.json"])[0][0])
        self.assertIn("no complete run (FAIL): why", self.judge([], "FAIL", detail="why")[0][0])
        outside = "rust/crates/x/testdata/y"
        self.assertEqual(self.judge([outside]), ([], {outside: 1}))
        both = {"status": "PASS", "files": {"python": [outside], "rust": [outside]}}
        self.assertEqual(trace_uses.judge({"one": both}, uses({}, {"one": case("true")}), "f/"), ([], {outside: 1}))
        entry = {"status": "PASS", "files": {"python": []}}
        self.assertIn("a side is missing", trace_uses.judge({"one": entry}, uses({}, {"one": case("true")}), "f/")[0][0])

    def test_reading_a_trace(self):
        with tempfile.TemporaryDirectory() as top:
            repo = Path(top, "repo").resolve()
            write(repo / "a b\u00e9.py", "")
            (repo / "folder").mkdir()
            write(Path(top, "traces/t.1"), "\n".join((
                'openat(AT_FDCWD</x>, "a", O_RDONLY) = 3<%s/a b\\303\\251.py>' % repo,
                'openat(AT_FDCWD</x>, "p", O_RDONLY) = 3<%s/__pycache__/mod.cpython-314.pyc>' % repo,
                'openat(AT_FDCWD</x>, "d", O_DIRECTORY) = 3<%s/folder>' % repo,
                'open("t", O_RDONLY) = 4<%s/rust/target/debug/x>' % repo, 'open("u", O_RDONLY) = 4</etc/passwd>', "+++")))
            self.assertEqual(trace_uses.opened(Path(top, "traces"), repo), ["a b\u00e9.py", "mod.py"])

    def test_a_record_counts_for_the_same_tree_of_the_harness(self):
        with patch.dict(os.environ, {"PARITY_PYTHON_TREE": "oracle"}), tempfile.TemporaryDirectory() as top:
            repo = Repository(top)
            repo.ensure("alpha")
            shutil.copy(HERE / "tools/trace_uses.py", repo.harness / "tools/trace_uses.py")
            commit = repo.commit("tool")
            out, cases = Path(top) / "record.json", repo.harness / "components/alpha/cases"
            entry = {"status": "PASS", "files": {"python": [ALPHA + "fixtures/side.py"], "rust": []}}
            record = {"component": "alpha", "revision": commit, "cases": {"alpha-1": entry, "alpha-2": entry},
                      "tree": subprocess.check_output(["git", "-C", str(repo.root), "rev-parse", "HEAD:rust/parity"],
                                                      text=True).strip()}
            def compare(code, **changed):
                out.write_text(json.dumps({**record, **changed}))
                return repo.run("tools/trace_uses.py", "compare", cases, out, code=code)
            compare(0)
            repo.change("rust/crates/workflow/src/lib.rs", "// another commit, the same harness\n")
            self.assertIn("\n0 fault(s)", compare(0).stdout)
            self.assertIn("with the tree", compare(2, tree="0" * 40).stderr)
            self.assertIn("with the tree None", compare(2, tree=None).stderr)
            self.assertIn("records beta", compare(2, component="beta").stderr)
            repo.change("rust/parity/README.md", "even a note\n")
            self.assertIn("with the tree", compare(2).stderr)

    @unittest.skipUnless(shutil.which("strace"), "strace is not installed")
    def test_a_recorded_run_finds_a_listed_file(self):
        """A helper that is found by listing a folder is what the rule cannot see and the trace can."""
        with patch.dict(os.environ, {"PARITY_PYTHON_TREE": "oracle"}), tempfile.TemporaryDirectory() as top:
            repo = Repository(top)
            repo.ensure("alpha")
            folder = repo.harness / "components/alpha"
            shutil.copy(HERE / "tools/trace_uses.py", folder.parents[1] / "tools/trace_uses.py")
            write(folder / "adapters/named.py", "print(1)\n")
            write(folder / "adapters/hidden.py", "print(1)\n")
            named = "{COMPONENT}/adapters/named.py"
            repo.case(folder, "c-hidden", ["cat", "{COMPONENT}/adapters/hidden.py"], ["cat", "{COMPONENT}/adapters/hidden.py"])
            for cid in ("alpha-1", "alpha-2"):
                shutil.rmtree(folder / "cases" / cid)
            repo.case(folder, "c-named", ["cat", named], ["cat", named])
            (folder / "defects/base.toml").write_text("")
            probe = subprocess.run([*trace_uses.STRACE, "-o", str(Path(top) / "probe"), "--", "true"], capture_output=True)
            if probe.returncode:
                self.skipTest("strace may not trace here: %s" % probe.stderr.decode("utf-8", "replace")[:200])
            def proof(code):
                repo.commit("cases")
                out = Path(top) / "record.json"
                repo.run("tools/trace_uses.py", "record", folder / "cases", "--out", out, "--jobs", 2)
                self.assertEqual({entry["status"] for entry in json.loads(out.read_text())["cases"].values()}, {"PASS"})
                return repo.run("tools/trace_uses.py", "compare", folder / "cases", out, code=code).stdout
            self.assertIn("\n0 fault(s)", proof(0))
            lister = ["sh", "-c", 'cd "$1" && cat *en.py', "sh", "{COMPONENT}/adapters"]
            repo.case(folder, "c-named", lister, lister)
            faults = proof(1)
            self.assertIn("c-named: its rust side opened %sadapters/hidden.py, which does not select it" % ALPHA, faults)
            self.assertIn("\n2 fault(s)", faults)


if __name__ == "__main__":
    unittest.main()
