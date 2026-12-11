"""Self-tests for the forge slice: the opt-in `{PARITY}` expansion of function-case
arguments, and the no-network guard of the forge cases (no case can reach a real `gh`)."""
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import parity  # noqa: E402

CASES = HERE / "cases"
FAKE_GH = HERE / "fixtures" / "forge" / "gh"
# The wrappers that run git or gh (`_FG_NEEDS_PATH` in adapters/wrappers/fg.py).
SPAWNING = {"git", "origin_repository", "worktree_roots", "resolve_gh", "default_run", "query_forge_pr_facts"}


def forge_cases():
    for spec_path in sorted(CASES.glob("forge-*/case.json")):
        spec = json.loads(spec_path.read_text("utf-8"))
        python = spec.get("function", {}).get("python", "")
        if python.startswith("parity_wrappers.forge_"):
            yield spec_path.parent.name, python[len("parity_wrappers.forge_"):], spec


class ExpandParityTest(unittest.TestCase):
    def make(self, tmp, cid, spec):
        d = Path(tmp) / cid
        d.mkdir()
        base = {"id": cid, "kind": "function", "args": ["{PARITY}/x"], "kwargs": {"k": ["{PARITY}"]},
                "function": {"python": "m.f", "rust_op": "m.f", "rust_shim": ["/bin/true"]}}
        base.update(spec)
        (d / "case.json").write_text(json.dumps(base))
        return parity.Case(d)

    def body(self, case, side):
        return json.loads(case.command(side)[1])

    def test_literal_kept_without_the_flag(self):
        with tempfile.TemporaryDirectory() as tmp:
            case = self.make(tmp, "plain", {})
            for side in ("python", "rust"):
                body = self.body(case, side)
                self.assertEqual(body["args"], ["{PARITY}/x"])
                self.assertEqual(body["kwargs"], {"k": ["{PARITY}"]})

    def test_expanded_with_the_flag(self):
        with tempfile.TemporaryDirectory() as tmp:
            case = self.make(tmp, "flagged", {"expand_parity": True})
            for side in ("python", "rust"):
                body = self.body(case, side)
                self.assertEqual(body["args"], [str(HERE) + "/x"])
                self.assertEqual(body["kwargs"], {"k": [str(HERE)]})

    def test_flag_refused_outside_function_cases_and_when_not_bool(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(parity.HarnessError):
                self.make(tmp, "cli", {"kind": "cli", "argv": {"python": ["x"], "rust": None},
                                       "expand_parity": True})
            with self.assertRaises(parity.HarnessError):
                self.make(tmp, "str", {"expand_parity": "yes"})

    def test_no_case_outside_the_forge_slice_uses_the_flag(self):
        for spec_path in CASES.glob("*/case.json"):
            spec = json.loads(spec_path.read_text("utf-8"))
            if spec.get("expand_parity"):
                self.assertTrue(spec["id"].startswith("forge-"), spec["id"])


class ForgeGuardTest(unittest.TestCase):
    """No forge case can run a real `gh` or reach the network."""

    def test_there_are_forge_cases(self):
        self.assertGreater(len(list(forge_cases())), 50)

    def test_spawning_cases_set_a_path_of_case_controlled_directories(self):
        allowed_absolute = ("{PARITY}/fixtures/forge", "{HOME}", "{CWD}")
        for cid, op, spec in forge_cases():
            env = spec.get("kwargs", {}).get("env") or {}
            path = env.get("PATH")
            if op in SPAWNING:
                self.assertIsInstance(path, list, "%s: a spawning case needs an explicit PATH list" % cid)
            if path is None:
                continue
            for entry in path:
                if entry.startswith("/"):
                    self.fail("%s: PATH entry %r is a system directory" % (cid, entry))
                if entry.startswith("{"):
                    self.assertTrue(entry.startswith(allowed_absolute), "%s: PATH entry %r" % (cid, entry))
                    self.assertNotIn("..", entry, cid)
                if entry.startswith("{PARITY}"):
                    self.assertEqual(entry, "{PARITY}/fixtures/forge", cid)

    def test_no_case_writes_a_program_that_reaches_out(self):
        # the scripts a case writes (fake gh behaviour, fake git) print fixed bytes (octal
        # `printf`), exit, sleep or kill themselves, or are a copy of the committed fake; none
        # names a network tool or a real gh
        denied = ("curl", "wget", "http", "gh ", "/gh", "nc ", "ssh", "git ")
        for cid, _, spec in forge_cases():
            for step in spec.get("kwargs", {}).get("setup") or []:
                if step.get("text") == FAKE_GH.read_text():
                    continue  # a copy of the committed fake
                for line in (step.get("text") or "").splitlines():
                    if line.startswith("printf '\\"):
                        continue  # octal bytes only
                    for word in denied:
                        self.assertNotIn(word, line, "%s: %r" % (cid, line))

    def test_harness_environment_carries_no_credentials(self):
        case = type("C", (), {"env": {}})()
        env = parity.hermetic_env(case, "/nonexistent-home")
        self.assertFalse([k for k in env if k.startswith(("GH_", "GITHUB_"))], env)
        for k in parity.ALLOWED_ENV_PREFIXES:
            self.assertFalse(k.startswith(("GH_", "GITHUB_")))

    def test_fake_gh_refuses_without_a_behaviour_file(self):
        self.assertTrue(os.access(FAKE_GH, os.X_OK))
        with tempfile.TemporaryDirectory() as tmp:
            proc = subprocess.run([str(FAKE_GH), "pr", "list"], cwd=tmp, capture_output=True,
                                  env={"PATH": ""}, timeout=30)
        self.assertEqual(proc.returncode, 97)
        self.assertEqual(proc.stdout, b"")
        self.assertIn(b"no ./.fake-gh behaviour file", proc.stderr)

    def test_wrapper_refuses_a_spawning_call_without_a_path(self):
        with (patch.object(sys, "path", [str(parity.python_scripts()), str(HERE / "adapters"), *sys.path]),
              patch.object(sys, "dont_write_bytecode", True)):
            import parity_wrappers  # noqa: F401  (the registry imports the slice module)
            from wrappers import fg
        for op in sorted(SPAWNING):
            with self.assertRaises(SystemExit):
                fg._fg_prepare(op, None, {})


if __name__ == "__main__":
    unittest.main()
