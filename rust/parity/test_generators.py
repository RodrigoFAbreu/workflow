"""Self-test: the committed cases are what their generators make.

A case that is corrected by hand is otherwise lost when its generator is next run.
"""
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import components  # noqa: E402


class GeneratorsTest(unittest.TestCase):
    def test_every_generator_agrees_with_its_cases(self):
        found = [path for component in components.discover().values()
                 for path in sorted(component.cases.parent.glob("tools/gen_*_cases.py"))]
        self.assertTrue(found)
        for path in found:
            with self.subTest(path.name):
                done = subprocess.run([sys.executable, "-B", str(path), "--check"], capture_output=True, text=True,
                                      timeout=60)
                self.assertEqual(done.returncode, 0, done.stdout[-2000:] + done.stderr[-2000:])


if __name__ == "__main__":
    unittest.main()
