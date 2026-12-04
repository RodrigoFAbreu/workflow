"""Self-tests for the case.json `chmod` map."""
import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import parity  # noqa: E402

PY = sys.executable
READER = '''
import os, sys
try:
    open("locked.txt").read()
    print("read ok")
except PermissionError as e:
    print("PermissionError", e.errno)
try:
    print(sorted(os.listdir("lockdir")))
except PermissionError:
    print("PermissionError dir")
open("made.txt", "w").write("x")
'''
NOT_ROOT = unittest.skipIf(os.geteuid() == 0, "running as root bypasses permissions")


def run(*argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = parity.main(list(argv))
    return code, out.getvalue() + err.getvalue()


class ChmodTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.addCleanup(self._tmp.cleanup)
        (self.tmp / "r.py").write_text(READER)

    def make(self, cid="c1", chmod=None, rust=True):
        d = self.tmp / "cases" / cid
        (d / "input" / "lockdir").mkdir(parents=True, exist_ok=True)
        (d / "input" / "locked.txt").write_text("secret")
        (d / "input" / "lockdir" / "inner.txt").write_text("inner")
        (d / "input" / "open.txt").write_text("open")
        cmd = [PY, str(self.tmp / "r.py")]
        (d / "case.json").write_text(json.dumps({
            "id": cid, "kind": "cli", "cwd_tree": True,
            "chmod": {"locked.txt": "0o000", "lockdir": "0o000"} if chmod is None else chmod,
            "argv": {"python": cmd, "rust": cmd if rust else None}}))
        return d

    @NOT_ROOT
    def test_mode_applied_and_snapshot_is_deterministic(self):
        d = self.make()
        code, out = run("record", str(d))
        self.assertEqual(code, 0, out)
        self.assertEqual((d / "expected" / "stdout").read_text(), "PermissionError 13\nPermissionError dir\n")
        man = json.loads((d / "expected" / "files.json").read_text())["entries"]
        self.assertEqual(man["locked.txt"], {"type": "file", "mode": "0o0", "unreadable": True})
        self.assertEqual(man["lockdir"], {"type": "dir", "mode": "0o0", "unreadable": True})
        self.assertNotIn("lockdir/inner.txt", man)  # not descended into
        self.assertEqual(json.loads((d / "expected" / "files.json").read_text())["deleted"], [])
        self.assertFalse((d / "expected" / "files" / "locked.txt").exists())
        self.assertIn("made.txt", man)
        self.assertIn("open.txt", man)
        code, out = run("check", str(d))
        self.assertEqual(code, 0, out)
        self.assertIn("PASS     c1", out)

    @NOT_ROOT
    def test_permission_difference_fails(self):
        d = self.make()
        run("record", str(d))
        spec = json.loads((d / "case.json").read_text())
        spec["chmod"]["locked.txt"] = "0o200"  # still unreadable, different mode
        spec["argv"]["rust"] = spec["argv"]["python"]
        (d / "case.json").write_text(json.dumps(spec))
        code, out = run("check", str(d))
        self.assertEqual(code, 1)
        self.assertIn("files: locked.txt permissions differ: unreadable mode 0o0 vs unreadable mode 0o200", out)

    @NOT_ROOT
    def test_teardown_cleans_up(self):
        d = self.make()
        before = {p for p in Path(tempfile.gettempdir()).glob("parity-*")}
        run("record", str(d))
        run("check", str(d))
        self.assertEqual({p for p in Path(tempfile.gettempdir()).glob("parity-*")} - before, set())

    def test_restore_permissions(self):
        root = self.tmp / "tree"
        (root / "a" / "b").mkdir(parents=True)
        (root / "a" / "b" / "f").write_text("x")
        os.chmod(root / "a" / "b" / "f", 0)
        os.chmod(root / "a" / "b", 0)
        os.chmod(root / "a", 0)
        parity.restore_permissions(root)
        self.assertEqual(oct((root / "a" / "b" / "f").stat().st_mode & 0o777), "0o600")
        self.assertEqual(oct((root / "a" / "b").stat().st_mode & 0o777), "0o700")

    def test_path_escapes_refused(self):
        for path in ("../x", "/etc/passwd", "a/../../x"):
            d = self.make(chmod={path: "0o000"})
            code, out = run("record", str(d))
            self.assertEqual(code, 2, (path, out))
            self.assertIn("must be relative and stay inside the cwd", out)
        d = self.make(chmod={"locked.txt": "rw"})
        self.assertEqual(run("record", str(d))[0], 2)

    def test_symlink_escape_and_missing_path_refused(self):
        d = self.make(chmod={"link": "0o000"})
        os.symlink("/etc", d / "input" / "link")
        code, out = run("record", str(d))
        self.assertEqual(code, 1)
        self.assertIn("resolves outside the cwd", out)
        d = self.make(chmod={"nope": "0o000"})
        code, out = run("record", str(d))
        self.assertEqual(code, 1)
        self.assertIn("does not exist", out)

    def test_root_skips(self):
        d = self.make()
        with mock.patch.object(parity.os, "geteuid", return_value=0):
            for cmd in ("record", "check", "both"):
                code, out = run(cmd, str(d))
                self.assertEqual(code, 0, out)
                self.assertIn("SKIP     c1: root-bypasses-permissions", out)
                self.assertNotIn("PASS", out)
        self.assertFalse((d / "expected").exists())

    def test_case_without_chmod_unaffected_by_root(self):
        d = self.make(chmod={})
        with mock.patch.object(parity.os, "geteuid", return_value=0):
            self.assertNotIn("root-bypasses", run("record", str(d))[1])


if __name__ == "__main__":
    unittest.main()
