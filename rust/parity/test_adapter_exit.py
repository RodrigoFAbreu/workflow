"""Self-test: no recording shows only that the adapter of the case failed.

An adapter that ends a scene with an error does so for both sides alike, so such a case passes and compares nothing.
A component's adapter (`adapters/*_wrappers.py`) tells a side's own exit code in its output and ends with 0 itself.
The Controller's adapters end through `adapters/scene_setup.py`, so a scene that breaks is no result of either side.
"""
import json
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import components  # noqa: E402


def failed(cases):
    found = []
    for path in sorted(cases.glob("*/case.json")):
        argv = json.loads(path.read_text("utf-8")).get("argv")
        sides = list(argv.values()) if isinstance(argv, dict) else [argv]
        if any("/adapters/" in word and word.endswith("_wrappers.py") for side in sides for word in (side or [])[:2]):
            code = path.parent / "expected/exit_code"
            if code.is_file() and code.read_text("utf-8").strip() != "0":
                found.append(path.parent.name)
    return found


class AdapterExitTest(unittest.TestCase):
    def test_every_adapter_ended_well(self):
        for name, component in components.discover().items():
            with self.subTest(name):
                self.assertEqual(failed(component.cases), [])

    def test_a_broken_scene_agrees_with_no_run(self):
        adapters = components.discover()["controller"].cases.parent / "adapters"
        script = f"import sys; sys.path.insert(0, {str(adapters)!r}); import scene_setup; scene_setup.run(%s)"
        for broken in ("lambda: sys.exit('the script failed')", "lambda: {}['gone']", "lambda: 3"):
            with self.subTest(broken):
                first, second = (subprocess.run([sys.executable, "-B", "-c", script % broken], capture_output=True,
                                                timeout=60) for _ in range(2))
                self.assertEqual((first.returncode, second.returncode), (97, 97))
                self.assertIn(b"SETUP-FAILED", first.stdout)
                self.assertNotEqual(first.stdout, second.stdout)

    def test_every_adapter_of_the_controller_ends_that_way(self):
        adapters = components.discover()["controller"].cases.parent / "adapters"
        other = {"py_call.py", "cli_usage_clock.py", "pr_loop_effects.py"}   # a side or a stand-in, no adapter
        missing = [path.name for path in sorted(adapters.glob("*.py")) if path.name not in other
                   and (block := path.read_text("utf-8").partition('\nif __name__ == "__main__":')[2])
                   and "scene_setup.run(" not in block and "run_as_script(" not in block]
        self.assertEqual(missing, [])


if __name__ == "__main__":
    unittest.main()
