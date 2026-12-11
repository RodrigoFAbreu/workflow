"""Self-tests of the shadow runner (stdlib unittest, no network, no Rust build)."""
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import shadow  # noqa: E402

CTX = {"repo": "/r", "root": "/t", "installed_release": "2.29.22", "rust_release": "2.29.22", "cpython": (3, 14)}


def res(stdout=b"", stderr=b"", code=0):
    return {"stdout": stdout, "stderr": stderr, "exit_code": code, "seconds": 0.1}


def env(release, result=None):
    body = {"ok": True, "operation": "describe", "result": result or {}, "workflow_release": release}
    return (json.dumps(body) + "\n").encode()


def git(cwd, *args):
    e = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@e",
             GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@e")
    return subprocess.run(["git", "-C", str(cwd), *args], capture_output=True, check=True, env=e)


def make_repo(root, states):
    """A target repository with one commit per state (and an untracked .ai-review/)."""
    root.mkdir(parents=True)
    git(root, "init", "-q", "-b", "main")
    for n, state in enumerate(states):
        p = root / shadow.STATE_PATH
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(state))
        git(root, "add", "-A")
        git(root, "commit", "-q", "-m", "state %d" % n)
    (root / ".ai-review" / "item").mkdir(parents=True)
    (root / ".ai-review" / "item" / "f.md").write_text("source\n")
    return root


class Classifier(unittest.TestCase):
    def test_identical(self):
        self.assertEqual(shadow.classify(res(b"x"), res(b"x"), "protocol", CTX), ("identical", {}, None))

    def test_release_normalized_at_both_paths(self):
        py = env("2.29.16", {"workflow_release": "2.29.16"})
        rs = env("2.29.22", {"workflow_release": "2.29.22"})
        cls, used, detail = shadow.classify(res(py), res(rs), "protocol", CTX)
        self.assertEqual((cls, used, detail), ("identical-after-normalizers", {"workflow-release": 4}, None))

    def test_release_elsewhere_is_not_normalized(self):
        py = env("2.29.22", {"other": "2.29.16"})
        rs = env("2.29.22", {"other": "2.29.22"})
        cls, used, detail = shadow.classify(res(py), res(rs), "protocol", CTX)
        self.assertEqual(cls, "DIFF")
        self.assertIn("stdout differs", detail)

    def test_state_front_end_has_no_normalizer(self):
        py, rs = env("2.29.16"), env("2.29.22")
        self.assertEqual(shadow.classify(res(py), res(rs), "state", CTX)[0], "DIFF")

    def test_exit_code_and_stderr_differ(self):
        self.assertEqual(shadow.classify(res(b"x", code=0), res(b"x", code=1), "protocol", CTX)[0], "DIFF")
        cls, _, detail = shadow.classify(res(b"x", b"a"), res(b"x", b"b"), "protocol", CTX)
        self.assertEqual(cls, "DIFF")
        self.assertIn("stderr differs", detail)

    def test_timeout_never_identical(self):
        self.assertEqual(shadow.classify(res(code=None), res(code=None), "protocol", CTX)[0], "DIFF")

    def test_older_release_is_python_version(self):
        ctx = dict(CTX, installed_release="2.29.14")
        cls, _, detail = shadow.classify(res(b"a"), res(b"b"), "protocol", ctx)
        self.assertEqual(cls, "python-version")
        self.assertTrue(detail)

    def test_older_interpreter_is_python_version(self):
        self.assertEqual(shadow.classify(res(b"a"), res(b"b"), "protocol", dict(CTX, cpython=(3, 12)))[0],
                         "python-version")

    def test_unknown_or_newer_release_is_diff(self):
        for rel in (None, "2.29.22", "2.30.0", "x"):
            self.assertEqual(shadow.classify(res(b"a"), res(b"b"), "protocol", dict(CTX, installed_release=rel))[0],
                             "DIFF", rel)

    def test_not_ported(self):
        self.assertEqual(shadow.classify(res(b"a"), None, "protocol", CTX), ("not-ported", {}, None))

    def test_normalizers_come_from_parity(self):
        for uses in shadow.NORMALIZER_USES.values():
            for use in uses:
                self.assertIn(use["name"], shadow.parity.NORMALIZERS)


