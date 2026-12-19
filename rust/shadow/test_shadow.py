"""Self-tests of the shadow runner (stdlib unittest, no network, no Rust build)."""
import contextlib
import datetime
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import shadow  # noqa: E402

WM_ROOT = json.loads(shadow.CLOCK_FILE.read_text())["clock_repositories"]["workflow-manager"]["root_commit"]
CTX = {"repo": "/r", "root": "/t", "installed_release": "2.29.22", "rust_release": "2.29.22"}
OLD = dict(CTX, installed_release="2.29.3")


def res(stdout=b"", stderr=b"", code=0, failure=None, changed=False):
    return {"stdout": stdout, "stderr": stderr, "exit_code": code, "seconds": 0.1, "failure": failure,
            "clone_changed": changed}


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


def at(day):
    """Today (UTC) as the tool sees it: injected, never parsed from the command line."""
    return mock.patch.object(shadow, "utc_today", return_value=datetime.date.fromisoformat(day))


def index_run(st, path, recs, run="r"):
    """Append recs to the ledger at path as one run does: a started line, the
    rows with a diffs dir per DIFF, a finished line."""
    sha0, rows0 = shadow.file_digest(path)
    entry = {"run": run, "target": "t", "ledger": str(path), "rows_before": rows0, "sha256_before": sha0}
    shadow.append_index(st, dict(entry, event="started"))
    with open(path, "a") as f:
        f.write("".join(json.dumps(r) + "\n" for r in recs))
    diffs = Path(st) / "t-diffs"
    for r in recs:
        if r["class"] == "DIFF":
            d = diffs / ("%s-%04d" % (run, len(list(diffs.iterdir())) if diffs.is_dir() else 0))
            d.mkdir(parents=True)
            (d / "record.json").write_text(json.dumps(r, indent=1) + "\n")
    sha, rows = shadow.file_digest(path)
    return shadow.append_index(st, dict(entry, event="finished", rows_after=rows, sha256_after=sha,
                                        diff_lines=[rows0 + k + 1 for k, r in enumerate(recs) if r["class"] == "DIFF"]))


def quiet(fn, *args):
    """(return value, stdout, stderr) of fn(*args)."""
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = fn(*args)
    return code, out.getvalue(), err.getvalue()


def make_pin(pin, protocol_body, state_body, release="2.29.22"):
    pin.mkdir()
    sums = {}
    for name, body in (("workflow-core-protocol-cli", protocol_body), ("workflow-core-state-cli", state_body)):
        p = pin / name
        p.write_text("#!%s\n%s" % (sys.executable, body))
        p.chmod(0o755)
        sums[name] = shadow.sha256(p.read_bytes())
    (pin / "build.json").write_text(json.dumps({"built_by": shadow.BUILT_BY, "commit": "b" * 40,
                                                "rust_release": release, "sha256": sums}))
    return pin


# A stub cargo that writes where cargo would: --target-dir, else CARGO_TARGET_DIR, else target/.
CARGO_STUB = ("#!%s\nimport os, sys, pathlib\nargs = sys.argv[1:]\n"
              "t = args[args.index('--target-dir') + 1] if '--target-dir' in args "
              "else os.environ.get('CARGO_TARGET_DIR', 'target')\n"
              "d = pathlib.Path(t) / 'release'; d.mkdir(parents=True, exist_ok=True)\n"
              "[(d / args[i + 1]).write_text('bin ' + args[i + 1]) for i, a in enumerate(args) if a == '--bin']\n")
# The reviewer's stub: it honours CARGO_TARGET_DIR only (as a config build.target-dir would redirect cargo).
CARGO_ENV_ONLY = ("#!%s\nimport os, sys, pathlib\nargs = sys.argv[1:]\n"
                  "d = pathlib.Path(os.environ.get('CARGO_TARGET_DIR', 'target')) / 'release'\n"
                  "d.mkdir(parents=True, exist_ok=True)\n"
                  "[(d / args[i + 1]).write_text('FRESH') for i, a in enumerate(args) if a == '--bin']\n")
STUB = ('import json, sys\nargv = sys.argv[1:]\n'
        'body = {"ok": True, "argv": argv, "side": "%s", "result": {"capabilities": {"artifact_kinds": ["k1"]}},'
        ' "workflow_release": "2.29.22"}\nprint(json.dumps(body))\n')
ECHO = 'import sys\nprint(" ".join(sys.argv[1:]))\n'


def make_tree(tree):
    """A committed tree with the Rust release constant, as `pin` reads it."""
    consts = tree / shadow.RUST_CONSTANTS
    consts.parent.mkdir(parents=True)
    consts.write_text('pub const WORKFLOW_RELEASE: &str = "2.29.22";\n')
    (tree / "rust" / "Cargo.toml").write_text("[workspace]\n")
    (tree / ".gitignore").write_text("rust/target/\n")
    git(tree, "init", "-q", "-b", "main")
    git(tree, "add", "-A")
    git(tree, "commit", "-q", "-m", "tree")
    return tree


def stub_target(path):
    """A target on the ported release whose installed scripts are stubs."""
    path.mkdir(parents=True)
    git(path, "init", "-q", "-b", "main")
    (path / "scripts").mkdir()
    (path / shadow.PROTOCOL_SCRIPT).write_text(STUB % "same")
    (path / shadow.STATE_SCRIPT).write_text(ECHO)
    (path / ".workflow-manager").mkdir()
    (path / shadow.INSTALLATION_PATH).write_text(json.dumps({"workflow_version": "2.29.22"}))
    s = path / shadow.STATE_PATH
    s.parent.mkdir(parents=True)
    for phase in ("PLANNING", "MILESTONE_COMPLETE"):
        s.write_text(json.dumps({"work_items": {"a": {"phase": phase}}}))
        git(path, "add", "-A")
        git(path, "commit", "-q", "-m", phase)
    return path


def run_json(out):
    """The summary JSON a run prints after its progress lines."""
    return json.loads(out[out.index("\n{") + 1:])


