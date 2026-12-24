"""The m3-* cases are the ones that their generator writes."""
import subprocess
import sys
import unittest
from pathlib import Path

TOOL = Path(__file__).resolve().parent / "tools/gen_m3_cases.py"


class GeneratedCases(unittest.TestCase):
    def test_the_committed_cases_are_the_generated_ones(self):
        done = subprocess.run([sys.executable, "-B", str(TOOL), "--check"], capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)


if __name__ == "__main__":
    unittest.main()
