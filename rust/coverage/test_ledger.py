"""Freshness test of the test-coverage ledger, docs/rust-port/COVERAGE.md.

Run: python3 -m unittest discover -s rust/coverage -p 'test_*.py'

It regenerates the ledger and fails on any difference: a new, renamed or removed Python test
class, a changed test count, a changed verdict or its evidence, or a manual verdict for a class
that no longer exists. No network; reads the checkout only.
"""
from __future__ import annotations

import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import ledger  # noqa: E402


class TestLedgerIsFresh(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rows = ledger.build()
        cls.text = ledger.render(cls.rows)

    def test_the_committed_ledger_equals_a_regeneration(self):
        with open(os.path.join(ledger.ROOT, ledger.LEDGER_PATH), encoding="utf-8") as fh:
            committed = fh.read()
        self.assertTrue(
            committed == self.text,
            f"{ledger.LEDGER_PATH} is stale: run python3 rust/coverage/ledger.py --write",
        )

    def test_the_generation_is_deterministic(self):
        self.assertEqual(self.text, ledger.generate())

    def test_the_ledger_holds_no_absolute_path(self):
        self.assertNotIn(ledger.ROOT, self.text)
        self.assertNotIn(os.path.expanduser("~"), self.text)

    def test_every_class_has_a_known_category_and_verdict(self):
        for r in self.rows:
            self.assertIn(r["category"], ledger.CATEGORIES, r["cls"])
            self.assertIn(r["verdict"], ledger.VERDICTS, r["cls"])
            self.assertTrue(r["evidence"] or r["verdict"] == "needs-verdict", r["cls"])

    def test_every_manual_verdict_names_an_existing_class(self):
        keys = {f"{r['module']}::{r['cls']}" for r in self.rows}
        self.assertEqual(set(ledger.load_manual()) - keys, set())


class TestManualVerdictRules(unittest.TestCase):
    def _load(self, body):
        with tempfile.TemporaryDirectory() as d:
            p = os.path.join(d, "v.toml")
            with open(p, "w", encoding="utf-8") as fh:
                fh.write(body)
            return ledger.load_manual(p)

    def test_a_manual_verdict_needs_a_reason(self):
        with self.assertRaisesRegex(ledger.LedgerError, "needs a reason"):
            self._load('["m.py::C"]\nverdict = "mirrored"\n')

    def test_an_unknown_verdict_is_refused(self):
        with self.assertRaisesRegex(ledger.LedgerError, "unknown verdict"):
            self._load('["m.py::C"]\nverdict = "covered"\nreason = "r"\n')

    def test_a_reason_is_one_table_cell(self):
        with self.assertRaisesRegex(ledger.LedgerError, "one line"):
            self._load('["m.py::C"]\nverdict = "mirrored"\nreason = "a | b"\n')


class TestNotMirroredLists(unittest.TestCase):
    def test_a_name_only_inside_a_not_mirrored_list_is_not_evidence(self):
        text = "\n".join([
            "Mirrored: `TestA`.",
            "",
            "Not mirrored, and why:",
            "- `TestB` stays in Python,",
            "  and so does `TestC`.",
            "",
            "- `TestD` too.",
            "",
            "After the list: `TestE`.",
            "## Next",
            "`TestF`",
        ])
        yes, no = ledger._markdown_split(text)
        self.assertEqual({w for w in yes if w.startswith("Test")}, {"TestA", "TestE", "TestF"})
        self.assertEqual({w for w in no if w.startswith("Test")}, {"TestB", "TestC", "TestD"})


if __name__ == "__main__":
    unittest.main()