class Classifier(unittest.TestCase):
    def test_identical(self):
        self.assertEqual(shadow.classify(res(b"x"), res(b"x"), "protocol", CTX), ("identical", {}, None))

    def test_release_normalized_at_both_paths(self):
        py = env("2.29.16", {"workflow_release": "2.29.16"})
        rs = env("2.29.22", {"workflow_release": "2.29.22"})
        cls, used, detail = shadow.classify(res(py), res(rs), "protocol", dict(CTX, installed_release="2.29.16"))
        self.assertEqual((cls, used, detail), ("identical-after-normalizers", {"workflow-release": 4}, None))

    def test_wrong_raw_release_is_diff(self):
        """The normalizer would hide it: each side must name its own release."""
        wrong_rust = env("2.29.21", {"workflow_release": "2.29.21"})
        ok = env("2.29.22", {"workflow_release": "2.29.22"})
        cls, _, detail = shadow.classify(res(ok), res(wrong_rust), "protocol", CTX)
        self.assertEqual(cls, "DIFF")
        self.assertIn("rust names release '2.29.21'", detail)
        cls, _, detail = shadow.classify(res(env("2.29.21")), res(env("2.29.22")), "protocol", CTX)
        self.assertEqual(cls, "DIFF")
        self.assertIn("python names release", detail)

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

    def test_abnormal_results_are_always_diff(self):
        """Timeouts, spawn failures, signals, Rust panics and writes into the clone are
        a DIFF at any release, even when both sides print the same bytes."""
        cases = {
            "both time out": (res(code=None, failure="timeout"), res(code=None, failure="timeout")),
            "rust spawn failure": (res(b"x"), res(code=None, failure="spawn failure")),
            "rust panics": (res(b"x"), res(b"", b"thread 'main' panicked at src/x.rs\n", 101)),
            "panic message": (res(b"x", code=1), res(b"x", b"panicked at x", 1)),
            "python killed": (res(code=-9), res(code=-9)),
            "python wrote into the clone": (res(b"x", changed=True), res(b"x")),
            "rust wrote into the clone": (res(b"x"), res(b"x", changed=True)),
        }
        for ctx in (CTX, OLD, dict(CTX, installed_release=None)):
            for name, (py, rs) in cases.items():
                cls, _, detail = shadow.classify(py, rs, "protocol", ctx)
                self.assertEqual(cls, "DIFF", (name, ctx["installed_release"]))
                self.assertTrue(detail, name)

    def test_abnormal_reasons(self):
        self.assertEqual(shadow.abnormal(res(code=None, failure="timeout"), "python"), "timeout")
        self.assertEqual(shadow.abnormal(res(code=-15), "rust"), "signal 15")
        self.assertEqual(shadow.abnormal(res(code=101), "rust"), "panic (exit 101)")
        self.assertIsNone(shadow.abnormal(res(code=101), "python"))
        self.assertIsNone(shadow.abnormal(res(code=2), "rust"))

    def test_older_release_is_evidence_class(self):
        cls, _, detail = shadow.classify(res(b"a"), res(b"b"), "protocol", OLD)
        self.assertEqual(cls, "older-release")
        self.assertTrue(detail)

    def test_no_automatic_python_version(self):
        self.assertNotIn("python-version", shadow.CLASSES)
        self.assertIn("python-version", shadow.DECISIONS)
        # the interpreter is not the classifier's business: at the ported release it is a DIFF
        self.assertEqual(shadow.classify(res(b"a"), res(b"b"), "protocol", CTX)[0], "DIFF")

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
    META = {"run": "20261211T100000Z", "target": "t", "root_commits": [WM_ROOT], "mode": "history", "commit": "c" * 40,
            "installed_release": "2.29.22", "rust_build_commit": "b" * 40, "rust_release": "2.29.22",
            "cpython": "3.14.10"}

    def test_schema(self):
        rec = shadow.make_record(self.META, "protocol", "describe", ["describe"], None, None,
                                 res(b"o", b"e"), res(b"o", b"e"), "identical", {}, None)
        back = json.loads(json.dumps(rec))
        self.assertEqual(tuple(back), shadow.LEDGER_KEYS)
        self.assertEqual(back["schema"], 3)
        self.assertEqual(back["root_commits"], [WM_ROOT])
        self.assertEqual(set(back["sha256"]["python"]), {"stdout", "stderr"})
        self.assertEqual(back["sha256"]["python"], back["sha256"]["rust"])
        self.assertEqual(back["exit"], {"python": 0, "rust": 0})
        self.assertEqual(back["abnormal"], {"python": None, "rust": None})
        self.assertEqual(back["clone_changed"], {"python": False, "rust": False})
        self.assertIsNone(back["live"])
        self.assertIn(back["class"], shadow.CLASSES)

    def test_abnormal_recorded(self):
        rec = shadow.make_record(self.META, "protocol", "verify", [], None, None, res(b"x"),
                                 res(code=None, failure="timeout"), "DIFF", {}, "rust: timeout")
        self.assertEqual(rec["abnormal"], {"python": None, "rust": "timeout"})
        self.assertEqual(rec["exit"], {"python": 0, "rust": None})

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
        self.assertEqual(shadow.copy_ai_review(self.src, clone, self.scratch), (True, []))
        copied = clone / ".ai-review" / "item" / "f.md"
        self.assertFalse(copied.is_symlink() or (clone / ".ai-review").is_symlink())
        copied.write_text("changed in the clone\n")
        (clone / ".ai-review" / "new").write_text("x")
        (clone / "extra").write_text("x")
        self.assertEqual((self.src / ".ai-review" / "item" / "f.md").read_text(), "source\n")
        self.assertFalse((self.src / ".ai-review" / "new").exists())
        self.assertEqual(git(self.src, "status", "--porcelain", "--untracked-files=no").stdout, b"")
        self.assertNotEqual(os.stat(copied).st_ino, os.stat(self.src / ".ai-review" / "item" / "f.md").st_ino)

    def test_live_copy_neither_follows_nor_keeps_links(self):
        outside = self.root / "outside"
        outside.mkdir()
        (outside / "secret").write_text("outside\n")
        (self.src / ".ai-review" / "link-file").symlink_to(outside / "secret")
        (self.src / ".ai-review" / "link-dir").symlink_to(outside)
        clone = shadow.make_clone(self.src, self.scratch, "c")
        shadow.checkout(clone, self.scratch, "HEAD")
        copied, skipped = shadow.copy_ai_review(self.src, clone, self.scratch)
        self.assertTrue(copied)
        self.assertEqual(skipped, [".ai-review/link-dir", ".ai-review/link-file"])
        self.assertFalse(os.path.lexists(clone / ".ai-review" / "link-file"))
        self.assertFalse(os.path.lexists(clone / ".ai-review" / "link-dir"))
        self.assertTrue((clone / ".ai-review" / "item" / "f.md").is_file())

    def test_uncommitted_flag_reads_without_writing(self):
        self.assertEqual(shadow.target_uncommitted(self.src)["tracked_modified"], 0)
        (self.src / shadow.STATE_PATH).write_text("{}")
        index = (self.src / ".git" / "index").read_bytes()
        flag = shadow.target_uncommitted(self.src)
        self.assertEqual((flag["tracked_modified"], flag["state_modified"]), (1, True))
        self.assertEqual((self.src / ".git" / "index").read_bytes(), index)

    def test_clone_snapshot_sees_writes(self):
        clone = shadow.make_clone(self.src, self.scratch, "c")
        shadow.checkout(clone, self.scratch, "HEAD")
        shadow.copy_ai_review(self.src, clone, self.scratch)
        before = shadow.clone_snapshot(clone)
        self.assertEqual(shadow.clone_snapshot(clone), before)
        f = clone / ".ai-review" / "item" / "f.md"
        f.write_text("other content\n")
        after = shadow.clone_snapshot(clone)
        self.assertNotEqual(after, before)
        (clone / shadow.STATE_PATH).write_text("{}")
        self.assertNotEqual(shadow.clone_snapshot(clone), after)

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

    def test_ledger_and_state_dir_inside_the_target_refused(self):
        pin = make_pin(self.root / "pin", "print(1)\n", "print(1)\n")
        base = ["run", "--target", str(self.src), "--rust", str(pin), "--scratch", str(self.scratch), "--live",
                "--python", sys.executable]
        for extra in (["--state-dir", str(self.src / "st")],
                      ["--state-dir", str(self.root / "st"), "--ledger", str(self.src / "l.jsonl")]):
            code, _, err = quiet(shadow.main, base + extra)
            self.assertEqual(code, 2, extra)
            self.assertIn("inside the target", err)
        self.assertFalse((self.src / "st").exists() or (self.src / "l.jsonl").exists())

    def test_commits_and_changed_items(self):
        clone = shadow.make_clone(self.src, self.scratch, "c")
        commits = shadow.state_commits(clone, "HEAD", last=5)
        self.assertEqual(len(commits), 2)
        s0 = {"work_items": {"a": {"phase": "PLANNING"}}, "active_work_item_id": "a"}
        s1 = {"work_items": {"a": {"phase": "MILESTONE_COMPLETE"}, "b": {"phase": "PLANNING"}}}
        self.assertEqual(shadow.changed_items(s0, None), ["a"])
        self.assertEqual(shadow.changed_items(s1, s0), ["a", "b"])
        self.assertEqual(shadow.changed_items(s1, s1), [])

    def test_branch_commits(self):
        head = git(self.src, "rev-parse", "HEAD").stdout.decode().strip()
        git(self.src, "checkout", "-q", "-b", "milestone/x", "HEAD~1")
        (self.src / shadow.STATE_PATH).write_text(json.dumps({"work_items": {"x": {"phase": "IMPLEMENTING"}}}))
        git(self.src, "commit", "-q", "-am", "branch state")
        branch_head = git(self.src, "rev-parse", "HEAD").stdout.decode().strip()
        git(self.src, "checkout", "-q", "main")
        clone = shadow.make_clone(self.src, self.scratch, "c")
        self.assertEqual(shadow.branch_commits(clone, head, 10), [branch_head])

    def test_pin_builds_and_run_refuses_other_pins(self):
        tree = self.root / "tree"
        consts = tree / shadow.RUST_CONSTANTS
        consts.parent.mkdir(parents=True)
        consts.write_text('pub const WORKFLOW_RELEASE: &str = "2.29.22";\n')
        (tree / "rust" / "Cargo.toml").write_text("[workspace]\n")
        (tree / ".gitignore").write_text("rust/target/\n")
        git(tree, "init", "-q", "-b", "main")
        git(tree, "add", "-A")
        git(tree, "commit", "-q", "-m", "tree")
        cargo = self.root / "cargo"
        cargo.write_text(CARGO_STUB % sys.executable)
        cargo.chmod(0o755)
        out = self.root / "pinned"
        code, text, _ = quiet(shadow.main, ["pin", "--tree", str(tree), "--out", str(out), "--cargo", str(cargo)])
        self.assertEqual(code, 0)
        build = shadow.load_build(out)
        self.assertEqual((build["built_by"], build["rust_release"]), (shadow.BUILT_BY, "2.29.22"))
        self.assertEqual(build["cargo"][:5],
                         ["build", "--release", "--locked", "--target-dir", str(out / "cargo-target")])
        self.assertFalse((out / "cargo-target").exists())
        self.assertEqual(build["commit"], git(tree, "rev-parse", "HEAD").stdout.decode().strip())
        (out / "workflow-core-state-cli").write_text("other")
        with self.assertRaises(shadow.ShadowError):
            shadow.load_build(out)
        (out / "workflow-core-state-cli").write_text("bin workflow-core-state-cli")
        b = json.loads((out / "build.json").read_text())
        del b["built_by"]
        (out / "build.json").write_text(json.dumps(b))
        with self.assertRaises(shadow.ShadowError):
            shadow.load_build(out)
        consts.write_text("changed\n")
        code, _, err = quiet(shadow.main, ["pin", "--tree", str(tree), "--out", str(out), "--cargo", str(cargo)])
        self.assertEqual(code, 2)
        self.assertIn("uncommitted", err)

    def test_pin_ignores_a_redirected_target_dir(self):
        """A CARGO_TARGET_DIR (or a config target-dir) cannot make pin copy a stale
        build: pin passes its own fresh --target-dir, and refuses when the
        binaries are not there."""
        tree = make_tree(self.root / "tree")
        rel = tree / "rust" / "target" / "release"
        rel.mkdir(parents=True)
        out = self.root / "pinned"
        (out / "cargo-target" / "release").mkdir(parents=True)
        for b in shadow.RUST_BINARIES.values():
            (rel / b).write_text("STALE build from another commit")
            (out / "cargo-target" / "release" / b).write_text("STALE build from an earlier pin")
        env_only, cargo = self.root / "cargo-env-only", self.root / "cargo"
        env_only.write_text(CARGO_ENV_ONLY % sys.executable)
        cargo.write_text(CARGO_STUB % sys.executable)
        for c in (env_only, cargo):
            c.chmod(0o755)
        with mock.patch.dict(os.environ, {"CARGO_TARGET_DIR": str(self.root / "elsewhere")}):
            code, _, err = quiet(shadow.main, ["pin", "--tree", str(tree), "--out", str(out), "--cargo", str(env_only)])
            self.assertEqual(code, 2)
            self.assertIn("missing after the build", err)
            self.assertFalse((out / "build.json").exists())
            code, _, err = quiet(shadow.main, ["pin", "--tree", str(tree), "--out", str(out), "--cargo", str(cargo)])
            self.assertEqual(code, 0, err)
        for b in shadow.RUST_BINARIES.values():
            self.assertEqual((out / b).read_text(), "bin " + b)
        self.assertEqual(shadow.load_build(out)["commit"], git(tree, "rev-parse", "HEAD").stdout.decode().strip())

    def test_end_to_end_with_stub_front_ends(self):
        """A target whose 'installed' scripts and a pinned dir of stub binaries
        print the same envelope with their own releases: every ported call is
        identical after the workflow-release normalizer; the run is indexed, and
        a changed ledger is flagged."""
        stub = ('import json, sys\nargv = sys.argv[1:]\n'
                'body = {"ok": True, "argv": argv, "result": {"capabilities": {"artifact_kinds": ["k1"]}},'
                ' "workflow_release": "%s"}\nprint(json.dumps(body))\n')
        echo = 'import sys\nprint(" ".join(sys.argv[1:]))\n'
        src = self.root / "src2"
        src.mkdir()
        git(src, "init", "-q", "-b", "main")
        (src / "scripts").mkdir()
        (src / shadow.PROTOCOL_SCRIPT).write_text(stub % "2.29.22")
        (src / shadow.STATE_SCRIPT).write_text(echo)
        (src / ".ai-review").mkdir()
        (src / ".ai-review" / "f").write_text("x")
        state = src / shadow.STATE_PATH
        state.parent.mkdir(parents=True)
        for phase in ("PLANNING", "MILESTONE_COMPLETE"):
            state.write_text(json.dumps({"work_items": {"a": {"phase": phase}}}))
            git(src, "add", shadow.STATE_PATH, "scripts")
            git(src, "commit", "-q", "-m", phase)
        state.write_text(json.dumps({"work_items": {"a": {"phase": "MILESTONE_COMPLETE"}}, "x": 1}))
        pin = make_pin(self.root / "pin", stub % "2.29.22", echo)
        st = self.root / "state"
        ledger = st / "src2.jsonl"
        argv = ["run", "--target", str(src), "--rust", str(pin), "--scratch", str(self.scratch),
                "--state-dir", str(st), "--last", "10", "--live", "--python", sys.executable,
                "--clock", str(shadow.CLOCK_FILE)]
        code, _, _ = quiet(shadow.main, argv)
        recs = shadow.read_ledger(ledger)
        self.assertEqual(code, 0, [r["detail"] for r in recs if r["class"] == "DIFF"])
        self.assertEqual({r["class"] for r in recs}, {"identical", "not-ported"})
        self.assertEqual({r["mode"] for r in recs}, {"history", "live"})
        self.assertFalse(any(r["clone_changed"]["python"] or r["clone_changed"]["rust"] for r in recs))
        live = [r for r in recs if r["mode"] == "live"]
        self.assertEqual(live[0]["live"]["uncommitted"]["state_modified"], True)
        self.assertEqual(live[0]["live"]["skipped_links"], [])
        self.assertTrue(any(r["op"] == "resolve-artifact k1" for r in recs))
        self.assertEqual(shadow.summarize(recs)["items_through_complete"], 1)
        self.assertEqual(git(src, "status", "--porcelain", "--untracked-files=no").stdout, b" M %s\n"
                         % shadow.STATE_PATH.encode())
        # the run index records the ledger; a second run appends and chains
        code, _, _ = quiet(shadow.main, argv)
        self.assertEqual(code, 0)
        entries, problems, _ = shadow.read_index(st)
        self.assertEqual((len(entries), problems), (4, []))
        self.assertEqual([e["event"] for e in entries], ["started", "finished"] * 2)
        self.assertEqual(entries[2]["rows_before"], entries[1]["rows_after"])
        self.assertEqual(entries[3]["rows_after"], len(shadow.read_ledger(ledger)))
        code, out, _ = quiet(shadow.main, ["summary", "--state-dir", str(st)])
        self.assertTrue(json.loads(out)["integrity"]["ok"])
        self.assertEqual(json.loads(out)["integrity"]["runs"], 2)
        # a row removed from the ledger: summary flags it and a later run refuses the ledger
        lines = ledger.read_text().splitlines(keepends=True)
        ledger.write_text("".join(lines[:-1]))
        code, out, _ = quiet(shadow.main, ["summary", "--state-dir", str(st)])
        report = json.loads(out)
        self.assertEqual(code, 1)
        self.assertFalse(report["integrity"]["ok"])
        self.assertIn("changed since its last run", report["integrity"]["problems"][0])
        self.assertTrue(all(s["status"].startswith(("NOT CLEAN", "not-started")) for s in report["surfaces"].values()))
        code, _, err = quiet(shadow.main, argv)
        self.assertEqual(code, 2)
        self.assertIn("fails its check", err)


