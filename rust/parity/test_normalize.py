"""Self-tests for the D-005 normalizers (imported by test_parity.py)."""
import contextlib
import io
import json
import shutil
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import parity  # noqa: E402

PY = sys.executable


def run(*argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = parity.main(list(argv))
    return code, out.getvalue() + err.getvalue()

SCRIPT = textwrap.dedent("""
    import json, os, sys, time, uuid
    mode = sys.argv[1]
    live = mode in ("live", "undeclared")
    pid = os.getpid() if live else 111
    doc = {
        "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + os.getpid())) if live else "2000-01-01T00:00:00Z",
        "id": uuid.uuid4().hex if live else "f" * 32,
        "pid": pid,
        "root": os.getcwd() + "/x",
        "repo": "REPO/scripts",
        "elsewhere": "a" * 32 if mode != "alt" else "b" * 32,
        "items": [{"n": 1}],
    }
    doc["repo"] = os.environ["PARITY_REPO"] + "/scripts"
    if mode == "undeclared":
        doc["extra"] = uuid.uuid4().hex
    print(json.dumps(doc, indent=1))
    state = {"items": [{"at": doc["at"]}, {"at": doc["at"]}]}
    open("state.json", "w").write(json.dumps(state))
    sys.stderr.write("Traceback (most recent call last):\\n  File x\\nValueError: boom %d\\n" % pid)
""")

USES = [
    {"name": "utc-now", "where": "stdout:$.at"},
    {"name": "uuid-hex", "where": "stdout:$.id"},
    {"name": "pid", "where": "stdout:$.pid"},
    {"name": "tmp-paths", "where": "stdout:$.root"},
    {"name": "abs-repo-root", "where": "stdout:$.repo"},
    {"name": "utc-now", "where": "file:state.json:$.items.*.at"},
    {"name": "pid", "where": "stderr:re:^ValueError"},
]


class NormalizeTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.addCleanup(self._tmp.cleanup)
        (self.tmp / "p.py").write_text(SCRIPT)

    def make(self, cid, uses, py="live", rs="live"):
        d = self.tmp / "cases" / cid
        d.mkdir(parents=True)
        env = {"PARITY_REPO": str(parity.REPO)}
        cmd = lambda mode: [PY, str(self.tmp / "p.py"), mode]  # noqa: E731
        (d / "case.json").write_text(json.dumps({
            "id": cid, "kind": "cli", "normalize": uses, "env": env,
            "argv": {"python": cmd(py), "rust": cmd(rs)}}))
        return d

    def test_replaced_at_declared_locations_and_counted(self):
        d = self.make("n1", USES)
        code, out = run("record", str(d))
        self.assertEqual(code, 0, out)
        raw = (d / "expected" / "stdout").read_text()  # stored raw
        self.assertIn(str(parity.REPO), raw)
        self.assertNotIn("<", raw)
        code, out = run("check", str(d))
        self.assertEqual(code, 0, out)
        for use in ("utc-now=3", "uuid-hex=1", "pid=2", "tmp-paths=1", "abs-repo-root=1"):
            self.assertIn(use, out)
        self.assertIn("normalizer uses:", out)

    def test_matching_value_elsewhere_is_not_replaced(self):
        d = self.make("n2", USES, py="fixed", rs="alt")  # $.elsewhere is 32 hex but undeclared
        self.assertEqual(run("record", str(d))[0], 0)
        code, out = run("check", str(d))
        self.assertEqual(code, 1)
        self.assertIn("stdout differs", out)
        self.assertIn('+ "elsewhere": "bbbb', out)

    def test_stale_declaration_fails(self):
        d = self.make("n3", USES)
        self.assertEqual(run("record", str(d))[0], 0)
        spec = json.loads((d / "case.json").read_text())
        spec["normalize"].append({"name": "uuid-hex", "where": "stdout:$.items.*.n"})  # an int, not hex
        (d / "case.json").write_text(json.dumps(spec))
        code, out = run("check", str(d))
        self.assertEqual(code, 1)
        self.assertIn("stale normalizer: uuid-hex at stdout:$.items.*.n", out)
        # and a stale declaration is refused at record time
        code, out = run("record", str(d))
        self.assertEqual(code, 1)
        self.assertIn("stale normalizer", out)

    def test_undeclared_nondeterminism_refused_at_record(self):
        d = self.make("n4", USES, py="undeclared")
        code, out = run("record", str(d))
        self.assertEqual(code, 1)
        self.assertIn("not deterministic outside the declared normalizer locations", out)
        self.assertIn("extra", out)
        self.assertFalse((d / "expected").exists())

    def test_closed_set_and_where_validation(self):
        for use in ({"name": "wall-clock", "where": "stdout:$.at"}, "utc-now",
                    {"name": "pid", "where": "everything"}, {"name": "pid", "where": "stdout"}):
            d = self.make("bad", [use])
            code, out = run("record", str(d))
            self.assertEqual(code, 2, (use, out))
            shutil.rmtree(d)


EXC = textwrap.dedent("""
    import sys
    mode = sys.argv[1]
    print("changed" if mode == "stdout" else "out")
    tail = {"py": "ValueError: bad x", "wording": "ValueError: totally different", "other": "KeyError: 'k'"}.get(mode, "ValueError: bad x")
    sys.stderr.write("Traceback (most recent call last):\\n  File x\\n" + tail + "\\n" if mode == "py" else tail + "\\n")
    sys.exit(2 if mode == "exit" else 1)
""")


class RuntimeExceptionTest(unittest.TestCase):
    USE = [{"name": "py-runtime-exception", "where": "stderr"}]

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.addCleanup(self._tmp.cleanup)
        (self.tmp / "e.py").write_text(EXC)

    def make(self, cid, rs, use=True, extra=None):
        d = self.tmp / "cases" / cid
        d.mkdir(parents=True)
        spec = {"id": cid, "kind": "cli", "normalize": self.USE if use else [],
                "argv": {"python": [PY, str(self.tmp / "e.py"), "py"], "rust": [PY, str(self.tmp / "e.py"), rs]}}
        spec.update(extra or {})
        (d / "case.json").write_text(json.dumps(spec))
        return d

    def test_needs_defect_or_note(self):
        d = self.make("x1", "wording")
        code, out = run("record", str(d))
        self.assertEqual(code, 2)
        self.assertIn("needs a defect id or runtime_exception_note", out)

    def test_same_class_different_wording_passes(self):
        d = self.make("x2", "wording", extra={"runtime_exception_note": "Rust words it differently"})
        self.assertEqual(run("record", str(d))[0], 0)
        code, out = run("check", str(d))
        self.assertEqual(code, 0, out)
        self.assertIn("py-runtime-exception=1", out)

    def test_different_class_fails(self):
        d = self.make("x3", "other", extra={"runtime_exception_note": "n"})
        run("record", str(d))
        code, out = run("check", str(d))
        self.assertEqual(code, 1)
        self.assertIn("exception category differs", out)

    def test_stdout_or_exit_difference_fails(self):
        for rs, text in (("stdout", "stdout differs"), ("exit", "exit code differs")):
            d = self.make("x4" + rs, rs, extra={"runtime_exception_note": "n"})
            run("record", str(d))
            code, out = run("check", str(d))
            self.assertEqual(code, 1)
            self.assertIn("requires identical stdout and exit code", out)
            self.assertIn(text, out)

    def test_without_declaration_wording_difference_fails(self):
        d = self.make("x5", "wording", use=False)
        run("record", str(d))
        code, out = run("check", str(d))
        self.assertEqual(code, 1)
        self.assertIn("stderr differs", out)


if __name__ == "__main__":
    unittest.main()
