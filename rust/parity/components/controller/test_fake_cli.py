"""The scripted claude, codex and gh (fixtures/fake_cli.py)."""
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

FAKE = Path(__file__).resolve().parent / "fixtures" / "fake_cli.py"


class FakeCli(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)

    def run_script(self, scenario, script, **env):
        """Run a Python snippet under the fakes; return (process, log rows)."""
        (self.root / "scenario.json").write_text(json.dumps(scenario), "utf-8")
        log = self.root / "log.jsonl"
        log.unlink(missing_ok=True)
        done = subprocess.run(
            [sys.executable, str(FAKE), "run", "scenario.json", "log.jsonl", "--", sys.executable, "-c",
             "import os, subprocess, sys\n" + script],
            cwd=self.root, env={"PATH": os.environ["PATH"], **env}, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, timeout=60)
        return done, [json.loads(line) for line in log.read_text("utf-8").splitlines()]

    def test_replies_are_used_in_order_and_logged(self):
        (self.root / "stream.jsonl").write_text('{"type":"result"}\n', "utf-8")
        done, log = self.run_script(
            {"gh": [{"args": ["pr", "view"], "stdout": "open\n"},
                    {"args": ["pr", "view"], "stdout": "merged\n", "exit": 3},
                    {"args": ["auth"], "repeat": True}],
             "claude": [{"stdout": {"file": "stream.jsonl"}, "stderr": "note\n"}]},
            "subprocess.run(['gh', 'pr', 'view', '7'])\n"
            "subprocess.run(['gh', 'auth', 'status']); subprocess.run(['gh', 'auth', 'token'])\n"
            "subprocess.run(['claude', '-p', 'é'], input=b'task')\n"
            "sys.exit(subprocess.run(['gh', 'pr', 'view', '7']).returncode)")
        self.assertEqual((done.returncode, done.stdout, done.stderr),
                         (3, 'open\n{"type":"result"}\nmerged\n', "note\n"))
        self.assertEqual([(row["cli"], row["argv"], row["reply"]) for row in log],
                         [("gh", ["pr", "view", "7"], 0), ("gh", ["auth", "status"], 2),
                          ("gh", ["auth", "token"], 2), ("claude", ["-p", "é"], 0),
                          ("gh", ["pr", "view", "7"], 1)])
        self.assertEqual(log[3]["stdin_sha256"], hashlib.sha256(b"task").hexdigest())

    def test_only_the_names_of_the_callers_environment_are_logged(self):
        done, log = self.run_script(
            {"codex": [{}]},
            "subprocess.run(['codex', 'exec'], env={'PATH': os.environ['PATH'], 'API_KEY': 'hidden-value'})")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(log[0]["env"], ["API_KEY", "PATH"])
        self.assertNotIn("hidden-value", (self.root / "log.jsonl").read_text("utf-8"))

    def test_an_open_stdin_is_left_alone_on_request(self):
        done, log = self.run_script(
            {"claude": [{"read_stdin": False, "stdout": "ok"}]},
            "child = subprocess.Popen(['claude'], stdin=subprocess.PIPE)\nsys.exit(child.wait(30))")
        self.assertEqual((done.returncode, done.stdout, log[0]["stdin_sha256"]), (0, "ok", None))

    def test_an_unscripted_call_fails_the_whole_run(self):
        for scenario in ({}, {"gh": [{"args": ["pr"]}]}):
            done, log = self.run_script(scenario, "subprocess.run(['gh', 'api', 'user'])")
            self.assertEqual((done.returncode, log[0]["reply"]), (97, None))
            self.assertIn("SETUP-FAILED", done.stderr)

    def test_a_scenario_with_an_unknown_key_is_refused(self):
        (self.root / "bad.json").write_text('{"gh": [{"stduot": "x"}]}', "utf-8")
        done = subprocess.run([sys.executable, str(FAKE), "run", "bad.json", "log", "--", "true"],
                              cwd=self.root, capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 97)
        self.assertIn("SETUP-FAILED", done.stderr)


if __name__ == "__main__":
    unittest.main()