class Clock(unittest.TestCase):
    META = dict(Ledger.META, target="workflow-manager", run="20261211T100000Z")
    STATE_ROW = None

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.clock = self.root / "clock.json"
        self.clock.write_text(shadow.CLOCK_FILE.read_text())
        self.st = self.root / "state"
        self.st.mkdir()

    def tearDown(self):
        self.tmp.cleanup()

    def rec(self, front_end, op, cls, item=None, phase=None, **meta):
        return shadow.make_record(dict(self.META, **meta), front_end, op, [], item, phase,
                                  res(), None if cls == "not-ported" else res(), cls, {}, None)

    def write_ledger(self, recs, name="l.jsonl", run="r"):
        """A ledger recorded in the run index, as a run leaves it."""
        path = self.st / name
        index_run(self.st, path, recs, run)
        return path

    def decide(self, ledger, line, decision, reason="r", date=None, surface=None, cmd="decide", today="2026-12-20"):
        argv = [cmd, "--state-dir", str(self.st), "--ledger", str(ledger), "--line", str(line), "--reason", reason,
                "--clock", str(self.clock)]
        if cmd == "decide":
            argv += ["--decision", decision]
        if surface:
            argv += ["--surface", surface]
        if date:
            argv += ["--date", date]
        with at(today):
            return quiet(shadow.main, argv)

    def summary(self, today="2026-12-25", *extra):
        with at(today):
            code, out, _ = quiet(shadow.main, ["summary", "--state-dir", str(self.st), "--clock", str(self.clock),
                                               *extra])
        return code, json.loads(out)

    def state_row(self, **meta):
        return self.rec("state", "--acceptance-gate", "identical", **meta)

    def test_committed_clock(self):
        clock = shadow.load_clock()
        self.assertEqual(clock["surfaces"]["protocol"]["started"], "2026-12-11")
        self.assertEqual(clock["surfaces"]["state-cli"]["started"], "2026-12-11")
        self.assertEqual(clock["clock_repositories"], {
            "workflow-manager": {"root_commit": "aa5bbdb011096c58f3ca79e3ac80c24a13debc38"},
            "workflow-controller": {"root_commit": "9824ca2ac393031eddea2288ca7cceb565386d1e"}})
        for later in ("generator", "fingerprint-cli", "backlog", "retention"):
            self.assertIsNone(clock["surfaces"][later]["started"])
        for surf in clock["surfaces"].values():
            self.assertEqual((surf["resets"], surf["decisions"]), ([], []))

    def test_surface_of(self):
        self.assertEqual(shadow.surface_of(self.rec("protocol", "verify", "identical")), "protocol")
        self.assertEqual(shadow.surface_of(self.rec("state", "--acceptance-gate", "identical")), "state-cli")
        self.assertEqual(shadow.surface_of(self.rec("none", "backlog status", "not-ported")), "backlog")
        self.assertEqual(shadow.surface_of(self.rec("none", "fingerprint --resolve-feedback-path", "not-ported")),
                         "fingerprint-cli")

    def test_synthetic_write_is_evidence_only_and_does_not_dirty_clock(self):
        counted = self.rec("protocol", "verify", "identical")
        synthetic = self.rec("protocol", "verify", "DIFF", mode="synthetic-write")
        synthetic["write"] = {"classification": "port-error"}
        clock = shadow.load_clock(self.clock)
        self.assertIsNone(shadow.evidence_reason(counted, clock["clock_repositories"], "2026-12-11"))
        self.assertEqual(shadow.evidence_reason(synthetic, clock["clock_repositories"], "2026-12-11"),
                         "synthetic-write")
        surface = shadow.surface_summary([counted, synthetic], clock, datetime.date(2026, 12, 25),
                                         {"ok": True})["protocol"]
        self.assertEqual(surface["status"], "clean")
        self.assertEqual(surface["counted"]["classes"], {"identical": 1})
        self.assertEqual(surface["evidence_only"]["reasons"]["synthetic-write"], {"DIFF": 1})

    def test_only_ported_release_rows_count(self):
        recs = [self.rec("protocol", "next-action --work-item", "identical", "a", "IMPLEMENTING", mode="live"),
                self.rec("protocol", "next-action --work-item", "identical", "a", "MILESTONE_COMPLETE"),
                self.rec("state", "--acceptance-gate", "identical", "a", "MILESTONE_COMPLETE"),
                self.rec("protocol", "verify", "older-release", installed_release="2.29.21"),
                self.rec("protocol", "verify", "older-release", target="workflow-controller",
                         installed_release="2.29.3", root_commits=["9824ca2ac393031eddea2288ca7cceb565386d1e"]),
                self.rec("protocol", "verify", "DIFF", installed_release="2.30.0"),
                self.rec("protocol", "verify", "DIFF", cpython="3.13.5"),
                self.rec("protocol", "verify", "identical", target="workflow"),
                self.rec("protocol", "verify", "identical", run="20261210T000000Z")]
        self.write_ledger(recs)
        code, report = self.summary()
        self.assertEqual(code, 0)
        p = report["surfaces"]["protocol"]
        self.assertEqual(p["days_since_start"], 14)
        self.assertEqual(p["status"], "clean")
        self.assertEqual(p["counted"]["calls"], 2)
        self.assertEqual(p["counted"]["classes"], {"identical": 2})
        self.assertEqual((p["counted"]["items_through_complete"], p["counted"]["unexplained_diffs"]), (1, 0))
        self.assertEqual(p["evidence_only"]["calls"], 6)
        self.assertEqual(p["evidence_only"]["unexplained_diffs"], 2)
        self.assertEqual(set(p["evidence_only"]["reasons"]),
                         {"older-release", "newer-release", "cpython-3.13.5", "evidence-repository",
                          "before-clock-start"})
        self.assertEqual(p["repositories"]["workflow-controller"]["counted"], 0)
        self.assertEqual(p["repositories"]["workflow-controller"]["installed_releases"], ["2.29.3"])
        self.assertEqual(len(p["no_clock_evidence"]), 1)
        self.assertIn("workflow-controller adds no clock evidence", p["no_clock_evidence"][0])
        self.assertEqual(p["live_days_per_week"], {"workflow-manager": {"2026-W50": 1}})
        s = report["surfaces"]["state-cli"]
        self.assertEqual((s["counted"]["calls"], s["counted"]["items_through_complete"]), (1, 0))
        b = report["surfaces"]["backlog"]
        self.assertEqual((b["clock_start"], b["days_since_start"], b["counted"]["calls"], b["status"]),
                         (None, None, 0, "not-started"))

    def test_unexplained_diff_blocks_a_clean_clock(self):
        ledger = self.write_ledger([self.rec("protocol", "verify", "identical"),
                                    self.rec("protocol", "next-action", "DIFF"), self.state_row()])
        code, report = self.summary()
        self.assertEqual(code, 1)
        self.assertEqual(report["surfaces"]["protocol"]["status"], "NOT CLEAN: 1 unexplained DIFF")
        code, _, err = self.decide(ledger, 2, "not-a-port-error", reason="defect:wf-123, frozen Python")
        self.assertEqual(code, 0, err)
        code, report = self.summary()
        p = report["surfaces"]["protocol"]
        self.assertEqual((code, p["status"], p["decisions"], p["resets"]), (0, "clean", 1, 0))
        self.assertEqual(p["counted"]["classes"], {"identical": 1, "DIFF (not-a-port-error)": 1})
        self.assertEqual(p["clock_start"], "2026-12-11")

    def test_reset_restarts_only_its_surface(self):
        ledger = self.write_ledger([self.rec("protocol", "verify", "identical"),
                                    self.rec("protocol", "next-action", "DIFF", run="20261214T000000Z"),
                                    self.rec("state", "--acceptance-gate", "identical", run="20261214T000000Z")])
        code, _, err = self.decide(ledger, 2, None, reason="port error in next-action", date="2026-12-15",
                                   surface="protocol", cmd="reset")
        self.assertEqual(code, 0, err)
        clock = shadow.load_clock(self.clock)
        resets = clock["surfaces"]["protocol"]["resets"]
        self.assertEqual(len(resets), 1)
        self.assertEqual((resets[0]["decision"], resets[0]["date"], resets[0]["line"], resets[0]["row"]["op"]),
                         ("port-error", "2026-12-15", 2, "next-action"))
        raw = ledger.read_text().splitlines()[1]
        self.assertEqual(resets[0]["row_sha256"], shadow.sha256(raw))
        self.assertEqual(clock["surfaces"]["protocol"]["started"], "2026-12-11")
        self.assertEqual(shadow.clock_start(clock["surfaces"]["protocol"]), "2026-12-15")
        self.assertEqual(shadow.clock_start(clock["surfaces"]["state-cli"]), "2026-12-11")
        code, report = self.summary("2026-12-20")
        p, s = report["surfaces"]["protocol"], report["surfaces"]["state-cli"]
        self.assertEqual((p["days_since_start"], p["resets"], p["counted"]["calls"]), (5, 1, 0))
        self.assertEqual(p["evidence_only"]["reasons"]["before-clock-start"], {"identical": 1, "DIFF (port-error)": 1})
        self.assertEqual((s["days_since_start"], s["counted"]["calls"]), (9, 1))

    def test_decide_port_error_is_a_reset(self):
        ledger = self.write_ledger([self.rec("state", "--acceptance-gate", "DIFF")])
        code, _, err = self.decide(ledger, 1, "port-error", reason="wrong gate")
        self.assertEqual(code, 0, err)
        self.assertEqual(shadow.clock_start(shadow.load_clock(self.clock)["surfaces"]["state-cli"]), "2026-12-20")

    def test_python_version_only_on_another_interpreter(self):
        ledger = self.write_ledger([self.rec("protocol", "verify", "DIFF"),
                                    self.rec("protocol", "verify", "DIFF", cpython="3.13.5", item="x")])
        code, _, err = self.decide(ledger, 1, "python-version", reason="dict order")
        self.assertEqual(code, 2)
        self.assertIn("reference CPython", err)
        code, _, err = self.decide(ledger, 2, "python-version", reason="traced to 3.13's json")
        self.assertEqual(code, 0, err)
        self.assertEqual(shadow.load_clock(self.clock)["surfaces"]["protocol"]["decisions"][0]["decision"],
                         "python-version")

    def test_decision_refusals(self):
        ledger = self.write_ledger([self.rec("protocol", "verify", "identical"),
                                    self.rec("protocol", "verify", "older-release", installed_release="2.29.3"),
                                    self.rec("protocol", "verify", "DIFF", run="20261214T000000Z")])
        before = self.clock.read_bytes()
        refusals = [((1, "port-error"), {}), ((2, "port-error"), {}), ((4, "port-error"), {}),
                    ((3, "port-error"), {"surface": "state-cli"}), ((3, "port-error"), {"reason": " "}),
                    ((3, "port-error"), {"date": "2026-12-13"}),   # before the row's run date
                    ((3, "port-error"), {"date": "2026-12-21"}),   # after today
                    ((3, "not-a-port-error"), {"date": "2026-12-21"})]
        for (line, decision), kw in refusals:
            code, _, err = self.decide(ledger, line, decision, **kw)
            self.assertEqual(code, 2, (line, decision, kw))
            self.assertIn("refused", err)
        for cmd_kw in ({"cmd": "reset", "surface": "backlog"}, {"cmd": "reset", "surface": "nope"}):
            code, _, err = self.decide(ledger, 3, None, **cmd_kw)
            self.assertEqual(code, 2, cmd_kw)
        self.assertEqual(self.clock.read_bytes(), before)
        # a second decision on the same row
        self.assertEqual(self.decide(ledger, 3, "port-error", date="2026-12-14")[0], 0)
        for decision in ("port-error", "not-a-port-error"):
            code, _, err = self.decide(ledger, 3, decision)
            self.assertEqual(code, 2)
            self.assertIn("already has a decision", err)

    def test_decision_needs_an_unchanged_indexed_ledger(self):
        loose = self.st / "loose.jsonl"
        loose.write_text(json.dumps(self.rec("protocol", "verify", "DIFF")) + "\n")
        self.assertIn("not an unchanged ledger", self.decide(loose, 1, "port-error")[2])
        ledger = self.write_ledger([self.rec("protocol", "verify", "DIFF")])
        with open(ledger, "a") as f:
            f.write(json.dumps(self.rec("protocol", "verify", "identical")) + "\n")
        self.assertIn("not an unchanged ledger", self.decide(ledger, 1, "port-error")[2])

    def test_integrity_checks(self):
        ledger = self.write_ledger([self.rec("protocol", "verify", "identical"), self.state_row()])
        self.write_ledger([self.rec("protocol", "verify", "identical")], "m.jsonl")
        self.assertEqual(self.summary()[0], 0)
        ledger.unlink()                                    # a dropped ledger
        code, report = self.summary()
        self.assertEqual(code, 1)
        self.assertIn("missing", report["integrity"]["problems"][0])
        self.assertTrue(report["surfaces"]["protocol"]["status"].startswith("NOT CLEAN"))
        index = self.st / shadow.INDEX_NAME
        lines = index.read_text().splitlines(keepends=True)
        index.write_text("".join(lines[2:]))               # index lines dropped
        code, report = self.summary()
        self.assertIn("hash chain broken", report["integrity"]["problems"][0])
        index.unlink()                                     # no index at all
        code, report = self.summary()
        self.assertEqual((code, report["integrity"]["ok"]), (1, False))
        code, out, _ = quiet(shadow.main, ["summary", str(self.st / "m.jsonl"), "--clock", str(self.clock)])
        self.assertEqual(code, 1)
        self.assertIn("not read through the run index", json.loads(out)["integrity"]["problems"][0])

    def test_reset_does_not_launder_earlier_diffs(self):
        """The reviewer's two-DIFF scenario: a reset dated after both DIFFs covers
        only its own row; the undecided earlier DIFF keeps the surface not clean."""
        ledger = self.write_ledger([self.rec("protocol", "verify", "DIFF", run="20261211T100000Z"),
                                    self.rec("protocol", "verify", "DIFF", run="20261212T100000Z", commit="d" * 40),
                                    self.state_row()])
        self.assertEqual(self.summary("2026-12-20")[1]["surfaces"]["protocol"]["status"],
                         "NOT CLEAN: 2 unexplained DIFF")
        code, _, err = self.decide(ledger, 2, None, reason="port error B", date="2026-12-20", surface="protocol",
                                   cmd="reset")
        self.assertEqual(code, 0, err)
        self.write_ledger([self.rec("protocol", "verify", "identical", run="20261221T100000Z"),
                           self.state_row(run="20261221T100000Z")], "l2.jsonl", run="r2")
        code, report = self.summary("2026-12-22")
        p = report["surfaces"]["protocol"]
        self.assertEqual(code, 1)
        self.assertEqual(p["clock_start"], "2026-12-20")
        self.assertEqual(p["status"], "NOT CLEAN: 1 unexplained DIFF (1 before the last reset)")
        self.assertEqual((p["unexplained_diffs"], p["counted"]["unexplained_diffs"]), (1, 0))
        self.assertEqual(p["unexplained_before_reset"][0]["line"], 1)
        self.assertEqual(p["evidence_only"]["unexplained_diffs"], 0)
        code, _, err = self.decide(ledger, 1, "not-a-port-error", reason="defect:wf-1", today="2026-12-22")
        self.assertEqual(code, 0, err)
        code, report = self.summary("2026-12-22")
        self.assertEqual((code, report["surfaces"]["protocol"]["status"]), (0, "clean"))

    def test_same_day_reset_does_not_launder_earlier_diffs(self):
        ledger = self.write_ledger([self.rec("state", "--acceptance-gate", "DIFF", run="20261211T100000Z"),
                                    self.rec("state", "--acceptance-gate", "DIFF", run="20261212T100000Z", item="b"),
                                    self.rec("protocol", "verify", "identical", run="20261213T100000Z"),
                                    self.state_row(run="20261213T100000Z")])
        self.assertEqual(self.decide(ledger, 2, "port-error", date="2026-12-12")[0], 0)
        code, report = self.summary("2026-12-14")
        s = report["surfaces"]["state-cli"]
        self.assertEqual((code, s["status"]), (1, "NOT CLEAN: 1 unexplained DIFF (1 before the last reset)"))

    def test_decision_keyed_by_ledger_position(self):
        """A decision covers its own ledger row, not a byte-identical row elsewhere."""
        diff = self.rec("protocol", "next-action", "DIFF")
        a = self.write_ledger([self.rec("protocol", "verify", "identical", commit="1" * 40), diff], "a.jsonl", "ra")
        self.write_ledger([self.rec("protocol", "verify", "identical", commit="2" * 40), diff], "b.jsonl", "rb")
        self.assertEqual(self.decide(a, 2, "not-a-port-error")[0], 0)
        entry = shadow.load_clock(self.clock)["surfaces"]["protocol"]["decisions"][0]
        self.assertEqual(entry["ledger_sha256"], shadow.sha256(b"".join(shadow.ledger_lines(a))))
        self.assertEqual(self.summary()[1]["surfaces"]["protocol"]["status"], "NOT CLEAN: 1 unexplained DIFF")

    def test_today_is_not_a_command_line_option(self):
        ledger = self.write_ledger([self.rec("protocol", "verify", "DIFF")])
        base = ["--state-dir", str(self.st), "--clock", str(self.clock)]
        for argv in (["decide", *base, "--ledger", str(ledger), "--line", "1", "--reason", "x",
                      "--decision", "not-a-port-error", "--date", "2030-01-01", "--today", "2030-01-01"],
                     ["summary", *base, "--today", "2030-01-01"]):
            with self.assertRaises(SystemExit):
                quiet(shadow.main, argv)
        code, _, err = quiet(shadow.main, ["decide", *base, "--ledger", str(ledger), "--line", "1", "--reason", "x",
                                           "--decision", "not-a-port-error", "--date", "2030-01-01"])
        self.assertEqual(code, 2)
        self.assertIn("after today", err)

    def test_unknown_repository(self):
        recs = [self.rec("protocol", "verify", "identical", root_commits=["f" * 40]),
                self.state_row(root_commits=[])]
        self.write_ledger(recs)
        code, report = self.summary()
        p = report["surfaces"]["protocol"]
        self.assertEqual((code, p["status"], p["counted"]["calls"]), (1, "no clock evidence", 0))
        self.assertEqual(p["evidence_only"]["reasons"], {"unknown-repository": {"identical": 1}})

    def test_classification_never_resets(self):
        """A run records DIFFs but never touches the clock file."""
        before = shadow.CLOCK_FILE.read_bytes()
        shadow.classify(res(b"a"), res(b"b"), "protocol", CTX)
        self.assertEqual(shadow.CLOCK_FILE.read_bytes(), before)


