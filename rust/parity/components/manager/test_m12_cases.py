"""The committed m12-* cases are the generated ones, and what they set up would leave a mark."""
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import components
import oracle

HERE = Path(__file__).resolve().parent


class RetentionCleanupCases(unittest.TestCase):
    def test_the_committed_cases_are_the_generated_ones(self):
        tool = HERE / "tools/gen_m12_cases.py"
        done = subprocess.run([sys.executable, "-B", str(tool), "--check"], capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)

    def test_a_plain_git_status_leaves_the_mark(self):
        """In every m12-cleanup-starts-no-* case: without that the case would show nothing."""
        tree = str(oracle.component_tree(components.get("manager")))
        found = sorted((HERE / "cases").glob("m12-cleanup-starts-no-*"))
        self.assertGreater(len(found), 5)
        for case in found:
            with self.subTest(case=case.name), tempfile.TemporaryDirectory() as folder:
                self.assertEqual(list(case.rglob("marks")), [])
                argv = json.loads((case / "case.json").read_text("utf-8"))["argv"]["python"]
                argv = [word.replace("{PYTHON}", sys.executable).replace("{COMPONENT}", str(HERE)).replace("{ORACLE}", tree)
                        for word in argv[:argv.index("--")]]
                who = {f"GIT_{who}_{what}": "parity@example.invalid" for who in ("AUTHOR", "COMMITTER")
                       for what in ("NAME", "EMAIL")}
                done = subprocess.run([*argv, "--", "git", "-C", "target", "status"], cwd=folder, capture_output=True,
                                      text=True, timeout=60, env={"PATH": os.environ["PATH"], **who})
                self.assertNotIn("SETUP-FAILED", done.stderr)
                self.assertTrue(Path(folder, "marks").exists(), done.stdout + done.stderr)


if __name__ == "__main__":
    unittest.main()
