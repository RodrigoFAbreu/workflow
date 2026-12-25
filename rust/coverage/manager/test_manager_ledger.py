"""The Manager's test ledger: freshness, the inventory reader and the verdict rules.

Run: python3 -m unittest discover -s rust/coverage -p 'test_*.py'
"""
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import manager_ledger as ledger  # noqa: E402

INVENTORY = {"test_a.py": {"A": [2, 0], "B": [0, 2]}, "test_none.py": {}}


class Freshness(unittest.TestCase):
    def test_the_document_is_fresh(self):
        self.assertEqual(ledger.main(["--check"]), 0)

    def test_the_inventory_is_of_the_component_pin(self):
        pin = json.loads((ledger.ROOT / "rust/parity/components/manager/oracle.json").read_text("utf-8"))
        self.assertEqual(pin["tag"], "v1.23.3", "a new reference needs a new COMMIT and --refresh")
        inventory = ledger.load_inventory()
        self.assertEqual(len(inventory), 38)
        self.assertEqual(ledger.INVENTORY.read_text("utf-8"), ledger.inventory_text(inventory))


class Collect(unittest.TestCase):
    def write(self, **files):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        tests = Path(temporary.name) / "tests"
        tests.mkdir()
        (tests / "__init__.py").touch()
        for name, text in files.items():
            (tests / f"{name}.py").write_text(text, "utf-8")
        return Path(temporary.name)

    def test_inherited_generated_imported_and_removed_tests(self):
        root = self.write(
            test_a="import unittest\n"
                   "class Mixin:\n    def test_m(self): pass\n"
                   "class A(unittest.TestCase):\n    def test_1(self): pass\n    def test_2(self): pass\n"
                   "class B(Mixin, A):\n    test_2 = None\n    def test_1(self): pass\n"
                   "class Generated(unittest.TestCase): pass\n"
                   "setattr(Generated, 'test_g', lambda self: None)\n",
            test_b="from test_a import A\n")
        self.assertEqual(ledger.collect(root), {
            "test_a.py": {"A": [2, 0], "B": [1, 1], "Generated": [1, 0]}, "test_b.py": {}})

    def test_a_module_that_does_not_import_is_refused(self):
        with self.assertRaisesRegex(ledger.LedgerError, "cannot load"):
            ledger.collect(self.write(test_a="import no_such_module\n"))

    def test_only_the_pinned_commit_is_read(self):
        with self.assertRaises((ledger.LedgerError, ledger.subprocess.SubprocessError)):
            ledger.require_reference(self.write())


class Verdicts(unittest.TestCase):
    def load(self, **files):
        with tempfile.TemporaryDirectory() as folder:
            for name, text in files.items():
                (Path(folder) / f"{name}.toml").write_text(text, "utf-8")
            return ledger.load_verdicts(INVENTORY, Path(folder))

    def test_a_verdict_shows_in_the_document(self):
        verdicts = self.load(c1='["test_a.py::A"]\nverdict = "mirrored"\nreason = "all of it"\n'
                                'evidence = ["rust/Cargo.toml"]\n', c2="# none\n")
        text = ledger.render(INVENTORY, verdicts)
        self.assertIn("| `test_a.py` | `A` | 2 | 0 | `mirrored` | all of it `rust/Cargo.toml` |", text)
        self.assertIn("| `test_a.py` | `B` | 0 | 2 | `not-ported` |", text)
        self.assertIn("| `test_none.py` | (no test class) |", text)

    def test_a_whole_module_can_be_a_candidate(self):
        verdicts = self.load(m0='["test_a.py"]\nverdict = "exempt-candidate"\nreason = "a tool"\n')
        self.assertEqual({key: entry["verdict"] for key, entry in verdicts.items()},
                         {"test_a.py::A": "exempt-candidate", "test_a.py::B": "exempt-candidate"})

    def test_refusals(self):
        entry = '["test_a.py::%s"]\nverdict = "%s"\nreason = "%s"\n'
        good = entry % ("A", "exempt-candidate", "why")
        for files, message in (
                ({"x": entry % ("Gone", "not-ported", "why")}, "no such test class"),
                ({"x": good, "y": good}, "another entry"),
                ({"x": good, "y": good.replace("::A", "")}, "another entry"),
                ({"x": good.replace("::A", "").replace("_a", "_none")}, "no such test class"),
                ({"x": good.replace("::A", "").replace("exempt-candidate", "not-ported")}, "whole module"),
                ({"x": entry % ("A", "done", "why")}, "unknown verdict"),
                ({"x": entry % ("A", "not-ported", " ")}, "reason"),
                ({"x": entry % ("A", "not-ported", "a | b")}, "reason"),
                ({"x": entry % ("A", "mirrored", "why")}, "evidence"),
                ({"x": good + 'evidence = ["rust/no-such-file"]\n'}, "no such evidence"),
                ({"x": good + 'evidence = ["../x"]\n'}, "no such evidence"),
                ({"x": good + 'note = "x"\n'}, "expected verdict")):
            with self.subTest(message=message), self.assertRaisesRegex(ledger.LedgerError, message):
                self.load(**files)


if __name__ == "__main__":
    unittest.main()