class Runs(unittest.TestCase):
    """Runs of stub front ends against a clock repository on the ported release
    (a clock file pinning the stub target's root commit)."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.target = stub_target(self.root / "repos" / "workflow-manager")
        clock = json.loads(shadow.CLOCK_FILE.read_text())
        clock["clock_repositories"] = {"workflow-manager": {"root_commit": shadow.root_commits(self.target)[0]}}
        self.clock = self.root / "clock.json"
        self.clock.write_text(json.dumps(clock))
        self.pin = make_pin(self.root / "pin", STUB % "same", ECHO)
        self.diffpin = make_pin(self.root / "pin-diff", STUB % "rust-different", ECHO)
        self.st = self.root / "state"

    def tearDown(self):
        self.tmp.cleanup()

    def run_argv(self, pin=None, clock=True, *extra):
        return ["run", "--target", str(self.target), "--rust", str(pin or self.pin), "--scratch",
                str(self.root / "sc"), "--state-dir", str(self.st), "--last", "5", "--python", sys.executable,
                *(["--clock", str(self.clock)] if clock else []), *extra]

    def summary(self, *extra, clock=True):
        code, out, _ = quiet(shadow.main, ["summary", "--state-dir", str(self.st),
                                           *(["--clock", str(self.clock)] if clock else []), *extra])
        return code, json.loads(out)

    def interrupted_run(self, *extra):
        real = shadow.replay_checkout

        def dying(*a, **k):
            out = real(*a, **k)
            raise KeyboardInterrupt            # the run is killed after its rows are written
        with mock.patch.object(shadow, "replay_checkout", dying), self.assertRaises(KeyboardInterrupt):
            quiet(shadow.main, self.run_argv(self.diffpin, True, *extra))
        started = [e for e in shadow.read_index(self.st)[0] if e["event"] == "started"]
        return started[-1]["run"]

    def undecided_diffs(self, report):
        return sum(s["unexplained_diffs"] + s["evidence_only"]["unexplained_diffs"]
                   for s in report["surfaces"].values())

    def test_interrupted_run_is_open_until_abandoned(self):
        """The reviewer's probe: a run on a fresh ledger dies after writing DIFF
        rows. summary fails until the run is acknowledged, and its DIFFs stay
        unexplained until each is decided."""
        self.assertEqual(quiet(shadow.main, self.run_argv())[0], 0)
        fresh = self.st / "fresh.jsonl"
        run = self.interrupted_run("--ledger", str(fresh))
        diffs = [r for r in shadow.read_ledger(fresh) if r["class"] == "DIFF"]
        self.assertTrue(diffs)
        self.assertEqual(len(list((self.st / "workflow-manager-diffs").iterdir())), len(diffs))
        code, report = self.summary()
        self.assertEqual((code, report["integrity"]["ok"], report["integrity"]["open_runs"]), (1, False, [run]))
        self.assertIn("did not finish", " ".join(report["integrity"]["problems"]))
        self.assertTrue(all(s["status"].startswith(("NOT CLEAN", "not-started")) for s in report["surfaces"].values()))
        # no second run on an open ledger
        code, _, err = quiet(shadow.main, self.run_argv(None, True, "--ledger", str(fresh)))
        self.assertEqual(code, 2)
        self.assertIn("did not finish", err)
        # the acknowledgement needs a reason, and only the run and the reason
        base = ["decide", "--state-dir", str(self.st), "--abandon-run", run]
        self.assertEqual(quiet(shadow.main, base + ["--reason", " "])[0], 2)
        self.assertEqual(quiet(shadow.main, base + ["--reason", "x", "--ledger", str(fresh)])[0], 2)
        self.assertEqual(quiet(shadow.main, base[:3] + ["--abandon-run", "nope", "--reason", "x"])[0], 2)
        code, out, err = quiet(shadow.main, base + ["--reason", "killed by the timeout"])
        self.assertEqual(code, 0, err)
        self.assertIn("refused", quiet(shadow.main, base + ["--reason", "again"])[2])
        abandoned = shadow.read_index(self.st)[0][-1]
        self.assertEqual((abandoned["event"], abandoned["reason"]), ("abandoned", "killed by the timeout"))
        self.assertEqual(abandoned["diff_lines"], [r["_line"] for r in diffs])
        code, report = self.summary()
        self.assertTrue(report["integrity"]["ok"], report["integrity"]["problems"])
        self.assertEqual((code, report["integrity"]["abandoned_runs"]), (1, [run]))
        self.assertEqual(self.undecided_diffs(report), len(diffs))
        for r in diffs:
            code, _, err = quiet(shadow.main, ["decide", "--state-dir", str(self.st), "--ledger", str(fresh),
                                               "--line", str(r["_line"]), "--decision", "not-a-port-error",
                                               "--reason", "stub difference", "--clock", str(self.clock)])
            self.assertEqual(code, 0, err)
        code, report = self.summary()
        self.assertEqual(self.undecided_diffs(report), 0)
        if shadow.cpython_key(shadow.cpython_version(sys.executable)) == shadow.REFERENCE_CPYTHON:
            self.assertEqual((code, report["surfaces"]["protocol"]["status"]), (0, "clean"))

    def test_abandon_refuses_a_rewritten_ledger(self):
        self.assertEqual(quiet(shadow.main, self.run_argv())[0], 0)
        run = self.interrupted_run()
        ledger = self.st / "workflow-manager.jsonl"
        ledger.write_text("".join(ledger.read_text().splitlines(keepends=True)[:3]))
        code, _, err = quiet(shadow.main, ["decide", "--state-dir", str(self.st), "--abandon-run", run,
                                           "--reason", "x"])
        self.assertEqual(code, 2)
        self.assertIn("no longer starts with", err)

    def abandon(self, run):
        return quiet(shadow.main, ["decide", "--state-dir", str(self.st), "--abandon-run", run, "--reason", "killed"])

    def open_started(self):
        return [e for e in shadow.read_index(self.st)[0] if e["event"] == "started"][-1]

    def run_dirs(self, run):
        return shadow.diff_dirs_by_run(self.st).get(run, [])

    def test_abandon_refuses_rows_cut_below_the_diff_evidence(self):
        """The reviewer's probe3b: an interrupted run's rows truncated back to its
        start, or only its DIFF rows deleted, then abandoned."""
        for cut in ("truncate-to-start", "drop-diff-rows"):
            with self.subTest(cut=cut):
                shutil.rmtree(self.st, ignore_errors=True)
                self.assertEqual(quiet(shadow.main, self.run_argv())[0], 0)
                fresh = self.st / "fresh.jsonl"
                run = self.interrupted_run("--ledger", str(fresh))
                n = self.open_started()["rows_before"]
                lines = shadow.ledger_lines(fresh)
                self.assertTrue(self.run_dirs(run))
                kept = lines[:n] if cut == "truncate-to-start" else \
                    lines[:n] + [x for x in lines[n:] if json.loads(x)["class"] != "DIFF"]
                fresh.write_bytes(b"".join(kept))
                code, _, err = self.abandon(run)
                self.assertEqual(code, 2)
                self.assertIn("disagree", err)
                self.assertIn("no DIFF row of run %s" % run, err)
                self.assertEqual(self.summary()[0], 1)
                self.assertEqual(self.open_started()["run"], run)

    def test_partial_last_row_over_8kib(self):
        """A writer killed inside a row longer than the 8 KiB buffer leaves a
        partial last line. Abandon refuses it; cutting whole rows back to the
        run's start is refused; cutting only the partial line is accepted."""
        self.assertEqual(quiet(shadow.main, self.run_argv())[0], 0)
        fresh = self.st / "fresh.jsonl"
        real = shadow.replay_checkout

        def dying(meta, clone, scratch, items, phases, python, rust_dir, ledger, diffs):
            real(meta, clone, scratch, items, phases, python, rust_dir, ledger, diffs)
            row = json.dumps(dict(json.loads(shadow.ledger_lines(fresh)[-1]), detail="x" * 20000))
            ledger.write(row[:9000])           # the first buffer of a long row, then the kill
            ledger.flush()
            raise KeyboardInterrupt
        with mock.patch.object(shadow, "replay_checkout", dying), self.assertRaises(KeyboardInterrupt):
            quiet(shadow.main, self.run_argv(self.diffpin, True, "--ledger", str(fresh)))
        run, n = self.open_started()["run"], self.open_started()["rows_before"]
        data = fresh.read_bytes()
        self.assertGreater(len(data) - data.rfind(b"\n") - 1, 8192)
        code, _, err = self.abandon(run)
        self.assertEqual(code, 2)
        self.assertIn("partial row", err)
        diffs = sum(json.loads(x)["class"] == "DIFF" for x in shadow.ledger_lines(fresh)[n:-1])
        self.assertTrue(diffs)
        # `head -n <rows_before>` drops whole rows with their DIFFs: refused
        fresh.write_bytes(b"".join(shadow.ledger_lines(fresh)[:n]))
        self.assertIn("disagree", self.abandon(run)[2])
        # the documented cut: only the bytes after the last newline
        fresh.write_bytes(data[:data.rfind(b"\n") + 1])
        code, _, err = self.abandon(run)
        self.assertEqual(code, 0, err)
        code, report = self.summary()
        self.assertTrue(report["integrity"]["ok"], report["integrity"]["problems"])
        self.assertEqual((code, self.undecided_diffs(report)), (1, diffs))

    def test_last_diff_row_without_its_dir(self):
        """A writer stopped between a DIFF row and its dir: only the run's last
        row may lack one, and its DIFF still counts."""
        self.assertEqual(quiet(shadow.main, self.run_argv())[0], 0)
        fresh = self.st / "fresh.jsonl"
        run = self.interrupted_run("--ledger", str(fresh))
        n = self.open_started()["rows_before"]
        lines = shadow.ledger_lines(fresh)
        diff_lines = [k for k, x in enumerate(lines[n:], n + 1) if json.loads(x)["class"] == "DIFF"]
        # a middle DIFF row's dir gone: refused
        moved = self.root / "moved"
        middle = [d for d in self.run_dirs(run)
                  if json.loads((d / "record.json").read_text()) == json.loads(lines[diff_lines[0] - 1])][0]
        middle.rename(moved)
        code, _, err = self.abandon(run)
        self.assertEqual(code, 2)
        self.assertIn("line %d: a DIFF row of run %s without its diffs dir" % (diff_lines[0], run), err)
        moved.rename(middle)
        # the last row a DIFF without its dir: accepted and recorded
        with open(fresh, "ab") as f:
            f.write(json.dumps(dict(json.loads(lines[diff_lines[0] - 1]), op="last")).encode() + b"\n")
        code, _, err = self.abandon(run)
        self.assertEqual(code, 0, err)
        abandoned = shadow.read_index(self.st)[0][-1]
        self.assertEqual(abandoned["diff_lines_without_dir"], [len(lines) + 1])
        self.assertEqual(abandoned["diff_lines"], diff_lines + [len(lines) + 1])
        code, report = self.summary()
        self.assertTrue(report["integrity"]["ok"], report["integrity"]["problems"])
        self.assertEqual(self.undecided_diffs(report), len(diff_lines) + 1)

    def test_summary_cross_checks_diff_dirs(self):
        """Every finished run's diffs dirs must match its DIFF rows one to one."""
        self.assertEqual(quiet(shadow.main, self.run_argv())[0], 0)
        self.assertEqual(quiet(shadow.main, self.run_argv(self.diffpin))[0], 1)
        fin = shadow.read_index(self.st)[0][-1]
        dirs = self.run_dirs(fin["run"])
        self.assertEqual(len(dirs), len(fin["diff_lines"]))
        self.assertTrue(self.summary()[1]["integrity"]["ok"])
        moved = self.root / "moved"
        dirs[0].rename(moved)                                  # a dir gone
        code, report = self.summary()
        self.assertEqual((code, report["integrity"]["ok"]), (1, False))
        self.assertIn("without its diffs dir", " ".join(report["integrity"]["problems"]))
        moved.rename(dirs[0])
        extra = dirs[0].parent / (fin["run"] + "-9999")      # a stray dir with the run's id
        shutil.copytree(dirs[0], extra)
        code, report = self.summary()
        self.assertEqual((code, report["integrity"]["ok"]), (1, False))
        self.assertIn("9999: no DIFF row of run", " ".join(report["integrity"]["problems"]))
        shutil.rmtree(extra)
        rec = dirs[0] / "record.json"                          # an edited record
        rec.write_text(json.dumps(dict(json.loads(rec.read_text()), op="other")))
        self.assertFalse(self.summary()[1]["integrity"]["ok"])

    def test_expect_head_must_be_a_sha256(self):
        self.assertEqual(quiet(shadow.main, self.run_argv())[0], 0)
        head = shadow.read_index(self.st)[2][-1]
        for bad in ("", head.upper(), head[:-1], head + "0", " " + head[1:]):
            code, out, err = quiet(shadow.main, ["summary", "--state-dir", str(self.st), "--clock", str(self.clock),
                                                 "--expect-head", bad])
            self.assertEqual((code, out), (2, ""), bad)
            self.assertIn("64 lowercase hex digits", err)
        self.assertTrue(self.summary("--expect-head", head)[1]["integrity"]["ok"])

    def test_diff_dir_of_an_unknown_run(self):
        self.assertEqual(quiet(shadow.main, self.run_argv())[0], 0)
        (self.st / "workflow-manager-diffs" / "20261211T000000Z-abcdef-0000").mkdir(parents=True)
        code, report = self.summary()
        self.assertEqual(code, 1)
        self.assertIn("no run 20261211T000000Z-abcdef in the index", " ".join(report["integrity"]["problems"]))

    def test_a_clock_name_with_another_root_is_evidence_only(self):
        """The reviewer's probe R1: a repository in a directory named like a clock
        repository does not count unless its root commit is the pinned one."""
        code, out, _ = quiet(shadow.main, self.run_argv(None, False))
        self.assertEqual(code, 0)
        code, report = self.summary(clock=False)
        p = report["surfaces"]["protocol"]
        self.assertEqual((code, p["status"], p["counted"]["calls"]), (1, "no clock evidence", 0))
        self.assertEqual(set(p["evidence_only"]["reasons"]), {"unknown-repository"})
        self.assertTrue(all(r["root_commits"] == shadow.root_commits(self.target)
                            for r in shadow.read_ledger(self.st / "workflow-manager.jsonl")))

    def test_expect_head(self):
        """The tail of the index is checked against a head recorded elsewhere."""
        code, out, _ = quiet(shadow.main, self.run_argv())
        head1 = run_json(out)["index_head"]
        self.assertEqual(head1, shadow.read_index(self.st)[2][-1])
        ledger = self.st / "workflow-manager.jsonl"
        kept = ledger.read_bytes()
        code, out, _ = quiet(shadow.main, self.run_argv(self.diffpin))
        self.assertEqual(code, 1)
        head2 = run_json(out)["index_head"]
        self.assertTrue(self.summary("--expect-head", head2)[1]["integrity"]["ok"])
        # drop the last run's lines and its rows: the chain alone cannot tell
        index = self.st / shadow.INDEX_NAME
        index.write_text("".join(index.read_text().splitlines(keepends=True)[:2]))
        ledger.write_bytes(kept)
        for d in (self.st / "workflow-manager-diffs").iterdir():
            shutil.rmtree(d)
        self.assertTrue(self.summary()[1]["integrity"]["ok"])
        self.assertTrue(self.summary("--expect-head", head1)[1]["integrity"]["ok"])
        code, report = self.summary("--expect-head", head2)
        self.assertEqual((code, report["integrity"]["ok"]), (1, False))
        self.assertIn("expected index head", report["integrity"]["problems"][0])


