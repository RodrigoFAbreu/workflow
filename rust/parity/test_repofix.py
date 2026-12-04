"""Self-tests for the case.json `repo` fixture (git-backed cases)."""
import contextlib
import io
import json
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import parity  # noqa: E402

PY = sys.executable

TRAILERS = "feat: x\n\nbody line\n\nWorkflow-Item: a1\nWorkflow-Item: a1\nWorkflow-Phase: PLAN\r\nSigned-off-by: é <e@x>\n"
REPO = {
    "commits": [
        {"id": "base", "files": {"a.txt": "one\n", "dir/b.bin": {"base64": "AAEC/w=="}}, "message": "base\n"},
        {"id": "feat", "branch": "feat", "files": {"a.txt": "two\n"}, "message": TRAILERS, "tag": "v1"},
        {"id": "main2", "branch": "main", "files": {"c.txt": "c\n", "dir/b.bin": None}, "message": "main2\n"},
        {"id": "merge", "parents": ["feat"], "files": {}, "message": "Merge feat\n"},
    ],
    "checkout": "main",
}
READER = textwrap.dedent("""
    import json, subprocess, sys
    body = json.load(sys.stdin)
    out = subprocess.run(["git", "log", "--format=%H %P"] + body["args"], capture_output=True, text=True).stdout
    sys.stdout.write("#str\\n" + out)
""")


