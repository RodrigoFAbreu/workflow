"""The committed m10a-* cases are the generated ones."""
import subprocess
import sys
import unittest
from pathlib import Path


class RetentionScriptCases(unittest.TestCase):
    def test_the_committed_cases_are_the_generated_ones(self):
        tool = Path(__file__).resolve().parent / "tools/gen_m10a_cases.py"
        done = subprocess.run([sys.executable, "-B", str(tool), "--check"], capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)


if __name__ == "__main__":
    unittest.main()