class BacklogProbes(unittest.TestCase):
    def test_selection_and_synthetic_arguments(self):
        from shadow_writes import backlog_probes
        probes = backlog_probes({"present": True, "next": "ready", "refusal": "idea"})
        self.assertEqual([p.argv for p in probes], [
            ("status",), ("next",), ("check",),
            ("preflight-accept", "ready"), ("accept", "ready"),
            ("accept", "ready", "--release", "1.0.0"),
            ("preflight-accept", "idea"), ("accept", "idea"),
            ("accept", "idea", "--release", "1.0.0"),
            ("generate",), ("generate", "--replace")])
        self.assertEqual(backlog_probes({"present": False}), [])

    def test_stale_roadmap_probe(self):
        from shadow_writes import backlog_probes, digest
        import base64
        probes = backlog_probes({"present": True, "next": None, "refusal": None,
                                 "roadmap": "docs/ROADMAP.md",
                                 "page": base64.b64encode(b"current\n").decode()})
        probe = probes[-1]
        self.assertEqual(probe.argv, ("generate", "--replace"))
        self.assertEqual(probe.stale_roadmap[0], "docs/ROADMAP.md")
        self.assertNotEqual(digest(probe.stale_roadmap[1]), digest(b"current\n"))


class WriteRunRefusals(unittest.TestCase):
    def test_missing_dependencies_refuses_without_scratch_writes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            scratch = root / "scratch"
            scratch.mkdir()
            argv = ["run-writes", "--target", str(root / "target"), "--rust", str(root / "workflow"),
                    "--build-commit", "HEAD", "--scratch", str(scratch), "--state-dir", str(root / "state"),
                    "--last", "1"]
            with mock.patch("shutil.which", return_value=None):
                code, _, err = quiet(shadow.main, argv)
            self.assertEqual(code, 2, err)
            self.assertIn("requires bubblewrap and git", err)
            self.assertEqual(list(scratch.iterdir()), [])