def run(*argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = parity.main(list(argv))
    return code, out.getvalue() + err.getvalue()


def build(repo, case_id="t"):
    """Build a fixture in a fresh dir; returns (dir, built, env)."""
    tmp = tempfile.TemporaryDirectory()
    root = Path(tmp.name)
    (root / "home").mkdir()
    (root / "home" / "empty-gitconfig").write_bytes(b"")
    cwd = root / "cwd"
    cwd.mkdir()
    case = type("C", (), {"env": {}})()
    env = parity.hermetic_env(case, root / "home", {"GIT_CEILING_DIRECTORIES": str(root)})
    built = parity.build_repo(case_id, parity.parse_repo(case_id, repo), cwd, env)
    return tmp, cwd, built, env


def git(cwd, env, *args):
    return subprocess.run(["git", *args], cwd=cwd, env=env, capture_output=True, text=True, check=True).stdout


class RepoFixtureTest(unittest.TestCase):
    def test_same_fixture_same_shas(self):
        t1, _, b1, _ = build(REPO)
        t2, _, b2, _ = build(REPO)
        self.addCleanup(t1.cleanup)
        self.addCleanup(t2.cleanup)
        self.assertEqual(b1, b2)
        self.assertEqual(set(b1["commits"]), {"base", "feat", "main2", "merge"})
        self.assertEqual(b1["tags"], {"v1": b1["commits"]["feat"]})

    def test_merge_commit_and_branches(self):
        t, cwd, b, env = build(REPO)
        self.addCleanup(t.cleanup)
        parents = git(cwd, env, "rev-list", "--parents", "-n1", b["commits"]["merge"]).split()
        self.assertEqual(parents[1:], [b["commits"]["main2"], b["commits"]["feat"]])
        self.assertEqual(git(cwd, env, "rev-parse", "--abbrev-ref", "HEAD").strip(), "main")
        self.assertEqual(b["heads"]["feat"], b["commits"]["feat"])
        self.assertEqual(b["head"], b["commits"]["merge"])
        # a deleted path and a binary blob
        self.assertEqual(git(cwd, env, "ls-tree", "-r", "--name-only", "HEAD").split(), ["a.txt", "c.txt"])
        blob = subprocess.run(["git", "show", b["commits"]["base"] + ":dir/b.bin"], cwd=cwd, env=env,
                              capture_output=True, check=True).stdout
        self.assertEqual(blob, b"\x00\x01\x02\xff")

    def test_trailers_kept_verbatim(self):
        t, cwd, b, env = build(REPO)
        self.addCleanup(t.cleanup)
        raw = subprocess.run(["git", "cat-file", "commit", b["commits"]["feat"]], cwd=cwd, env=env,
                             capture_output=True, check=True).stdout
        self.assertTrue(raw.endswith(TRAILERS.encode("utf-8")), raw)

    def test_dates_are_fixed_steps(self):
        t, cwd, b, env = build(REPO)
        self.addCleanup(t.cleanup)
        self.assertEqual(git(cwd, env, "log", "--format=%at", b["commits"]["base"]).split(), ["946684800"])
        self.assertEqual(git(cwd, env, "log", "--format=%at", "-n1", b["commits"]["feat"]).split(), ["946684860"])

    def test_default_branch_and_checkout_label(self):
        t, cwd, b, env = build({"default_branch": "trunk", "commits": [
            {"id": "x", "files": {"f": "1"}, "message": "x\n"}, {"id": "y", "files": {"f": "2"}, "message": "y\n"}],
            "checkout": "x"})
        self.addCleanup(t.cleanup)
        self.assertEqual(b["heads"], {"trunk": b["commits"]["y"]})
        self.assertEqual(git(cwd, env, "rev-parse", "HEAD").strip(), b["commits"]["x"])

    def test_uncommitted_states(self):
        repo = {"commits": [{"files": {"s.txt": "s0\n", "u.txt": "u0\n", "d.txt": "d0\n", "x.txt": "x0\n",
                                       "both.txt": "b0\n", "gone.txt": "g0\n"}, "message": "base\n"}],
                "staged": {"s.txt": "s1\n", "both.txt": "b1\n", "gone.txt": None, "new-staged.txt": "n\n"},
                "unstaged": {"u.txt": "u1\n", "both.txt": "b2\n"},
                "untracked": {"un.txt": "un\n"},
                "deleted": ["d.txt"],
                "intent_to_add": ["ita.txt"]}
        # ita.txt must exist in the worktree to be added with -N
        repo["untracked"]["ita.txt"] = "i\n"
        t, cwd, _, env = build(repo)
        self.addCleanup(t.cleanup)
        status = {}
        for l in git(cwd, env, "status", "--porcelain=v2", "--untracked-files=all").splitlines():
            f = l.split(" ")
            if f[0] == "1":
                status[f[-1]] = f[1]
            elif f[0] == "?":
                status[f[1]] = "?"
        self.assertEqual(status, {
            "s.txt": "M.", "u.txt": ".M", "d.txt": ".D", "both.txt": "MM", "gone.txt": "D.",
            "new-staged.txt": "A.", "un.txt": "?", "ita.txt": ".A"})
        cached = git(cwd, env, "diff", "--cached", "--name-status").split()
        self.assertEqual(sorted(zip(cached[::2], cached[1::2])),
                         [("A", "new-staged.txt"), ("D", "gone.txt"), ("M", "both.txt"), ("M", "s.txt")])
        # staged version plus a different worktree version
        self.assertEqual(git(cwd, env, "show", ":both.txt"), "b1\n")
        self.assertEqual((cwd / "both.txt").read_text(), "b2\n")
        self.assertEqual(git(cwd, env, "show", ":u.txt"), "u0\n")
        self.assertEqual(git(cwd, env, "show", ":d.txt"), "d0\n")
        self.assertFalse((cwd / "d.txt").exists())
        self.assertFalse((cwd / "gone.txt").exists())

    def test_refusals(self):
        bad = [
            {"commits": [{"message": "m", "parents": ["nope"]}]},
            {"commits": [{"message": "m", "files": {"../x": "1"}}]},
            {"commits": [{"message": "m", "files": {"/abs": "1"}}]},
            {"commits": [{"message": "m", "files": {".git/config": "1"}}]},
            {"commits": [{"message": "m", "id": "a"}, {"message": "m", "id": "a"}]},
            {"commits": [{"message": "m"}], "checkout": "nowhere"},
            {"commits": [{"message": "m"}], "staged": {"a/../../b": "x"}},
            {"commits": [{"message": "m"}], "deleted": ["../b"]},
            {"commits": [{"message": "m", "extra": 1}]},
        ]
        for repo in bad:
            with self.assertRaises(parity.HarnessError, msg=repo):
                parity.parse_repo("t", repo)

    def test_symlink_escape_refused_at_build(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        outside, cwd = Path(tmp.name) / "out", Path(tmp.name) / "cwd"
        outside.mkdir()
        cwd.mkdir()
        (cwd / "link").symlink_to(outside)
        with self.assertRaises(parity.HarnessError):
            parity._write(cwd, "link/x", "1")


class RepoCaseTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.addCleanup(self._tmp.cleanup)
        (self.tmp / "rust.py").write_text(READER)

    def make(self, cid, args, repo=REPO, rust=True):
        d = self.tmp / "cases" / cid
        d.mkdir(parents=True)
        spec = {"id": cid, "kind": "function", "args": args, "repo": repo,
                "function": {"python": "git_log_probe.log", "rust_op": "git.log",
                             "rust_shim": [PY, str(self.tmp / "rust.py")] if rust else None}}
        (d / "case.json").write_text(json.dumps(spec))
        return d

    def test_function_case_reads_git_log_through_fake_rust_side(self):
        # the Python side is a throwaway module on the adapter's path, so patch the command builder
        probe_dir = self.tmp / "probe"
        probe_dir.mkdir()
        (probe_dir / "git_log_probe.py").write_text(
            "import subprocess\n"
            "def log(*args):\n"
            "    return subprocess.run(['git','log','--format=%H %P',*args], capture_output=True, text=True).stdout\n")
        orig = parity.Case.command

        def command(self, side, shas=None):
            res = orig(self, side, shas)
            if side == "python":
                argv, stdin = res
                argv = [argv[0], argv[1], "--path", str(probe_dir)] + argv[4:]
                return argv, stdin
            return res
        parity.Case.command = command
        self.addCleanup(setattr, parity.Case, "command", orig)
        d = self.make("gl", ["{{sha:feat}}"])
        code, out = run("record", str(d))
        self.assertEqual(code, 0, out)
        meta = json.loads((d / "expected" / "meta.json").read_text())
        self.assertEqual(set(meta["commits"]), {"base", "feat", "main2", "merge"})
        stdout = (d / "expected" / "stdout").read_text()
        self.assertTrue(stdout.startswith("#str\n" + meta["commits"]["feat"]), stdout)
        self.assertNotIn(".git", json.loads((d / "expected" / "files.json").read_text())["entries"])
        code, out = run("both", str(d))
        self.assertEqual(code, 0, out)
        self.assertIn("PASS", out)
        code, out = run("check", str(d))
        self.assertEqual(code, 0, out)

    def test_placeholder_substitution(self):
        self.assertEqual(parity.substitute_shas({"a": ["x {{sha:l}} y", 3]}, {"l": "abc"}), {"a": ["x abc y", 3]})
        self.assertEqual(parity.substitute_shas("{{sha:l}}", None), "{{sha:l}}")

    def test_unknown_placeholder_label_refused(self):
        d = self.make("bad", ["{{sha:ghost}}"])
        code, out = run("record", str(d))
        self.assertEqual(code, 2, out)
        self.assertIn("ghost", out)

    def test_placeholder_without_repo_refused(self):
        d = self.make("norepo", ["{{sha:x}}"], repo=None)
        code, out = run("record", str(d))
        self.assertEqual(code, 2, out)


if __name__ == "__main__":
    unittest.main()