class Ledger(unittest.TestCase):
    META = {"run": "r", "target": "t", "mode": "history", "commit": "c" * 40, "installed_release": "2.29.22",
            "rust_build_commit": "b" * 40, "rust_release": "2.29.22", "cpython": "3.14.10"}

    def test_schema(self):
        rec = shadow.make_record(self.META, "protocol", "describe", ["describe"], None, None,
                                 res(b"o", b"e"), res(b"o", b"e"), "identical", {}, None)
        back = json.loads(json.dumps(rec))
        self.assertEqual(tuple(back), shadow.LEDGER_KEYS)
        self.assertEqual(set(back["sha256"]["python"]), {"stdout", "stderr"})
        self.assertEqual(back["sha256"]["python"], back["sha256"]["rust"])
        self.assertEqual(back["exit"], {"python": 0, "rust": 0})
        self.assertIn(back["class"], shadow.CLASSES)

    def test_not_ported_record(self):
        rec = shadow.make_record(self.META, "none", "backlog status", ["status"], None, None,
                                 None, None, "not-ported", {}, None)
        self.assertEqual(rec["exit"], {"python": None, "rust": None})
        self.assertIsNone(rec["sha256"]["rust"])

    def test_summary_counters(self):
        def r(commit, item, phase, cls):
            return dict(shadow.make_record(dict(self.META, commit=commit), "protocol", "x", [], item, phase,
                                           res(), res(), cls, {}, None))
        recs = [r("1", "a", "IMPLEMENTING", "identical"), r("2", "a", "MILESTONE_COMPLETE", "DIFF"),
                r("2", "b", "MILESTONE_COMPLETE", "identical"), r("3", None, None, "identical")]
        s = shadow.summarize(recs)
        self.assertEqual((s["commits"], s["calls"], s["items_seen"], s["items_through_complete"]), (3, 4, 2, 1))
        self.assertEqual(s["classes"], {"identical": 3, "DIFF": 1})


class Argv(unittest.TestCase):
    def test_same_argv_on_both_sides(self):
        calls = shadow.plan_calls("/clone", ["w1", "w2"], ["review_bundle", "plan_document"])
        ported = [c for c in calls if c[0] is not None]
        self.assertEqual({c[0] for c in ported}, {"protocol", "state"})
        for front_end, op, argv, item in ported:
            py, rs = shadow.commands(front_end, argv, "/clone", "/usr/bin/python3", "/pin")
            self.assertEqual(py[3:], argv, op)
            self.assertEqual(rs[1:], argv, op)
            self.assertEqual(py[3:], rs[1:], op)

    def test_one_environment(self):
        e = shadow.call_env("/h", "/t")
        self.assertEqual((e["HOME"], e["TMPDIR"], e["GIT_CONFIG_NOSYSTEM"]), ("/h", "/t", "1"))
        self.assertFalse({"GH_TOKEN", "GITHUB_TOKEN"} & set(e))


