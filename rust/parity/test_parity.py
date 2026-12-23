import contextlib
import io
import json
import os
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import parity  # noqa: E402

PY = sys.executable

PROG = textwrap.dedent("""
    import os, sys
    print("hello", sys.argv[1:])
    sys.stderr.write("warn\\n")
    open("out.txt", "w").write("written\\n")
    os.remove("gone.txt")
    sys.exit(3)
""")
OTHER = PROG.replace('"hello"', '"HELLO"').replace("sys.exit(3)", "sys.exit(4)").replace("written", "WRITTEN")


def run(*argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = parity.main(list(argv))
    return code, out.getvalue() + err.getvalue()


class ParityTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.addCleanup(self._tmp.cleanup)
        self._defects = parity.DEFECTS_FILE
        self.addCleanup(setattr, parity, "DEFECTS_FILE", self._defects)
        (self.tmp / "py.py").write_text(PROG)
        (self.tmp / "rs_same.py").write_text(PROG)
        (self.tmp / "rs_diff.py").write_text(OTHER)

    def make(self, cid, rust="rs_same.py", extra=None):
        d = self.tmp / "cases" / cid
        (d / "input").mkdir(parents=True, exist_ok=True)
        (d / "input" / "gone.txt").write_text("x")
        argv = {"python": [PY, str(self.tmp / "py.py"), "a"],
                "rust": None if rust is None else [PY, str(self.tmp / rust), "a"]}
        spec = {"id": cid, "kind": "cli", "argv": argv, "cwd_tree": True}
        spec.update(extra or {})
        (d / "case.json").write_text(json.dumps(spec))
        return d

    def test_recording_requires_pinned_repo_scripts(self):
        scripts = self.tmp / "scripts"
        scripts.mkdir()
        (scripts / "local.py").write_text("local edit")
        digest = parity.oracle.scripts_digest(scripts, ignore_bytecode=True)
        env = {"PARITY_PYTHON_TREE": "repo", "GITHUB_ACTIONS": "false", "CI": "false"}
        for command in ("record", "record-rust"):
            with self.subTest(command=command), patch.dict(os.environ, env), \
                    patch.object(parity.oracle, "REPO", self.tmp), \
                    patch.object(parity.oracle, "load_pin") as pin, \
                    patch.object(parity, "discover", return_value=[]) as discover, \
                    patch.object(parity, "python_scripts"), \
                    patch.object(parity, "run_suite", return_value=0) as suite:
                pin.return_value.scripts_sha256 = "0" * 64
                code, out = run(command, "unused")
                self.assertNotEqual(code, 0)
                self.assertEqual(len(out.splitlines()), 1)
                self.assertIn(digest, out)
                self.assertIn("0" * 64, out)
                self.assertIn("recordings must come from the pinned oracle", out)
                discover.assert_not_called()
                suite.assert_not_called()
                pin.return_value.scripts_sha256 = digest
                self.assertEqual(run(command, "unused")[0], 0)
                suite.assert_called_once()
                suite.reset_mock()
                os.environ["PARITY_PYTHON_TREE"] = "oracle"
                with patch.object(parity.oracle, "scripts_digest", side_effect=AssertionError("unexpected digest")):
                    self.assertEqual(run(command, "unused")[0], 0)
                suite.assert_called_once()

    def test_record_writes_expected(self):
        d = self.make("c1")
        code, _ = run("record", str(d))
        self.assertEqual(code, 0)
        exp = d / "expected"
        self.assertEqual((exp / "stdout").read_text(), "hello ['a']\n")
        self.assertEqual((exp / "stderr").read_text(), "warn\n")
        self.assertEqual((exp / "exit_code").read_text(), "3\n")
        self.assertEqual((exp / "files" / "out.txt").read_text(), "written\n")
        man = json.loads((exp / "files.json").read_text())
        self.assertEqual(man["deleted"], ["gone.txt"])
        self.assertIn("out.txt", man["entries"])

    def test_check_identical_rust_passes(self):
        d = self.make("c1")
        run("record", str(d))
        code, out = run("check", str(d))
        self.assertEqual(code, 0, out)
        self.assertIn("PASS     c1", out)

    def test_check_different_rust_fails_with_report(self):
        d = self.make("c1", rust="rs_diff.py")
        run("record", str(d))
        code, out = run("check", str(d))
        self.assertEqual(code, 1)
        self.assertIn("FAIL     c1", out)
        self.assertIn("stdout differs: first difference at byte 0", out)
        self.assertIn("-hello ['a']", out)
        self.assertIn("+HELLO ['a']", out)
        self.assertIn("exit code differs: python-expected 3 vs rust 4", out)
        self.assertIn("files: out.txt content differs", out)
        self.assertNotIn("stderr differs", out)

    def test_both_compares_the_two_sides(self):
        ok = self.make("ok")
        bad = self.make("bad", rust="rs_diff.py")
        self.assertEqual(run("both", str(ok))[0], 0)
        code, out = run("both", str(bad))
        self.assertEqual(code, 1)
        self.assertIn("stdout differs", out)

    def test_rust_missing_is_skip_never_pass(self):
        for rust in (None, "no_such_binary.py"):
            d = self.make("c1", rust=rust)
            run("record", str(d))
            if rust:  # a configured binary that does not exist
                spec = json.loads((d / "case.json").read_text())
                spec["argv"]["rust"] = [str(self.tmp / "missing-bin")]
                (d / "case.json").write_text(json.dumps(spec))
            code, out = run("check", str(d))
            self.assertEqual(code, 0)
            self.assertIn("SKIP     c1: rust-missing", out)
            self.assertNotIn("PASS", out)

    def test_defect_case_names_the_defect(self):
        reg = self.tmp / "defects.toml"
        reg.write_text('[[defect]]\nid = "DEF-1"\ndescription = "d"\nlink = "l"\ncases = ["c1"]\n'
                       '[[defect]]\nid = "DEF-EX"\nexample = true\ncases = ["c2"]\n')
        parity.DEFECTS_FILE = reg
        d = self.make("c1", extra={"defect": "DEF-1"})
        run("record", str(d))
        code, out = run("check", str(d))
        self.assertEqual(code, 0, out)
        self.assertIn("PASS     c1: [defect DEF-1]", out)
        # a diverging Rust still fails and still names the defect
        d2 = self.make("c1", rust="rs_diff.py", extra={"defect": "DEF-1"})
        code, out = run("check", str(d2))
        self.assertEqual(code, 1)
        self.assertIn("[defect DEF-1]", out)
        # example, unknown and unlisted defects are refused
        for cid, did in (("c2", "DEF-EX"), ("c3", "DEF-NOPE"), ("c4", "DEF-1")):
            dd = self.make(cid, extra={"defect": did})
            code, out = run("record", str(dd))
            self.assertEqual(code, 2)
            self.assertIn("ERROR", out)

    def test_hermetic_environment(self):
        (self.tmp / "env.py").write_text(textwrap.dedent("""
            import os, json, sys
            keep = {k: v for k, v in os.environ.items() if k != "PATH"}
            keep["HOME_EMPTY"] = not os.listdir(os.environ["HOME"]) or os.listdir(os.environ["HOME"]) == ["empty-gitconfig"]
            keep["CWD_NOT_HOME"] = os.getcwd() != os.environ["HOME"]
            print(json.dumps(keep, sort_keys=True))
        """))
        import os
        os.environ["GIT_DIR"] = "/leak"
        os.environ["SECRET_TOKEN"] = "leak"
        self.addCleanup(os.environ.pop, "GIT_DIR", None)
        self.addCleanup(os.environ.pop, "SECRET_TOKEN", None)
        d = self.tmp / "cases" / "env"
        d.mkdir(parents=True)
        (d / "case.json").write_text(json.dumps(
            {"id": "env", "kind": "cli", "argv": {"python": [PY, str(self.tmp / "env.py")], "rust": None},
             "env": {"WF_X": "1"}, "normalize": [{"name": "tmp-paths", "where": "stdout:re:."}]}))
        code, out = run("record", str(d))
        self.assertEqual(code, 0, out)
        seen = json.loads((d / "expected" / "stdout").read_text())
        self.assertTrue(seen["HOME"].endswith("/home"))
        self.assertEqual(seen["TZ"], "UTC")
        self.assertEqual(seen["LC_ALL"], "C.UTF-8")
        self.assertEqual(seen["PYTHONHASHSEED"], "0")
        self.assertEqual(seen["GIT_CONFIG_NOSYSTEM"], "1")
        self.assertEqual(seen["WF_X"], "1")
        self.assertTrue(seen["HOME_EMPTY"] and seen["CWD_NOT_HOME"])
        self.assertNotIn("GIT_DIR", seen)
        self.assertNotIn("SECRET_TOKEN", seen)

    def test_env_allowlist(self):
        d = self.make("c1", extra={"env": {"LD_PRELOAD": "x"}})
        code, out = run("record", str(d))
        self.assertEqual(code, 2)
        self.assertIn("not allowlisted", out)

    def test_nondeterministic_python_refused(self):
        (self.tmp / "py.py").write_text("import os; print(os.getpid())")
        d = self.make("c1")
        code, out = run("record", str(d))
        self.assertEqual(code, 1)
        self.assertIn("not deterministic", out)
        self.assertFalse((d / "expected").exists())

    def test_function_case_round_trip(self):
        shim = self.tmp / "shim.py"
        shim.write_text(textwrap.dedent("""
            import json, sys
            sys.path.insert(0, %r)
            import py_call
            sys.stdin = open(0)
            body = json.loads(sys.stdin.read())
            assert body["op"] == "state.serialize"
            import io
            sys.stdin = io.StringIO(json.dumps({"args": body["args"]}))
            sys.exit(py_call.main(["--path", %r, "workflow_state._serialize_state"]))
        """) % (str(parity.HERE / "adapters"), str(parity.python_scripts())))
        d = self.tmp / "cases" / "f1"
        d.mkdir(parents=True)
        (d / "case.json").write_text(json.dumps({
            "id": "f1", "kind": "function",
            "function": {"python": "workflow_state._serialize_state", "rust_op": "state.serialize",
                         "rust_shim": [PY, str(shim)]},
            "args": [{"b": "→", "a": [1]}]}))
        self.assertEqual(run("record", str(d))[0], 0)
        self.assertEqual((d / "expected" / "stdout").read_bytes(),
                         b'#bytes\n{\n  "b": "\xe2\x86\x92",\n  "a": [\n    1\n  ]\n}\n')
        code, out = run("check", str(d))
        self.assertEqual(code, 0, out)

    def test_record_refuses_a_function_case_without_a_result(self):
        d = self.tmp / "cases" / "f1"
        d.mkdir(parents=True)
        (d / "case.json").write_text(json.dumps({
            "id": "f1", "kind": "function",
            "function": {"python": "workflow_state.no_such_function", "rust_op": "x", "rust_shim": None}}))
        code, out = run("record", str(d))
        self.assertEqual(code, 1, out)
        self.assertIn("exit 2, no frame on stdout", out)
        self.assertIn("no_such_function", out)
        self.assertFalse((d / "expected").exists())
        case = parity.Case(d)
        for exit_code, stdout, refused in (
                (0, b"#json\n1", False), (0, b"#str\n", False), (0, b"#bytes\n\xff", False),
                (0, b"#exception\nE: m", False), (0, b"#refusal\n{}", False), (1, b"#json\n1", True), (0, b"", True),
                (0, b"#json", True), (0, b"#jsonx\n1", True), (0, b"noise\n#json\n1", True)):
            with self.subTest(exit_code=exit_code, stdout=stdout):
                result = {"exit_code": exit_code, "stdout": stdout, "stderr": b""}
                self.assertEqual(parity.frame_problem(case, result) is not None, refused)

    def test_adapter_frames(self):
        sys.path.insert(0, str(parity.HERE / "adapters"))
        import subprocess
        def call(dotted, body):
            return subprocess.run([PY, str(parity.HERE / "adapters" / "py_call.py"), dotted],
                                  input=json.dumps(body).encode(), capture_output=True)
        self.assertEqual(call("json.dumps", {"args": [{"a": 1}]}).stdout, b'#str\n{"a": 1}')
        self.assertEqual(call("os.path.split", {"args": ["a/b"]}).stdout, b'#json\n["a","b"]')
        refused = call("wrappers.s2ab.fp_after_mkdir", {})
        self.assertEqual(refused.returncode, 2)
        self.assertIn(b"through parity_wrappers", refused.stderr)
        r = call("json.loads", {"args": ["{"]}).stdout
        self.assertTrue(r.startswith(b"#exception\nJSONDecodeError: "))


if __name__ == "__main__":
    unittest.main()
