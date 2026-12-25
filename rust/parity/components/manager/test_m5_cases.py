"""The committed m5-* cases are the generated ones."""
import subprocess
import sys
import unittest
from pathlib import Path


class InstallCases(unittest.TestCase):
    def test_the_committed_cases_are_the_generated_ones(self):
        tool = Path(__file__).resolve().parent / "tools/gen_m5_cases.py"
        done = subprocess.run([sys.executable, "-B", str(tool), "--check"], capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)

    def test_no_recording_is_an_error_of_the_wrapper(self):
        """An error of a call is inside the result."""
        for path in sorted((Path(__file__).resolve().parent / "cases").glob("m5-*/expected/stdout")):
            with self.subTest(case=path.parents[1].name):
                self.assertIn(path.read_bytes().split(b"\n", 1)[0], (b"#json", b"#str"))


if __name__ == "__main__":
    unittest.main()