class Clones(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.scratch = self.root / "scratch"
        self.src = make_repo(self.root / "src", [
            {"work_items": {"a": {"phase": "PLANNING"}}, "active_work_item_id": "a"},
            {"work_items": {"a": {"phase": "MILESTONE_COMPLETE"}, "b": {"phase": "PLANNING"}}},
        ])

    def tearDown(self):
        self.tmp.cleanup()

    def test_live_copy_is_a_copy(self):
        clone = shadow.make_clone(self.src, self.scratch, "c")
        shadow.checkout(clone, self.scratch, "HEAD")
        self.assertTrue(shadow.copy_ai_review(self.src, clone, self.scratch))
        copied = clone / ".ai-review" / "item" / "f.md"
        self.assertFalse(copied.is_symlink() or (clone / ".ai-review").is_symlink())
        copied.write_text("changed in the clone\n")
        (clone / ".ai-review" / "new").write_text("x")
        (clone / "extra").write_text("x")
        self.assertEqual((self.src / ".ai-review" / "item" / "f.md").read_text(), "source\n")
        self.assertFalse((self.src / ".ai-review" / "new").exists())
        self.assertEqual(git(self.src, "status", "--porcelain", "--untracked-files=no").stdout, b"")
        self.assertNotEqual(os.stat(copied).st_ino, os.stat(self.src / ".ai-review" / "item" / "f.md").st_ino)

    def test_writes_refused_outside_a_scratch_clone(self):
        with self.assertRaises(shadow.ShadowError):
            shadow.checkout(self.src, self.scratch, "HEAD")
        with self.assertRaises(shadow.ShadowError):
            shadow.copy_ai_review(self.src, self.src, self.scratch)
        with self.assertRaises(shadow.ShadowError):
            shadow.make_clone(self.src, self.src / "scratch", "c")
        clone = shadow.make_clone(self.src, self.scratch, "c")
        (clone / ".git" / shadow.CLONE_MARKER).write_text("/elsewhere\n")
        with self.assertRaises(shadow.ShadowError):
            shadow.checkout(clone, self.scratch, "HEAD")

    def test_commits_and_changed_items(self):
        clone = shadow.make_clone(self.src, self.scratch, "c")
        commits = shadow.state_commits(clone, "HEAD", last=5)
        self.assertEqual(len(commits), 2)
        s0 = {"work_items": {"a": {"phase": "PLANNING"}}, "active_work_item_id": "a"}
        s1 = {"work_items": {"a": {"phase": "MILESTONE_COMPLETE"}, "b": {"phase": "PLANNING"}}}
        self.assertEqual(shadow.changed_items(s0, None), ["a"])
        self.assertEqual(shadow.changed_items(s1, s0), ["a", "b"])
        self.assertEqual(shadow.changed_items(s1, s1), [])

    def test_end_to_end_with_stub_front_ends(self):
        """A target whose 'installed' scripts and a pinned dir of stub binaries
        print the same envelope with different releases: every ported call is
        identical after the workflow-release normalizer."""
        stub = ('import json, sys\nargv = sys.argv[1:]\nop = [a for a in argv if not a.startswith("-")]\n'
                'body = {"ok": True, "argv": argv, "result": {"capabilities": {"artifact_kinds": ["k1"]}},'
                ' "workflow_release": "%s"}\nprint(json.dumps(body))\n')
        src = self.root / "src2"
        src.mkdir()
        git(src, "init", "-q", "-b", "main")
        (src / "scripts").mkdir()
        (src / shadow.PROTOCOL_SCRIPT).write_text(stub % "2.29.22")
        (src / shadow.STATE_SCRIPT).write_text('import sys\nprint(" ".join(sys.argv[1:]))\n')
        (src / ".ai-review").mkdir()
        (src / ".ai-review" / "f").write_text("x")
        state = src / shadow.STATE_PATH
        state.parent.mkdir(parents=True)
        for phase in ("PLANNING", "MILESTONE_COMPLETE"):
            state.write_text(json.dumps({"work_items": {"a": {"phase": phase}}}))
            git(src, "add", shadow.STATE_PATH, "scripts")
            git(src, "commit", "-q", "-m", phase)
        self.src = src
        pin = self.root / "pin"
        pin.mkdir()
        sums = {}
        for name, body in (("workflow-core-protocol-cli", stub % "2.29.23"),
                           ("workflow-core-state-cli", 'import sys\nprint(" ".join(sys.argv[1:]))\n')):
            p = pin / name
            p.write_text("#!%s\n%s" % (sys.executable, body))
            p.chmod(0o755)
            sums[name] = shadow.hashlib.sha256(p.read_bytes()).hexdigest()
        (pin / "build.json").write_text(json.dumps({"commit": "b" * 40, "rust_release": "2.29.23", "sha256": sums}))
        ledger = self.scratch / "l.jsonl"
        out = io.StringIO()
        old = sys.stdout
        sys.stdout = out
        try:
            code = shadow.main(["run", "--target", str(self.src), "--rust", str(pin), "--scratch", str(self.scratch),
                                "--last", "10", "--live", "--ledger", str(ledger), "--python", sys.executable,
                                "--clock", str(shadow.CLOCK_FILE)])
        finally:
            sys.stdout = old
        recs = shadow.read_ledger(ledger)
        self.assertEqual(code, 0, [r["detail"] for r in recs if r["class"] == "DIFF"])
        classes = {r["class"] for r in recs}
        self.assertEqual(classes, {"identical", "identical-after-normalizers", "not-ported"})
        self.assertEqual({r["mode"] for r in recs}, {"history", "live"})
        self.assertTrue(any(r["op"] == "resolve-artifact k1" for r in recs))
        s = shadow.summarize(recs)
        self.assertEqual(s["items_through_complete"], 1)
        self.assertEqual(git(self.src, "status", "--porcelain", "--untracked-files=no").stdout, b"")


class Clock(unittest.TestCase):
    META = dict(Ledger.META, target="workflow-manager", run="20261211T100000")

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.clock = self.root / "clock.json"
        self.clock.write_text(shadow.CLOCK_FILE.read_text())

    def tearDown(self):
        self.tmp.cleanup()

    def rec(self, front_end, op, cls, item=None, phase=None, **meta):
        return shadow.make_record(dict(self.META, **meta), front_end, op, [], item, phase,
                                  res(), None if cls == "not-ported" else res(), cls, {}, None)

    def write_ledger(self, recs):
        path = self.root / "l.jsonl"
        path.write_text("".join(json.dumps(r) + "\n" for r in recs))
        return path

    def test_committed_clock(self):
        clock = shadow.load_clock()
        self.assertEqual(clock["surfaces"]["protocol"]["started"], "2026-12-11")
        self.assertEqual(clock["surfaces"]["state-cli"]["started"], "2026-12-11")
        self.assertEqual(clock["clock_repositories"], ["workflow-manager", "workflow-controller"])
        for later in ("generator", "fingerprint-cli", "backlog", "retention"):
            self.assertIsNone(clock["surfaces"][later]["started"])
        for surf in clock["surfaces"].values():
            self.assertEqual(surf["resets"], [])

    def test_surface_of(self):
        self.assertEqual(shadow.surface_of(self.rec("protocol", "verify", "identical")), "protocol")
        self.assertEqual(shadow.surface_of(self.rec("state", "--acceptance-gate", "identical")), "state-cli")
        self.assertEqual(shadow.surface_of(self.rec("none", "backlog status", "not-ported")), "backlog")
        self.assertEqual(shadow.surface_of(self.rec("none", "fingerprint --resolve-feedback-path", "not-ported")),
                         "fingerprint-cli")

    def test_surface_summary(self):
        recs = [self.rec("protocol", "next-action --work-item", "identical", "a", "IMPLEMENTING"),
                self.rec("protocol", "next-action --work-item", "DIFF", "a", "MILESTONE_COMPLETE"),
                self.rec("state", "--acceptance-gate", "identical", "a", "MILESTONE_COMPLETE"),
                self.rec("protocol", "verify", "identical", target="workflow"),       # evidence only
                self.rec("protocol", "verify", "identical", run="20261210T000000")]  # before the start
        out = shadow.surface_summary(recs, shadow.load_clock(self.clock), shadow._date("2026-12-25"))
        self.assertEqual(out["protocol"]["days_since_start"], 14)
        self.assertEqual(out["protocol"]["calls"], 2)
        self.assertEqual(out["protocol"]["classes"], {"identical": 1, "DIFF": 1})
        self.assertEqual(out["protocol"]["items_through_complete"], 1)
        self.assertEqual((out["state-cli"]["calls"], out["state-cli"]["items_through_complete"]), (1, 0))
        self.assertEqual((out["backlog"]["clock_start"], out["backlog"]["days_since_start"], out["backlog"]["calls"]),
                         (None, None, 0))

    def test_reset_restarts_only_its_surface(self):
        ledger = self.write_ledger([self.rec("protocol", "verify", "identical"),
                                    self.rec("protocol", "next-action", "DIFF", run="20261214T000000"),
                                    self.rec("state", "--acceptance-gate", "identical", run="20261214T000000")])
        old, sys.stdout = sys.stdout, io.StringIO()
        try:
            code = shadow.main(["reset", "--ledger", str(ledger), "--line", "2", "--surface", "protocol",
                                "--reason", "port error in next-action", "--date", "2026-12-15",
                                "--clock", str(self.clock)])
        finally:
            sys.stdout = old
        self.assertEqual(code, 0)
        clock = shadow.load_clock(self.clock)
        resets = clock["surfaces"]["protocol"]["resets"]
        self.assertEqual(len(resets), 1)
        self.assertEqual((resets[0]["date"], resets[0]["line"], resets[0]["row"]["op"]),
                         ("2026-12-15", 2, "next-action"))
        raw = ledger.read_text().splitlines()[1]
        self.assertEqual(resets[0]["row_sha256"], shadow.hashlib.sha256(raw.encode()).hexdigest())
        self.assertEqual(clock["surfaces"]["protocol"]["started"], "2026-12-11")
        self.assertEqual(shadow.clock_start(clock["surfaces"]["protocol"]), "2026-12-15")
        self.assertEqual(shadow.clock_start(clock["surfaces"]["state-cli"]), "2026-12-11")
        out = shadow.surface_summary(shadow.read_ledger(ledger), clock, shadow._date("2026-12-20"))
        self.assertEqual((out["protocol"]["days_since_start"], out["protocol"]["resets"], out["protocol"]["calls"]),
                         (5, 1, 0))
        self.assertEqual((out["state-cli"]["days_since_start"], out["state-cli"]["calls"]), (9, 1))

    def test_reset_refusals(self):
        ledger = self.write_ledger([self.rec("protocol", "verify", "identical"),
                                    self.rec("protocol", "verify", "python-version"),
                                    self.rec("protocol", "verify", "DIFF")])
        before = self.clock.read_bytes()
        err = io.StringIO()
        old = sys.stderr
        sys.stderr = err
        try:
            for line, surface, reason in ((1, "protocol", "x"), (2, "protocol", "x"), (4, "protocol", "x"),
                                          (3, "state-cli", "x"), (3, "backlog", "x"), (3, "nope", "x"),
                                          (3, "protocol", " ")):
                code = shadow.main(["reset", "--ledger", str(ledger), "--line", str(line), "--surface", surface,
                                    "--reason", reason, "--clock", str(self.clock)])
                self.assertEqual(code, 2, (line, surface))
        finally:
            sys.stderr = old
        self.assertEqual(self.clock.read_bytes(), before)
        self.assertEqual(err.getvalue().count("refused"), 7)

    def test_classification_never_resets(self):
        """A run records DIFFs but never touches the clock file."""
        before = shadow.CLOCK_FILE.read_bytes()
        shadow.classify(res(b"a"), res(b"b"), "protocol", CTX)
        self.assertEqual(shadow.CLOCK_FILE.read_bytes(), before)


if __name__ == "__main__":
    unittest.main()
