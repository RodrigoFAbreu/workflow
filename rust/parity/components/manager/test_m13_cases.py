"""The committed m13-* cases are the generated ones, and show what they are for."""
import json
import re
import subprocess
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
AUDIT = "expected/files/user/.local/state/workflow-manager/retention-audit.jsonl"


class UnattendedRetentionCases(unittest.TestCase):
    def test_the_committed_cases_are_the_generated_ones(self):
        tool = HERE / "tools/gen_m13_cases.py"
        done = subprocess.run([sys.executable, "-B", str(tool), "--check"], capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)

    def runs(self):
        return [case for case in sorted((HERE / "cases").glob("m13-unattended-*")) if (case / AUDIT).is_file()]

    def test_each_apply_carries_one_planned_archive_and_follows_a_dry_run(self):
        applies = 0
        for case in self.runs():
            log = case / "expected/files/calls.log"
            planned = set()
            for line in log.read_text("utf-8").splitlines() if log.exists() else ():
                words = line.split(" ")
                self.assertNotIn("(the", words, case.name)
                if words[0] == "report":
                    planned = set()
                elif words[0] == "prune" and "--apply" not in words:
                    planned = set(words[1:words.index("--json")])
                elif words[0] == "prune":
                    self.assertEqual(words[2], "--apply", case.name)
                    self.assertIn(words[1], planned, case.name)
                    planned.remove(words[1])
                    applies += 1
        self.assertGreater(applies, 100)

    def test_a_deleted_archive_has_its_line_or_the_run_says_why_not(self):
        """An archive that an apply deleted is `ok` in the audit file; a run whose line failed, whose apply was stopped or
        whose document was wrong stops there."""
        for case in self.runs():
            lines = [json.loads(line) for line in (case / AUDIT).read_text("utf-8").splitlines() if line.startswith("{")]
            applied = re.findall(r"^prune (\S+) --apply", (case / "expected/files/calls.log").read_text("utf-8"), re.M) \
                if (case / "expected/files/calls.log").exists() else []
            told = [line["item_id"] for line in lines if line["step"] == "prune" and line["item_id"]]
            with self.subTest(case=case.name):
                self.assertEqual(told, applied[:len(told)])
                self.assertLessEqual(len(applied) - len(told), 1)

    def test_no_run_id_and_no_time_is_recorded(self):
        for case in self.runs():
            for path in (case / AUDIT, case / "expected/stdout"):
                text = path.read_text("utf-8") if path.exists() else ""
                self.assertNotRegex(text, r'"run_id": ?"[^<]', case.name)
                self.assertNotRegex(text, r'"time": ?"[^<]', case.name)


if __name__ == "__main__":
    unittest.main()
