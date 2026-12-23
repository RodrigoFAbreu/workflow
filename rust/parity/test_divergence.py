"""Self-tests for the D-009 divergence kind (expected-rust/)."""
import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import parity  # noqa: E402

PY = sys.executable
REG = '''
[[defect]]
id = "DIV-1"
kind = "divergence"
description = "Rust refuses x (D-007)."
link = ""
cases = ["c1", "c2", "c3"]

[[defect]]
id = "DEF-R"
description = "reproduce by default"
link = ""
cases = ["r1"]
'''


def run(*argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = parity.main(list(argv))
    return code, out.getvalue() + err.getvalue()


class DivergenceTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.addCleanup(self._tmp.cleanup)
        self.addCleanup(setattr, parity, "DEFECTS_FILE", parity.DEFECTS_FILE)
        self.reg = self.tmp / "defects.toml"
        self.reg.write_text(REG)
        parity.DEFECTS_FILE = self.reg
        for name, text in (("py.py", "print('py')"), ("rs_same.py", "print('py')"),
                           ("rs_div.py", "print('rust')"), ("rs_div2.py", "print('rust2')"),
                           ("rs_pid.py", "import os; print('pid', os.getpid())")):
            (self.tmp / name).write_text(text)

    def make(self, cid, rust="rs_div.py", defect="DIV-1", extra=None):
        d = self.tmp / "cases" / cid
        d.mkdir(parents=True, exist_ok=True)
        spec = {"id": cid, "kind": "cli",
                "argv": {"python": [PY, str(self.tmp / "py.py")],
                         "rust": None if rust is None else [PY, str(self.tmp / rust)]}}
        if defect:
            spec["defect"] = defect
        spec.update(extra or {})
        (d / "case.json").write_text(json.dumps(spec))
        return d

    def test_register_rules(self):
        self.reg.write_text(REG.replace("(D-007)", "(see notes)"))
        d = self.make("c1")
        code, out = run("record", str(d))
        self.assertEqual(code, 2)
        self.assertIn("must cite a decision id", out)
        self.reg.write_text(REG.replace('kind = "divergence"', 'kind = "weird"'))
        self.assertEqual(run("record", str(d))[0], 2)

    def test_record_rust_and_diverged(self):
        d = self.make("c1")
        self.assertEqual(run("record", str(d))[0], 0)
        code, out = run("record-rust", str(d))
        self.assertEqual(code, 0, out)
        self.assertIn("-py", out)
        self.assertIn("+rust", out)
        self.assertEqual((d / "expected-rust" / "stdout").read_text(), "rust\n")
        self.assertEqual((d / "expected" / "stdout").read_text(), "py\n")
        for cmd in ("check", "both"):
            code, out = run(cmd, str(d))
            self.assertEqual(code, 0, out)
            self.assertIn("DIVERGED c1", out)
            self.assertIn("DIV-1", out)
            self.assertIn("diverged: 1 case(s)", out)
            self.assertNotIn("PASS", out)

    def test_rust_drift_from_expected_rust_fails(self):
        d = self.make("c1")
        run("record", str(d))
        run("record-rust", str(d))
        spec = json.loads((d / "case.json").read_text())
        spec["argv"]["rust"] = [PY, str(self.tmp / "rs_div2.py")]
        (d / "case.json").write_text(json.dumps(spec))
        code, out = run("check", str(d))
        self.assertEqual(code, 1)
        self.assertIn("rust side does not match expected-rust/", out)
        self.assertNotIn("python side no longer", out)

    def test_python_drift_from_expected_fails(self):
        d = self.make("c1")
        run("record", str(d))
        run("record-rust", str(d))
        (self.tmp / "py.py").write_text("print('changed')")
        code, out = run("check", str(d))
        self.assertEqual(code, 1)
        self.assertIn("python side no longer matches expected/", out)

    def test_record_rust_refusals(self):
        d = self.make("c1", rust="rs_same.py")
        run("record", str(d))
        code, out = run("record-rust", str(d))
        self.assertEqual(code, 1)
        self.assertIn("not a divergence", out)
        self.assertFalse((d / "expected-rust").exists())
        r = self.make("r1", rust="rs_same.py", defect="DEF-R")
        run("record", str(r))
        code, out = run("record-rust", str(r))
        self.assertEqual(code, 1)
        self.assertIn("only for divergence cases", out)
        p = self.make("p1", defect=None)
        run("record", str(p))
        self.assertEqual(run("record-rust", str(p))[0], 1)

    def test_record_rust_refuses_a_shim_without_a_frame(self):
        d = self.make("c1", extra={"kind": "function", "argv": None, "args": [{"a": 1}], "function": {
            "python": "json.dumps", "rust_op": "x", "rust_shim": [PY, str(self.tmp / "rs_div.py")]}})
        self.assertEqual(run("record", str(d))[0], 0)
        code, out = run("record-rust", str(d))
        self.assertEqual(code, 1, out)
        self.assertIn("exit 0, no frame on stdout", out)
        self.assertFalse((d / "expected-rust").exists())

    def test_missing_expected_rust(self):
        d = self.make("c1", rust=None)
        run("record", str(d))
        code, out = run("check", str(d))
        self.assertEqual(code, 0)
        self.assertIn("SKIP     c1: rust-missing", out)
        self.assertNotIn("DIVERGED", out)
        # a missing Rust binary configured but absent is also a SKIP
        spec = json.loads((d / "case.json").read_text())
        spec["argv"]["rust"] = [str(self.tmp / "no-such-bin")]
        (d / "case.json").write_text(json.dumps(spec))
        self.assertIn("SKIP", run("check", str(d))[1])
        # once Rust exists, a missing expected-rust/ is an ERROR
        spec["argv"]["rust"] = [PY, str(self.tmp / "rs_div.py")]
        (d / "case.json").write_text(json.dumps(spec))
        for cmd in ("check", "both"):
            code, out = run(cmd, str(d))
            self.assertEqual(code, 1)
            self.assertIn("ERROR    c1: divergence case has no expected-rust/", out)

    def test_id_kind_mismatches_refused(self):
        # expected-rust/ in a reproduce case, and in a plain case
        for cid, defect in (("r1", "DEF-R"), ("p1", None)):
            d = self.make(cid, rust="rs_same.py", defect=defect)
            (d / "expected-rust").mkdir()
            code, out = run("record", str(d))
            self.assertEqual(code, 2, out)
            self.assertIn("does not name a divergence id", out)
        # unknown id
        d = self.make("u1", defect="DIV-NOPE")
        code, out = run("record", str(d))
        self.assertEqual(code, 2)
        self.assertIn("not in the defect register", out)

    def test_normalizers_apply_to_expected_rust(self):
        uses = [{"name": "pid", "where": "stdout:re:^pid"}]
        d = self.make("c1", rust="rs_pid.py", extra={"normalize": uses})
        self.assertEqual(run("record", str(d))[0], 1)  # python prints no pid: stale declaration
        uses = [{"name": "pid", "where": "stdout:re:."}]
        (self.tmp / "py.py").write_text("import os; print('pid', os.getpid())")
        d = self.make("c1", rust="rs_pid.py", extra={"normalize": uses})
        (self.tmp / "rs_pid.py").write_text("import os; print('pid', os.getpid(), 'rust')")
        self.assertEqual(run("record", str(d))[0], 0)
        code, out = run("record-rust", str(d))
        self.assertEqual(code, 0, out)
        self.assertIn("pid", (d / "expected-rust" / "stdout").read_text())  # stored raw
        code, out = run("check", str(d))
        self.assertEqual(code, 0, out)
        self.assertIn("DIVERGED", out)
        self.assertIn("pid=", out)


if __name__ == "__main__":
    unittest.main()