class WriteRuns(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.scripts = self.root / "scripts"
        self.scripts.mkdir()
        self.target = make_repo(self.root / "lane", [{"work_items": {"item": {"phase": "MILESTONE_COMPLETE"}}}])
        self.ledger = self.root / "runs" / "lane.jsonl"
        self.binary = self.root / "workflow"
        self.python_body = """\
from pathlib import Path

def write_record(text):
    record = Path(".ai-review") / "findings"
    record.parent.mkdir()
    record.write_text(text)

def _plan_review_publication_status_cli():
    write_record("record")
    return 0
"""
        (self.scripts / "workflow_state.py").write_text(self.python_body)

    def replay(self, rust_text, *, findings_only=False, sandbox=None, rust_extra=""):
        if sandbox is None:
            bwrap = shutil.which("bwrap")
            if not bwrap:
                self.skipTest("write replay requires bubblewrap")
            trial = subprocess.run([bwrap, "--unshare-all", "--new-session", "--ro-bind", "/", "/",
                                    "--", shutil.which("true")],
                                   stdin=subprocess.DEVNULL, capture_output=True, check=False)
            if trial.returncode:
                self.skipTest("bubblewrap namespaces unavailable: " + trial.stderr.decode().strip())
        self.binary.write_text(f"#!{sys.executable}\n{self.python_body}\nimport sys\n"
                               f"if not {findings_only!r} or sys.argv[2] == '--write-findings-record':\n"
                               f"    write_record({rust_text!r})\nelse:\n    write_record('record')\n"
                               + rust_extra)
        self.binary.chmod(0o755)
        argv = ["run-writes", "--target", str(self.target), "--rust", str(self.binary), "--build-commit", "HEAD",
                "--scratch", str(self.root / "pairs"), "--state-dir", str(self.ledger.parent), "--last", "1",
                "--python", sys.executable]
        which = shutil.which
        with (mock.patch("shadow_writes.frozen_scripts", return_value=self.scripts),
              mock.patch("shadow_writes.shutil.which",
                         side_effect=lambda name: str(sandbox) if sandbox and name == "bwrap" else which(name))):
            code, out, err = quiet(shadow.main, argv)
        self.assertIn(code, (0, 1), out + err)
        self.assertFalse((self.target / ".ai-review/findings").exists())
        self.assertEqual((self.target / ".ai-review/item/f.md").read_text(), "source\n")
        return code, shadow.read_ledger(self.ledger)

    def test_backlog_writes_and_refusal(self):
        bwrap = shutil.which("bwrap")
        if not bwrap:
            self.skipTest("write replay requires bubblewrap")
        trial = subprocess.run([bwrap, "--unshare-all", "--new-session", "--ro-bind", "/", "/",
                                "--", shutil.which("true")], capture_output=True)
        if trial.returncode:
            self.skipTest("bubblewrap namespaces unavailable: " + trial.stderr.decode().strip())
        body = """
import sys
from pathlib import Path
class BacklogError(Exception): pass
def load_declaration(root): return {"file": "backlog", "roadmap": "roadmap"}
def _read_backlog(root, decl):
    return b'', {"items": [{"id": "ready", "status": "next"}, {"id": "idea", "status": "idea"}]}, {}
def select_next(data): return {"item": {"id": "ready"}}
def cli(args):
    if args[0] == "accept" and args[1] == "idea":
        print("refused", file=sys.stderr); return 1
    if args[0] == "accept" or args == ["generate", "--replace"]:
        Path("result").write_text("same")
    print("ok"); return 0
"""
        (self.scripts / "workflow_backlog.py").write_text(body +
            '\nif __name__ == "__main__": sys.exit(cli(sys.argv[1:]))\n')
        (self.target / "backlog").write_text("historical")
        (self.target / shadow.STATE_PATH).write_text(json.dumps({"work_items": {}}))
        git(self.target, "add", "backlog", shadow.STATE_PATH)
        git(self.target, "commit", "-qm", "backlog")
        for planted in (False, True):
            self.binary.write_text(f"#!{sys.executable}\n" +
                (body.replace('write_text("same")', 'write_text("different")') if planted else body) +
                '\nsys.exit(cli(sys.argv[2:]))\n')
            self.binary.chmod(0o755)
            state_dir = self.root / ("planted" if planted else "matching")
            argv = ["run-writes", "--target", str(self.target), "--rust", str(self.binary),
                    "--build-commit", "HEAD", "--scratch", str(self.root / "pairs"),
                    "--state-dir", str(state_dir), "--last", "1", "--python", sys.executable]
            with mock.patch("shadow_writes.frozen_scripts", return_value=self.scripts):
                code, out, err = quiet(shadow.main, argv)
            self.assertEqual(code, int(planted), out + err)
            rows = [r for r in shadow.read_ledger(state_dir / "lane.jsonl") if r["front_end"] == "backlog"]
            accepts = [r for r in rows if r["op"] == "accept"]
            self.assertEqual(len(accepts), 4)
            self.assertTrue(all(r["exit"] == {"python": 1, "rust": 1} and r["class"] == "identical"
                                for r in accepts if r["item"] == "idea"))
            self.assertTrue(all(r["write"]["classification"] == ("port-error" if planted else "pass")
                                for r in accepts if r["item"] == "ready"))
            replacements = [r for r in rows if r["argv"] == ["generate", "--replace"]]
            self.assertEqual(len(replacements), 2)
            self.assertTrue(all(r["write"]["classification"] == ("port-error" if planted else "pass") for r in replacements))
            from shadow_writes import digest
            self.assertEqual(replacements[-1]["write"]["inputs"], [{
                "path": "roadmap", "sha256": digest(b"\n<!-- shadow stale roadmap -->\n")}])
            self.assertNotEqual(replacements[-1]["write"]["tree_before"],
                                replacements[-1]["write"]["tree_after"]["python"])
            summary = json.loads(next(state_dir.glob("*.summary.json")).read_text())
            self.assertEqual(summary["write_operations"]["generate"]["tree_changed"], 2)

    def test_equal_writes_from_independent_checkouts(self):
        code, records = self.replay("record")
        self.assertEqual(code, 0)
        self.assertEqual([r["write"]["classification"] for r in records], ["pass", "pass"])
        for r in records:
            write = r["write"]
            self.assertEqual(write["tree_after"]["python"], write["tree_after"]["rust"])
            self.assertNotEqual(write["tree_before"], write["tree_after"]["python"])
            self.assertEqual(write["head_moved"], {"python": False, "rust": False})
        summary = json.loads(next(self.ledger.parent.glob("*.summary.json")).read_text())
        self.assertEqual(summary["write_operations"], {
            "--write-findings-record": {"tree_changed": 1, "head_moved": 0},
            "--commit-gate-policy-floor": {"tree_changed": 1, "head_moved": 0},
        })

    def test_sandbox_failure_on_both_sides_is_a_diff(self):
        sandbox = self.root / "bwrap"
        for label, probe in {
            "bubblewrap failed": 'start(); sys.exit("bwrap: launch failed")',
            "bubblewrap did not report a child start": "sys.exit(0)",
        }.items():
            with self.subTest(label=label):
                sandbox.write_text(f"""#!{sys.executable}
import os
import sys

def start():
    fd = int(sys.argv[sys.argv.index("--info-fd") + 1])
    os.write(fd, b'{{"child-pid": 123}}')

if sys.argv[-2:] == ["rev-parse", "--git-dir"]:
    start()
    print(".git")
else:
    {probe}
""")
                sandbox.chmod(0o755)
                code, rows = self.replay("record", sandbox=sandbox)
                self.assertEqual(code, 1)
                for row in rows[-2:]:
                    self.assertEqual(row["class"], "DIFF")
                    self.assertEqual(row["write"]["classification"], "port-error")
                    self.assertEqual(row["abnormal"], {"python": label, "rust": label})

    def test_git_config_change_is_a_diff(self):
        code, records = self.replay("record", rust_extra="""
with Path(".git/config").open("a") as config:
    config.write("\\n[shadow]\\n    replay = true\\n")
""")
        self.assertEqual(code, 1)
        for row in records:
            self.assertEqual(row["write"]["classification"], "port-error")
            self.assertEqual(row["abnormal"], {"python": None, "rust": "scratch clone Git configuration changed"})
            self.assertEqual(row["write"]["tree_after"]["python"], row["write"]["tree_after"]["rust"])

    def test_summary_counts_head_moves_on_either_side(self):
        code, records = self.replay("record", rust_extra="""
import subprocess
subprocess.run(["git", "commit", "-qm", "test", "--allow-empty"], check=True)
""")
        self.assertEqual(code, 1)
        for row in records:
            self.assertEqual(row["write"]["head_moved"], {"python": False, "rust": True})
        summary = json.loads(next(self.ledger.parent.glob("*.summary.json")).read_text())
        self.assertEqual(summary["write_operations"], {
            "--write-findings-record": {"tree_changed": 1, "head_moved": 1},
            "--commit-gate-policy-floor": {"tree_changed": 1, "head_moved": 1},
        })

    def test_planted_tree_difference_is_port_error(self):
        code, records = self.replay("different record")
        self.assertEqual(code, 1)
        for r in records:
            self.assertEqual(r["class"], "DIFF")
            self.assertEqual(r["write"]["classification"], "port-error")
            self.assertIn("files: .ai-review/findings content differs", r["detail"])
            self.assertEqual(r["exit"], {"python": 0, "rust": 0})
            self.assertEqual(r["sha256"]["python"], r["sha256"]["rust"])

    def test_registered_divergence_requires_both_pinned_results(self):
        from shadow_writes import registered_pins

        parity = shadow.parity
        case_id, defect_id = "s2a-test-fixture", "TEST-DIVERGENCE"
        directory = self.root / "cases" / case_id
        directory.mkdir(parents=True)
        register = self.root / "defects.toml"
        register.write_text(f'[[defect]]\nid = "{defect_id}"\nkind = "divergence"\n'
                            f'description = "Test of a pinned D-009 divergence"\ncases = ["{case_id}"]\n')
        (directory / "case.json").write_text(json.dumps({
            "id": case_id, "kind": "cli", "defect": defect_id,
            "argv": {"python": ["python3", "--write-findings-record", "item"],
                     "rust": ["workflow", "state", "--write-findings-record", "item"]},
        }))
        with mock.patch.object(parity, "DEFECTS_FILE", register), mock.patch.object(parity, "CASES_DIR", directory.parent):
            self.addCleanup(registered_pins.cache_clear)
            registered_pins.cache_clear()
            case = parity.Case(directory)
            for exp, text in ((case.expected, b"record"), (case.expected_rust, b"pinned")):
                parity.write_expected(case, {**res(),
                    "root": str(self.root), "deleted": [],
                    "files": {".ai-review/findings": {"type": "file", "exec": False, "data": text}},
                }, exp)
            code, rows = self.replay("pinned", findings_only=True)
            self.assertEqual(code, 0)
            self.assertEqual(rows[0]["class"], "DIFF")
            self.assertEqual(rows[0]["write"]["classification"], f"defect:{defect_id}")
            self.assertEqual(rows[0]["write"]["case"], case_id)
            self.assertEqual(shadow.shown_class(rows[0], {}), f"DIFF (defect:{defect_id})")
            code, rows = self.replay("unpinned", findings_only=True)
            self.assertEqual(code, 1)
            self.assertEqual(rows[-2]["write"]["classification"], "port-error")

    def test_generator_uses_legal_phase_and_stable_evidence(self):
        from shadow_writes import plan

        commit = "b" * 40
        items = {
            "review": {"phase": "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "governing_workflow_version": "2.2"},
            "ready": {"phase": "AWAITING_FUNCTIONAL_REVIEW", "governing_workflow_version": "2.2",
                      "reviewed_implementation_head": "a" * 40},
            "complete": {"phase": "MILESTONE_COMPLETE"},
        }
        args = (items, list(items), commit, "2026-12-17T00:00:00Z", "example/project")
        calls = list(plan(*args))
        self.assertEqual(calls, list(plan(*args)))
        self.assertEqual([p.op for p in calls], [
            "record-external-result", "--satisfy-acceptance", "record-external-result",
            "record-external-result", "--write-findings-record", "--commit-gate-policy-floor",
        ])
        self.assertEqual(calls[0].verdict, ("plan", True))
        self.assertEqual(json.loads(calls[2].payload)["head"], "a" * 40)
        self.assertEqual(json.loads(calls[3].payload)["forge"]["queried_commit"], "a" * 40)


class WriteClockComparison(unittest.TestCase):
    def test_clock_precision_difference_is_a_diff(self):
        from shadow_writes import classify

        def result(stamp):
            return dict(res(json.dumps({"time": stamp}).encode()), clock=(1797465600, 1797465602),
                        root="/replay", repo="/repo", deleted=[], files={}, git=(b"head", b"index"))

        use = shadow.parity.parse_use("s2a", {"name": "utc-now", "where": "stdout:$.time"})
        py = result("2026-12-17T00:00:00Z")
        rs = result("2026-12-17T00:00:00.123456Z")
        self.assertEqual(classify(shadow, py, rs, [use])[0], "DIFF")

    def test_floor_commit_clock_normalization_preserves_commit_metadata(self):
        from shadow_writes import Probe, classify, normalizer_uses

        path = shadow.STATE_PATH

        def floor(second, subject):
            stamp = f"2026-12-17T00:00:0{second}Z"
            state = json.dumps({"gate_policy_floor": {"recorded_at": stamp}}).encode()
            blob = str(second).encode() * 40
            head = str(second + 2).encode() * 40
            return dict(
                res(json.dumps({"commit": head.decode(), "recovered": False}).encode()),
                root="/tmp/replay", repo="/repo", clock=(1797465600, 1797465602), deleted=[],
                files={path: {"type": "file", "exec": False, "mode": 0o644, "data": state}},
                git=(head, b"100644 " + blob + b" 0\t" + path.encode() + b"\0"),
                floor_commit=(subject, b"100644 blob " + blob + b"\t" + path.encode() + b"\0", blob),
            )

        probe = Probe("state", "item", ("--commit-gate-policy-floor", "item"))
        uses = normalizer_uses(shadow, probe)
        py, rs = floor(0, b"floor"), floor(1, b"floor")
        self.assertEqual(classify(shadow, py, rs, uses)[-1], "normalizer:utc-now")
        self.assertEqual(classify(shadow, py, floor(1, b"wrong subject"), uses)[-1], "port-error")
        rs["clock"] = (1797465598, 1797465599)
        self.assertEqual(classify(shadow, py, rs, uses)[-1], "port-error")


# ------------------------------------------------------------------ S3: step replay

import shadow_steps  # noqa: E402


class FakeCommit(shadow_steps.Commit):
    """A commit for the mapping, without git: trailers, paths and both states."""

    def __init__(self, trailers=(), state=None, parent_state=None, paths=(shadow.STATE_PATH,), message="s",
                 parents=("p" * 40,)):
        self.sha, self.parents, self.subject = "c" * 40, list(parents), message.split("\n")[0]
        self.message, self.committed_at = message, "2026-12-01T10:00:00+01:00"
        self.trailers, self.state, self.parent_state, self.paths = list(trailers), state, parent_state, list(paths)


def items(**entries):
    return {"work_items": entries}


WI = ("Workflow-Work-Item", "wi")
TA = ("Workflow-Technical-Approval", "a" * 64)
PA = ("Workflow-Plan-Approval", "b" * 64)
GSB = ("Workflow-Gate-Satisfied-By", "policy:abc")


def approval(record_key, confirmation, phase="AWAITING_FUNCTIONAL_REVIEW"):
    return items(wi={"phase": phase, "last_transition": "2026-12-01T09:00:00Z",
                     record_key: {"user_confirmation": confirmation,
                                  "approved_review_content_id": ("b" if record_key == "plan_approval" else "a") * 64}})


class StepMapping(unittest.TestCase):
    table = shadow_steps.load_map()

    def mapped(self, commit):
        row, wi, candidates, reason = shadow_steps.map_commit(commit, self.table)
        return (shadow_steps.label(row) if row else None), wi, candidates, reason

    def test_table_covers_every_catalogue_name(self):
        names = {r["name"] for r in self.table}
        self.assertEqual(len(names), 56)
        rows = {re.match(r"A2-INV 2.1 #(\d+)", r["inventory"])[1] for r in self.table}
        self.assertEqual(rows, {str(n) for n in range(1, 59)})   # 58 catalogue rows; row 56 holds two steps
        self.assertEqual(len({(r["name"], r.get("stage")) for r in self.table}), len(self.table))
        for row in self.table:
            if row["commits"] and not row.get("resumes"):
                self.assertTrue(row.get("match") and row.get("inputs"), row["name"])
            if not row["commits"]:
                self.assertNotIn("match", row, row["name"])

    def test_policy_and_human_approvals(self):
        parent = items(wi={"phase": "AWAITING_LOCAL_IMPLEMENTATION_REVIEW"})
        policy = FakeCommit([TA, WI, GSB], approval("technical_approval", "policy:abc"), parent)
        self.assertEqual(self.mapped(policy)[:2], ("gate satisfy --stage implementation", "wi"))
        human = FakeCommit([TA, WI], approval("technical_approval", "approve wi implementation"), parent)
        self.assertEqual(self.mapped(human)[:2], ("gate approve --stage implementation", "wi"))
        plan = FakeCommit([PA, WI], approval("plan_approval", "approve wi plan", "IMPLEMENTING"), items())
        row = shadow_steps.map_commit(plan, self.table)[0]
        argv, why = shadow_steps.reconstruct(shadow, None, plan, row, "wi", self.table)
        self.assertEqual(argv, ["gate", "approve", "--work-item", "wi", "--stage", "plan",
                                "--confirmation", "approve wi plan"])
        self.assertEqual(shadow_steps.replay_now(plan, "wi"), ("2026-12-01T09:00:00Z", "last_transition"))

    def test_inconsistent_policy_trailer_is_unmapped(self):
        # A policy record committed without the Gate-Satisfied-By trailer: neither row matches.
        commit = FakeCommit([PA, WI], approval("plan_approval", "policy:abc", "IMPLEMENTING"), items())
        label, _, candidates, reason = self.mapped(commit)
        self.assertIsNone(label)
        self.assertEqual(candidates, [])
        self.assertIn("Workflow-Plan-Approval", reason)

    def test_applying_review_feedback_entry_is_told_apart_by_source_phase(self):
        entered = items(wi={"phase": "APPLYING_REVIEW_FEEDBACK", "state_revision": 4, "last_transition": "t2"})
        for source, step in (("AWAITING_LOCAL_IMPLEMENTATION_REVIEW", "review record-local --stage implementation"),
                             ("AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
                              "review ingest-manual --stage implementation"),
                             ("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "review apply-begin")):
            commit = FakeCommit([WI], entered, items(wi={"phase": source, "state_revision": 3, "last_transition": "t1"}))
            self.assertEqual(self.mapped(commit)[:3], (step, "wi", [step]), source)
        other = FakeCommit([WI], entered, items(wi={"phase": "IMPLEMENTING"}))
        self.assertIsNone(self.mapped(other)[0])

    def test_apply_begin_changes_only_phase_revision_and_transition(self):
        parent = {"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "state_revision": 3, "last_transition": "t1"}
        entered = dict(parent, phase="APPLYING_REVIEW_FEEDBACK", state_revision=4, last_transition="t2")
        self.assertEqual(self.mapped(FakeCommit([WI], items(wi=entered), items(wi=parent)))[0],
                         "review apply-begin")
        wider = FakeCommit([WI], items(wi=dict(entered, optional_findings=[{"id": "x"}])), items(wi=parent))
        self.assertIsNone(self.mapped(wider)[0])
        # A REVISE record also changes the review ledger and counters, so record-local carries no key check.
        local_parent = dict(parent, phase="AWAITING_LOCAL_IMPLEMENTATION_REVIEW")
        revise = FakeCommit([WI], items(wi=dict(entered, optional_findings=[{"id": "x"}],
                                                review_round_counts={"implementation": {"local": 1}})),
                            items(wi=local_parent))
        self.assertEqual(self.mapped(revise)[0], "review record-local --stage implementation")

    def test_floor_and_adoption_commits_name_no_work_item(self):
        floor = FakeCommit([("Workflow-Gate-Policy-Floor", "f" * 64)], {"gate_policy_floor": {"sha256": "f" * 64}},
                           {})
        self.assertEqual(self.mapped(floor)[:2], ("policy floor-commit", None))
        adoption = FakeCommit([("Workflow-Gate-Policy-Adoption", "d" * 64)],
                              {"gate_policy_adoption": {"sha256": "d" * 64}}, {})
        self.assertEqual(self.mapped(adoption)[:2], ("policy adopt", None))
        wider = FakeCommit([("Workflow-Gate-Policy-Floor", "f" * 64)], {}, {}, paths=(shadow.STATE_PATH, "x"))
        self.assertIsNone(self.mapped(wider)[0])

    def test_a_row_naming_an_item_needs_exactly_one(self):
        twice = FakeCommit([("Workflow-Checkpoint", "CP1"), WI, ("Workflow-Work-Item", "other")])
        self.assertIsNone(self.mapped(twice)[0])

    def test_groups_follow_the_reference_step_modules(self):
        # Where each step is implemented: steps_a2bii holds the plan review and amendment steps.
        groups = {(r["name"], r.get("stage")): r["group"] for r in self.table}
        for name in ("review context", "review apply-check", "amendment request", "amendment clear-witness",
                     "amendment clear-resolution"):
            self.assertEqual(groups[(name, None)], "A2b-ii", name)
        for name in ("review record-local", "review ingest-manual"):
            self.assertEqual(groups[(name, "plan")], "A2b-ii", name)
        self.assertEqual(groups[("plan entry", None)], "A2b")
        self.assertEqual(groups[("gate approve", "plan")], "A2b2")

    def test_no_trailers_merges_and_roots_are_unmapped(self):
        squash = FakeCommit([], items(wi={"phase": "MILESTONE_COMPLETE"}), items(wi={"phase": "IMPLEMENTING"}),
                            paths=(shadow.STATE_PATH, "src/x.py"))
        self.assertEqual(self.mapped(squash)[3], "no Workflow trailer and no trailerless step matches")
        self.assertEqual(self.mapped(FakeCommit([WI], parents=("1" * 40, "2" * 40)))[3], "a merge commit")
        self.assertEqual(self.mapped(FakeCommit([WI], parents=()))[3], "a root commit")

    def test_trailerless_mark_stale(self):
        before = {"phase": "AWAITING_FUNCTIONAL_REVIEW", "technical_approval": {"status": "CURRENT"}, "state_revision": 3}
        after = dict(before, technical_approval={"status": "STALE"}, state_revision=4)
        commit = FakeCommit([], items(wi=after, other={}), items(wi=before, other={}))
        self.assertEqual(self.mapped(commit)[:2], ("gate mark-stale", "wi"))
        wider = FakeCommit([], items(wi=dict(after, phase="IMPLEMENTING")), items(wi=before))
        self.assertIsNone(self.mapped(wider)[0])

    def test_unrecorded_confirmation_is_input_unrecoverable(self):
        commit = FakeCommit([WI], items(wi={"phase": "AMENDING_PLAN"}), items(wi={"phase": "IMPLEMENTING"}))
        row = shadow_steps.map_commit(commit, self.table)[0]
        self.assertEqual(shadow_steps.label(row), "amendment request")
        argv, why = shadow_steps.reconstruct(shadow, None, commit, row, "wi", self.table)
        self.assertIsNone(argv)
        self.assertIn("confirmation literal is not recorded", why)

    def test_recorded_body_confirmation_is_used(self):
        message = "resume\n\nResume-Confirmation: resume wi resumption\n\nWorkflow-Work-Item: wi\n"
        commit = FakeCommit([WI], items(wi={"phase": "IMPLEMENTING"}), items(wi={"phase": "AWAITING_PLAN_APPROVAL"}),
                            message=message)
        row = shadow_steps.map_commit(commit, self.table)[0]
        self.assertEqual(shadow_steps.label(row), "impl resume")
        self.assertEqual(shadow_steps.reconstruct(shadow, None, commit, row, "wi", self.table)[0],
                         ["impl", "resume", "--work-item", "wi", "--confirmation", "resume wi resumption"])

    def test_non_utf8_message_makes_a_body_confirmation_unrecoverable(self):
        message = "resume\n\nResume-Confirmation: resume wi \ufffd\n\nWorkflow-Work-Item: wi\n"
        commit = FakeCommit([WI], items(wi={"phase": "IMPLEMENTING"}), items(wi={"phase": "AWAITING_PLAN_APPROVAL"}),
                            message=message)
        commit.valid_utf8 = False
        row = shadow_steps.map_commit(commit, self.table)[0]
        argv, why = shadow_steps.reconstruct(shadow, None, commit, row, "wi", self.table)
        self.assertIsNone(argv)
        self.assertIn("not valid UTF-8", why)

    def test_approval_literal_is_used_only_when_the_commit_wrote_it(self):
        record = {"user_confirmation": "approve wi plan", "approved_review_content_id": "b" * 64}
        written = FakeCommit([PA, WI], items(wi={"phase": "IMPLEMENTING", "plan_approval": record}), items(wi={}))
        row = shadow_steps.map_commit(written, self.table)[0]
        self.assertIsNotNone(shadow_steps.reconstruct(shadow, None, written, row, "wi", self.table)[0])
        carried = FakeCommit([PA, WI], items(wi={"phase": "IMPLEMENTING", "plan_approval": record}),
                             items(wi={"phase": "AWAITING_PLAN_APPROVAL", "plan_approval": record}))
        self.assertEqual(shadow_steps.reconstruct(shadow, None, carried, row, "wi", self.table)[0], None)
        other = dict(record, approved_review_content_id="c" * 64)
        mismatch = FakeCommit([PA, WI], items(wi={"phase": "IMPLEMENTING", "plan_approval": other}), items(wi={}))
        argv, why = shadow_steps.reconstruct(shadow, None, mismatch, row, "wi", self.table)
        self.assertIsNone(argv)
        self.assertIn("not written by this commit", why)

    def test_adoption_literal_is_used_only_when_the_commit_wrote_it(self):
        record = {"sha256": "d" * 64, "confirmation": "gate_policy dddddddd"}
        adopt = FakeCommit([("Workflow-Gate-Policy-Adoption", "d" * 64)], {"gate_policy_adoption": record}, {})
        row = shadow_steps.map_commit(adopt, self.table)[0]
        self.assertEqual(shadow_steps.reconstruct(shadow, None, adopt, row, None, self.table)[0],
                         ["policy", "adopt", "--confirmation", "gate_policy dddddddd"])
        same = FakeCommit([("Workflow-Gate-Policy-Adoption", "d" * 64)], {"gate_policy_adoption": record},
                          {"gate_policy_adoption": record})
        self.assertIsNone(shadow_steps.reconstruct(shadow, None, same, row, None, self.table)[0])
        other = FakeCommit([("Workflow-Gate-Policy-Adoption", "e" * 64)], {"gate_policy_adoption": record}, {})
        argv, why = shadow_steps.reconstruct(shadow, None, other, row, None, self.table)
        self.assertIsNone(argv)
        self.assertIn("its trailer names", why)


FAKE_STEP = r"""
import json, os, subprocess, sys
argv = sys.argv[1:]
root = argv[argv.index("--repo-root") + 1]
now = argv[argv.index("--now") + 1] if "--now" in argv else None
rest = argv[argv.index(next(a for a in argv if a in ("gate", "checkpoint", "bundle"))):]
name = " ".join(rest[:2])
def out(body, code):
    print(json.dumps(body, sort_keys=True, indent=2)); sys.exit(code)
if root == "/nonexistent-shadow-probe":
    if name == "gate satisfy" and PROBE == "reject-option":
        out({"ok": False, "step": name, "message": "unknown option '--confirmation'"}, 2)
    if name == "gate satisfy" and PROBE == "panic":
        sys.stderr.write("thread 'main' panicked at src/main.rs:1:1\\n"); sys.exit(101)
    if name == "gate satisfy":
        out({"ok": False, "step": name, "message": "--repo-root " + root + " is not a directory"}, 2)
    out({"ok": False, "step": None, "message": "unknown step " + repr(name)}, 2)
if PHASE == "REFUSE_WITH_JOURNAL":
    open(os.path.join(root, "journal.tmp"), "w").write("left behind")
    out({"ok": False, "step": name, "refusal": "GateNotSatisfiableError", "message": "not reachable"}, 3)
if PHASE == "REFUSE":
    out({"ok": False, "step": name, "refusal": "GateNotSatisfiableError", "message": "not reachable"}, 3)
path = os.path.join(root, "docs/ai-workflow/WORKFLOW_STATE.json")
state = json.load(open(path))
item = state["work_items"]["wi"]
item.update(phase=PHASE, last_transition=now, technical_approval={"user_confirmation": "policy:abc"})
open(path, "w").write(json.dumps(state))
subprocess.run(["git", "add", "-A"], cwd=root, check=True)
subprocess.run(["git", "commit", "-qm", "chore(workflow): gate satisfy wi", "-m",
                "Workflow-Technical-Approval: " + "a" * 64 + "\nWorkflow-Work-Item: wi\n"
                "Workflow-Gate-Satisfied-By: policy:abc"], cwd=root, check=True)
out({"ok": True, "step": name, "result": "satisfied"}, 0)
"""


class StepRuns(unittest.TestCase):
    def setUp(self):
        bwrap = shutil.which("bwrap")
        if not bwrap:
            self.skipTest("step replay requires bubblewrap")
        trial = subprocess.run([bwrap, "--unshare-all", "--new-session", "--ro-bind", "/", "/", "--",
                                shutil.which("true")], stdin=subprocess.DEVNULL, capture_output=True, check=False)
        if trial.returncode:
            self.skipTest("bubblewrap namespaces unavailable: " + trial.stderr.decode().strip())
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.scripts = self.root / "scripts"
        self.scripts.mkdir()
        start = {"work_items": {"wi": {"phase": "AWAITING_LOCAL_IMPLEMENTATION_REVIEW"}}}
        self.target = make_repo(self.root / "lane", [start])
        state = json.loads(json.dumps(start))
        state["work_items"]["wi"].update(phase="AWAITING_FUNCTIONAL_REVIEW", last_transition="2026-12-01T09:00:00Z",
                                         technical_approval={"user_confirmation": "policy:abc"})
        self.commit_state(json.dumps(state), "approve wi by policy",
                          "Workflow-Technical-Approval: " + "a" * 64 + "\nWorkflow-Work-Item: wi\n"
                          "Workflow-Gate-Satisfied-By: policy:abc")
        state["work_items"]["wi"]["checkpoints"] = {"CP1": "COMPLETE"}
        self.commit_state(json.dumps(state), "CP1", "Workflow-Checkpoint: CP1\nWorkflow-Work-Item: wi")
        (self.target / "src.txt").write_text("code\n")
        state["work_items"]["wi"]["phase"] = "MILESTONE_COMPLETE"
        self.commit_state(json.dumps(state), "feat: the squash merge (#1)", None)
        self.head = git(self.target, "rev-parse", "HEAD").stdout
        self.status = git(self.target, "status", "--porcelain", "--untracked-files=all").stdout

    def commit_state(self, text, subject, trailers):
        (self.target / shadow.STATE_PATH).write_text(text)
        git(self.target, "add", "--", shadow.STATE_PATH, *(["src.txt"] if (self.target / "src.txt").exists() else []))
        git(self.target, "commit", "-q", "-m", subject, *(["-m", trailers] if trailers else []))

    def replay(self, rust_phase, python_phase="AWAITING_FUNCTIONAL_REVIEW", rust_probe="ok", python_probe="ok"):
        steps = self.root / "parity" / "tools" / "steps"
        steps.mkdir(parents=True, exist_ok=True)
        (steps / "step.py").write_text(f"PHASE = {python_phase!r}\nPROBE = {python_probe!r}\n" + FAKE_STEP)
        binary = self.root / "workflow"
        binary.write_text(f"#!{sys.executable}\nPHASE = {rust_phase!r}\nPROBE = {rust_probe!r}\n" + FAKE_STEP)
        binary.chmod(0o755)
        state_dir = self.root / "runs"
        argv = ["run-steps", "--target", str(self.target), "--rust", str(binary), "--build-commit", "HEAD",
                "--scratch", str(self.root / "pairs"), "--state-dir", str(state_dir), "--last", "3",
                "--python", sys.executable]
        with (mock.patch("shadow_writes.frozen_scripts", return_value=self.scripts),
              mock.patch.object(shadow_steps, "STEP_SCRIPT", steps / "step.py")):
            code, out, err = quiet(shadow.main, argv)
        self.assertEqual(git(self.target, "rev-parse", "HEAD").stdout, self.head)
        self.assertEqual(git(self.target, "status", "--porcelain", "--untracked-files=all").stdout, self.status)
        summary = json.loads(next(state_dir.glob("*.summary.json")).read_text())
        return code, shadow.read_ledger(state_dir / "lane.jsonl"), summary, out + err

    def test_mapped_replay_matches_history(self):
        code, rows, summary, log = self.replay("AWAITING_FUNCTIONAL_REVIEW")
        self.assertEqual(code, 0, log)
        by_op = {r["op"]: r for r in rows}
        satisfy = by_op["gate satisfy --stage implementation"]["step"]
        self.assertEqual(satisfy["classification"], "identical")
        self.assertEqual(satisfy["now"], "2026-12-01T09:00:00Z")
        self.assertTrue(satisfy["history_match"]["match"], satisfy["history_match"])
        self.assertEqual(by_op["checkpoint complete"]["step"]["classification"], "not-ported")
        self.assertEqual(by_op["unmapped"]["step"]["classification"], "unmapped")
        self.assertEqual([u["subject"] for u in summary["unmapped_commits"]], ["feat: the squash merge (#1)"])
        a2a = summary["step_groups"]["A2a"]
        self.assertEqual((a2a["mapped"], a2a["replayed"], a2a["identical"], a2a["history-match"]), (1, 1, 1, 1))
        self.assertTrue(satisfy["reached_write"])
        self.assertEqual((a2a["wrote"], a2a["identical_refusal"]), (1, 0))
        self.assertEqual(summary["step_groups"]["A2c"]["not-ported"], 1)
        self.assertTrue(all(r["mode"] == "step-replay" for r in rows))
        self.assertEqual(shadow.evidence_reason(rows[0], {}, None), "step-replay")

    def test_matching_refusal_is_identical_but_not_a_write(self):
        code, rows, summary, log = self.replay("REFUSE", python_phase="REFUSE")
        self.assertEqual(code, 0, log)
        satisfy = next(r for r in rows if r["op"] == "gate satisfy --stage implementation")["step"]
        self.assertEqual((satisfy["classification"], satisfy["reached_write"]), ("identical", False))
        a2a = summary["step_groups"]["A2a"]
        self.assertEqual((a2a["identical"], a2a["wrote"], a2a["identical_refusal"]), (1, 0, 1))

    def test_refusal_that_leaves_a_journal_is_a_write(self):
        code, rows, summary, log = self.replay("REFUSE_WITH_JOURNAL", python_phase="REFUSE_WITH_JOURNAL")
        self.assertEqual(code, 0, log)
        satisfy = next(r for r in rows if r["op"] == "gate satisfy --stage implementation")["step"]
        self.assertEqual((satisfy["classification"], satisfy["reached_write"]), ("identical", True))
        a2a = summary["step_groups"]["A2a"]
        self.assertEqual((a2a["wrote"], a2a["identical_refusal"]), (1, 0))

    def test_rust_rejecting_an_option_the_reference_accepts_is_a_diff(self):
        code, rows, summary, log = self.replay("AWAITING_FUNCTIONAL_REVIEW", rust_probe="reject-option")
        self.assertEqual(code, 1, log)
        row = next(r for r in rows if r["op"] == "gate satisfy --stage implementation")
        self.assertEqual((row["class"], row["step"]["classification"]), ("DIFF", "DIFF"))
        self.assertIn("unknown option", row["step"]["reason"])
        self.assertEqual(summary["step_groups"]["A2a"]["DIFF"], 1)
        self.assertEqual(summary["step_groups"]["A2a"]["replayed"], 0)
        self.assertTrue(list((self.root / "runs" / "lane-diffs").iterdir()))

    def test_rust_panic_while_parsing_is_a_diff(self):
        code, rows, summary, log = self.replay("AWAITING_FUNCTIONAL_REVIEW", rust_probe="panic")
        self.assertEqual(code, 1, log)
        row = next(r for r in rows if r["op"] == "gate satisfy --stage implementation")
        self.assertEqual(row["step"]["classification"], "DIFF")
        self.assertIn("panic", row["step"]["reason"])

    def test_both_sides_rejecting_the_argv_alike_is_input_unrecoverable(self):
        code, rows, summary, log = self.replay("AWAITING_FUNCTIONAL_REVIEW", rust_probe="reject-option",
                                               python_probe="reject-option")
        self.assertEqual(code, 0, log)
        row = next(r for r in rows if r["op"] == "gate satisfy --stage implementation")
        self.assertEqual(row["step"]["classification"], "input-unrecoverable")
        self.assertEqual(summary["step_groups"]["A2a"]["input-unrecoverable"], 1)

    def test_only_the_unknown_step_answer_is_not_ported(self):
        code, rows, summary, log = self.replay("AWAITING_FUNCTIONAL_REVIEW")
        row = next(r for r in rows if r["op"] == "checkpoint complete")["step"]
        self.assertEqual(row["classification"], "not-ported")
        self.assertIn("unknown step 'checkpoint complete'", row["reason"])

    def test_planted_difference_is_a_diff(self):
        code, rows, summary, log = self.replay("IMPLEMENTING")
        self.assertEqual(code, 1, log)
        row = next(r for r in rows if r["op"] == "gate satisfy --stage implementation")
        self.assertEqual((row["class"], row["step"]["classification"]), ("DIFF", "DIFF"))
        self.assertEqual(summary["step_groups"]["A2a"]["DIFF"], 1)
        self.assertTrue(list((self.root / "runs" / "lane-diffs").iterdir()))


if __name__ == "__main__":
    unittest.main()
