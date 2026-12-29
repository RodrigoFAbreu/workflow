"""The change selection on the Controller's own files: a helper that other families of cases use too."""
import re
import subprocess
import unittest
from pathlib import Path

import component_uses

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]


class UsesTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.uses = component_uses.read(REPO, "HEAD", HERE.relative_to(REPO).as_posix() + "/")

    def test_functional_run_wrappers_selects_the_cases_of_all_its_users(self):
        """It looks like the helper of the c16b cases, but many adapters import it as `scenes`."""
        chosen = self.uses.users("adapters/functional_run_wrappers.py")
        found = subprocess.run(["git", "-C", str(HERE), "grep", "-lwE", r"(import|from) functional_run_wrappers",
                                "HEAD", "--", "adapters/"], capture_output=True, text=True, check=True).stdout.split()
        importers = {line.partition(":")[2] for line in found}
        self.assertGreater(len(importers), 15)
        for path in importers:
            with self.subTest(importer=path):
                self.assertTrue(self.uses.users(path))
                self.assertLessEqual(self.uses.users(path), chosen)
        for family in ("c16b", "c16c", "c17", "c18", "c19", "c20", "c21"):
            self.assertTrue(any(re.match(family, case) for case in chosen), family)
        self.assertIn("c19b-land-programs-off", chosen)
        self.assertLess(len(chosen), len(self.uses.cases))

    def test_every_adapter_and_fixture_but_the_fake_programs_has_a_case(self):
        unused = {path for path in self.uses.named if not path.startswith("tools/") and not self.uses.users(path)}
        self.assertLessEqual(unused, {"fixtures/fake_cli.py"})


if __name__ == "__main__":
    unittest.main()
