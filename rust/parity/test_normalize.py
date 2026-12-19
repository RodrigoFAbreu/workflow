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


class EnvironmentNormalizerTest(unittest.TestCase):
    """py-stdlib-path and git-binary-payload (D-016): a recording made on one
    machine must pass on another."""

    @staticmethod
    def norm(name, text, where="stdout:re:."):
        case = mock_case([{"name": name, "where": where}])
        res = {"stdout": text.encode("latin-1"), "stderr": b"", "files": {}, "repo": "/r"}
        out, counts = parity.normalize(case, res, "/root")
        return out["stdout"].decode("latin-1"), counts

    def test_stdlib_path_recorded_elsewhere_matches(self):
        rec = '  File "/usr/lib/python3.14/unittest/loader.py", line 137, in loadTestsFromName\n    module = __import__(module_name)\n'
        ci = '  File "/opt/hostedtoolcache/Python/3.14.10/x64/lib/python3.14/unittest/loader.py", line 137, in loadTestsFromName\n    module = __import__(module_name)\n'
        a, ca = self.norm("py-stdlib-path", rec)
        b, cb = self.norm("py-stdlib-path", ci)
        self.assertEqual(a, b)
        self.assertEqual((ca, cb), ([1], [1]))
        self.assertIn('"<stdlib>/unittest/loader.py", line 137', a)

    def test_stdlib_path_in_json_escaped_text(self):
        a, _ = self.norm("py-stdlib-path", r'[false,"Traceback:\n  File \"/usr/lib/python3.14/x.py\", line 1"]')
        self.assertIn(r'File \"<stdlib>/x.py\", line 1', a)

    def test_stdlib_path_stays_narrow(self):
        # the file name, the line number and the source line still differ
        base = '  File "/usr/lib/python3.14/a.py", line 1, in f\n    x = 1\n'
        for other in (base.replace("a.py", "b.py"), base.replace("line 1", "line 2"), base.replace("x = 1", "x = 2")):
            self.assertNotEqual(self.norm("py-stdlib-path", base)[0], self.norm("py-stdlib-path", other)[0])
        text, counts = self.norm("py-stdlib-path", "/home/u/project/lib/other.py\n")
        self.assertEqual((text, counts), ("/home/u/project/lib/other.py\n", [0]))

    def test_binary_payload_other_zlib(self):
        import base64
        import zlib
        data = bytes(range(256))
        head = "diff --git a/b b/b\nindex 1..2 100644\nGIT binary patch\nliteral 256\n"

        def hunk(comp):  # git's base85 payload lines, 52 bytes per line
            lines = []
            for i in range(0, len(comp), 52):
                chunk = comp[i:i + 52]
                lines.append(chr(ord("A") + len(chunk) - 1) + base64.b85encode(chunk).decode())
            return head + "\n".join(lines) + "\n\n"
        stock = zlib.compress(data, 9)
        other = zlib.compress(data, 1)  # a different compressor setting stands for zlib-ng
        self.assertNotEqual(stock, other)
        a, ca = self.norm("git-binary-payload", hunk(stock))
        b, cb = self.norm("git-binary-payload", hunk(other))
        self.assertEqual(a, b)
        self.assertEqual(a, head + "<zlib-payload>\n\n")
        self.assertTrue(ca[0] >= 1 and cb[0] >= 1)

    def test_binary_payload_header_and_text_stay_compared(self):
        t = "GIT binary patch\nliteral 256\nzcmZ\n\nzcmZ is plain text\n"
        out, _ = self.norm("git-binary-payload", t)
        self.assertEqual(out, "GIT binary patch\nliteral 256\n<zlib-payload>\n\nzcmZ is plain text\n")
        self.assertNotEqual(self.norm("git-binary-payload", t.replace("256", "257"))[0], out)

    def test_host_mkdir_error_masks_only_the_host_wording(self):
        # D-025: GNU coreutils and the ubuntu-26.04 runner's mkdir word the same failure differently
        where = "stdout:re:^mkdir: "
        gnu = "mkdir: cannot create directory \u2018.ai-review/current/files\u2019: File exists\n".encode().decode("latin-1")
        other = "mkdir: Already exists\n"
        a, ca = self.norm("host-mkdir-error", gnu, where)
        b, cb = self.norm("host-mkdir-error", other, where)
        self.assertEqual((a, ca), ("mkdir: <host-mkdir-error>\n", [1]))
        self.assertEqual((b, cb), (a, [1]))
        # the prefix, other tools and other lines stay compared
        self.assertEqual(self.norm("host-mkdir-error", "rm: Already exists\n", where), ("rm: Already exists\n", [0]))
        self.assertNotEqual(self.norm("host-mkdir-error", "x\n" + other, where)[0], a)
        # a masked line stays a line, so a side with a missing or extra mkdir line still differs
        two, n = self.norm("host-mkdir-error", other + other, where)
        self.assertEqual(n, [2])
        self.assertNotEqual(two, a)

    def test_host_mkdir_error_is_line_only(self):
        with self.assertRaises(parity.HarnessError):
            parity.parse_use("c", {"name": "host-mkdir-error", "where": "stdout:$.x"})

    def test_workflow_release_only_at_the_envelope_key(self):
        use = {"name": "workflow-release", "where": "stdout:$.workflow_release"}
        a, ca = self.norm("workflow-release", '{"ok": true, "result": {"workflow_release": "2.29.20"}, "workflow_release": "2.29.20"}',
                          use["where"])
        b, cb = self.norm("workflow-release", '{"ok": true, "result": {"workflow_release": "2.29.20"}, "workflow_release": "2.30.0"}',
                          use["where"])
        self.assertEqual(a, b)
        self.assertEqual((ca, cb), ([1], [1]))
        self.assertEqual(a, '{"ok": true, "result": {"workflow_release": "2.29.20"}, "workflow_release": "<workflow-release>"}')
        # the same value elsewhere stays compared
        c, _ = self.norm("workflow-release", '{"result": {"workflow_release": "2.30.0"}, "workflow_release": "2.30.0"}',
                         use["where"])
        self.assertNotEqual(a, c)
        # a value that is not a release is left alone (stale)
        _, cd = self.norm("workflow-release", '{"workflow_release": "x"}', use["where"])
        self.assertEqual(cd, [0])
        for where in ("stdout:re:.", "stderr:re:.", "file:a:$.workflow_release", "stdout:$.other",
                      "stdout:$.result.other", "stdout:$.result.workflow_release.x",
                      "stdout:$.workflow_release.x", "stdout:$.result", "stdout:$", "stdout:$.*",
                      "stdout:$.result.*", "stdout:$.results.workflow_release",
                      "file:a:$.result.workflow_release"):
            with self.assertRaises(parity.HarnessError):
                parity.parse_use("t", {"name": "workflow-release", "where": where})

    def test_workflow_release_at_the_result_key(self):
        where = "stdout:$.result.workflow_release"
        parity.parse_use("t", {"name": "workflow-release", "where": where})
        a, ca = self.norm("workflow-release", '{"ok": true, "result": {"workflow_release": "2.29.20"}, "workflow_release": "2.29.20"}', where)
        b, cb = self.norm("workflow-release", '{"ok": true, "result": {"workflow_release": "2.30.0"}, "workflow_release": "2.29.20"}', where)
        self.assertEqual(a, b)
        self.assertEqual((ca, cb), ([1], [1]))
        self.assertEqual(a, '{"ok": true, "result": {"workflow_release": "<workflow-release>"}, "workflow_release": "2.29.20"}')
        # the other path's value stays compared
        c, _ = self.norm("workflow-release", '{"ok": true, "result": {"workflow_release": "2.30.0"}, "workflow_release": "2.30.0"}', where)
        self.assertNotEqual(a, c)
        # a missing key, a value that is not a release and a deeper key leave the declaration stale
        for text in ('{"result": {}}', '{"result": {"workflow_release": "x"}}', '{"result": {"workflow_release": 2}}',
                     '{"result": {"a": {"workflow_release": "2.30.0"}}}', '{"result": null}', '{"workflow_release": "2.30.0"}'):
            self.assertEqual(self.norm("workflow-release", text, where)[1], [0], text)

    def test_workflow_release_ascii_digits_only(self):
        for where in ("stdout:$.workflow_release", "stdout:$.result.workflow_release"):
            key = where.split("$.")[1]
            doc = lambda v: '{"result": {"workflow_release": "%s"}, "workflow_release": "%s"}' % (v, v)
            text = doc("\\u0661.\\u0662.\\u0663")  # JSON escapes: Arabic-Indic digits
            out, counts = self.norm("workflow-release", text, where)
            self.assertEqual((out, counts), (text, [0]), where)
            for bad in ("1.2", "1.2.3.4", " 1.2.3", "1.2.3\\n", "v1.2.3", "1.2.x", "1..3", "-1.2.3", "1.2.3-rc1"):
                self.assertEqual(self.norm("workflow-release", doc(bad), where)[1], [0], (where, bad))
            self.assertEqual(self.norm("workflow-release", doc("12.345.6789"), where)[1], [1], where)

    def test_workflow_release_in_a_function_case_json(self):
        # a function case's stdout is `#json\n` and the JSON text (cases/_sio/runner.py)
        where = "stdout:$.workflow_release"
        a, ca = self.norm("workflow-release", '#json\n{"capabilities":{},"workflow_release":"2.29.20"}', where)
        b, cb = self.norm("workflow-release", '#json\n{"capabilities":{},"workflow_release":"2.30.0"}', where)
        self.assertEqual(a, b)
        self.assertEqual((ca, cb), ([1], [1]))
        self.assertEqual(a, '#json\n{"capabilities":{},"workflow_release":"<workflow-release>"}')
        # the tag is kept and nothing else is normalized
        c, _ = self.norm("workflow-release", '#json\n{"capabilities":{"workflow_release":"2.30.0"},"workflow_release":"2.30.0"}', where)
        self.assertEqual(c, '#json\n{"capabilities":{"workflow_release":"2.30.0"},"workflow_release":"<workflow-release>"}')
        # without the tag, or with other text first, the text is not JSON and the use is stale
        self.assertEqual(self.norm("workflow-release", 'x\n{"workflow_release":"2.30.0"}', where)[1], [0])

    def test_line_locations_only(self):
        for name in ("py-stdlib-path", "git-binary-payload"):
            with self.assertRaises(parity.HarnessError):
                parity.parse_use("t", {"name": name, "where": "stdout:$.a"})


def mock_case(uses):
    class C:
        normalize = [parity.parse_use("t", u) for u in uses]
    return C()
