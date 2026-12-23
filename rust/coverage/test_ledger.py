"""Freshness test of the test-coverage ledger, docs/rust-port/COVERAGE.md.

Run: python3 -m unittest discover -s rust/coverage -p 'test_*.py'

It regenerates the ledger and fails on any difference: a new, renamed or removed Python test
class, a changed test count, a changed verdict or its evidence, or a manual verdict for a class
that no longer exists. No network; reads the checkout only.
"""
from __future__ import annotations

import ast
import os
import sys
import tempfile
import textwrap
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


class TestStepCases(unittest.TestCase):
    """A step case credits the frozen functions its Python reference step calls (slice A2a)."""

    def test_a_step_names_the_functions_of_its_run_function_and_its_helpers(self):
        steps = ledger.step_functions()
        satisfy = steps[("gate", "satisfy")]
        # called by the step's own function, and through the module's helpers
        self.assertTrue({"apply_technical_approval", "build_policy_approval_record",
                         "approval_review_content_id", "validate_technical_approval_commit"} <= satisfy)
        self.assertNotIn("DEFAULT_STATE_PATH", satisfy)  # read, never called
        self.assertEqual(steps[("bundle", "assert-not-rejected")],
                         {"assert_bundle_not_rejected", "resolve_rejected_marker_path"})

    def test_a_function_the_rust_step_only_recomposes_is_not_credited(self):
        steps = ledger.step_functions()
        # the reference steps call them, the Rust steps recompose them (Txn, the shared floor body)
        self.assertIn("commit_gate_policy_floor", steps[("policy", "floor-commit")])
        self.assertIn("state_transaction", steps[("gate", "satisfy")])
        self.assertEqual(ledger.STEP_RECOMPOSED, {"state_transaction", "_run", "commit_gate_policy_floor"})
        credited = set().union(*steps.values()) - ledger.STEP_RECOMPOSED
        self.assertFalse(credited & ledger.STEP_RECOMPOSED)

    def test_a_replaced_step_keeps_only_the_calls_of_a_definition_it_delegates_to(self):
        def write(root, name, text):
            with open(os.path.join(root, name), "w", encoding="utf-8") as fh:
                fh.write(textwrap.dedent(text))

        with tempfile.TemporaryDirectory() as root:
            write(root, "steps_a.py", """
                def old_run(ctx):
                    ws.stale_call()
                def other_run(ctx):
                    ws.delegated_call()
                S = [Step("n", "old", {}, old_run), Step("n", "other", {}, other_run)]
                """)
            write(root, "steps_b.py", """
                from steps_a import other_run as inner
                def new_old(ctx):
                    ws.fresh_call()
                def new_other(ctx):
                    ws.fresh_call()
                    return inner(ctx)
                S = [Step("n", "old", {}, new_old), Step("n", "other", {}, new_other)]
                """)
            steps = ledger.step_functions(root)
        self.assertEqual(steps[("n", "old")], {"fresh_call"})  # replaced, not delegated
        self.assertEqual(steps[("n", "other")], {"fresh_call", "delegated_call"})

    def test_the_step_is_read_past_the_global_options(self):
        argv = ["sh", "-c", "x", "sh", "{PYTHON}", "{PARITY}/tools/steps/step.py",
                "--now", "t", "--repo-root", ".", "gate", "check", "--stage", "plan"]
        self.assertEqual(ledger.step_call(argv), ("gate", "check"))
        self.assertIsNone(ledger.step_call(["{PYTHON}", "{WF}/scripts/workflow_state.py", "--x"]))
        self.assertIsNone(ledger.step_call(["{PYTHON}", "{PARITY}/tools/steps/step.py", "gate"]))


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

    def test_a_name_in_a_negative_sentence_is_not_evidence(self):
        text = "\n".join([
            "`TestA` is mirrored by the cases. Waiting: `TestB`'s guard half",
            "(the commands' guards). Left for later slices: `TestC` (it patches",
            "`_fn`, which has no Rust counterpart), e.g. `TestD`.",
            "",
            "Command execution in `TestE` and `TestF` remain outside this slice's",
            "decision corpus. The cases mirror `TestG`.",
            "",
            "- `TestH` waits for slice P9.",
            "- `TestI`: its other rows.",
        ])
        yes, no = ledger._markdown_split(text)
        self.assertEqual({w for w in yes if w.startswith("Test")}, {"TestA", "TestG", "TestI"})
        self.assertEqual({w for w in no if w.startswith("Test")},
                         {"TestB", "TestC", "TestD", "TestE", "TestF", "TestH"})

    def test_a_source_line_is_one_sentence(self):
        yes, no = ledger._source_split("# mirrors TestA\n# TestB is not mirrored\n")
        self.assertIn("TestA", yes)
        self.assertNotIn("TestB", yes)
        self.assertIn("TestB", no)

    def test_every_negative_phrase_is_lower_case(self):
        for p in ledger.NEGATIVE_PHRASES:
            self.assertEqual(p, p.lower())
            self.assertTrue(ledger.is_negative(f"`TestX` {p.upper()} here"))


def _row(cls, fns=(), category="behaviour", subjects=(), module="workflow_x_test.py"):
    return dict(module=module, cls=cls, tests=1, category=category, fns=list(fns),
                generator_via=[], subjects=list(subjects), repo_root=False)


class TestComputedVerdicts(unittest.TestCase):
    CASES = {"ported_fn"}

    def _decide(self, row, manual=None):
        return ledger.decide(row, {}, {}, self.CASES, set(), {"port_only_fn"}, manual or {}, {})

    def test_a_doc_text_name_calling_a_ported_function_is_not_exempted(self):
        row = _row("TestFooCommand", [("workflow_state", "ported_fn")], "doc-text", ["a.md"])
        self.assertEqual(self._decide(row)[0], "function-covered")

    def test_a_doc_text_name_with_an_unported_function_needs_a_verdict(self):
        row = _row("TestFooCommand", [("workflow_state", "ported_fn"), ("workflow_state", "gone")],
                   "doc-text", ["a.md"])
        verdict, evidence = self._decide(row)
        self.assertEqual(verdict, "needs-verdict")
        self.assertIn("calls a ported function", evidence)

    def test_a_doc_text_exemption_names_its_trigger_and_subject(self):
        row = _row("TestFooCommand", (), "doc-text", ["the command files", "a.md"])
        verdict, evidence = self._decide(row)
        self.assertEqual(verdict, "exempt-candidate")
        self.assertIn("`Command`", evidence)
        self.assertIn("`a.md`", evidence)

    def test_a_doc_text_name_with_no_subject_needs_a_verdict(self):
        row = _row("TestFooCommand", (), "doc-text", ())
        self.assertEqual(self._decide(row)[0], "needs-verdict")

    def test_a_live_name_without_the_repository_root_needs_a_verdict(self):
        row = _row("TestFooLive", (), "live-repo")
        self.assertEqual(self._decide(row)[0], "needs-verdict")

    def test_the_tiers_of_a_function_covered_row(self):
        row = _row("TestFoo", [("workflow_state", "port_only_fn")])
        self.assertEqual(self._decide(row)[0], "function-covered")
        self.assertEqual(row["tiers"], ["ported, no own case", "one function"])

    def test_retention_port_only_tier(self):
        row = _row("RetentionExample", [("workflow_retention", "port_only_fn")], "retention")
        verdict, evidence = self._decide(row)
        self.assertEqual(verdict, "function-covered")
        self.assertIn("ported, no own case", row["tiers"])
        self.assertIn("ported, no own case", evidence)

    def test_retention_checks_all_referenced_functions(self):
        row = _row("RetentionExample", [("workflow_retention", "ported_fn"),
                                        ("workflow_retention", "missing")], "retention")
        verdict, evidence = self._decide(row)
        self.assertEqual(verdict, "needs-verdict")
        self.assertIn("no parity case: `missing`", evidence)
        self.assertEqual(self._decide(_row("RetentionExample", [], "retention"))[0], "needs-verdict")
        self.assertEqual(self._decide(_row("RetentionExample", [("workflow_retention", "ported_fn")],
                                           "retention"))[0], "function-covered")

    def test_explicit_unported_table_still_applies(self):
        from unittest.mock import patch
        with patch.dict(ledger.UNPORTED_COMPONENTS, {"retention": "an unported component"}):
            self.assertEqual(self._decide(_row("RetentionExample", [], "retention")),
                             ("not-ported", "an unported component"))

    def test_a_manual_function_covered_verdict_runs_the_function_check(self):
        manual = {"workflow_x_test.py::TestFoo": dict(verdict="function-covered", reason="r")}
        ok = _row("TestFoo", [("workflow_state", "ported_fn")])
        self.assertEqual(self._decide(ok, manual)[0], "function-covered")
        for fns in ([("workflow_state", "gone")], []):
            with self.assertRaisesRegex(ledger.LedgerError, "function check fails"):
                self._decide(_row("TestFoo", fns), manual)

    def test_the_decision_log_is_no_evidence(self):
        self.assertTrue(os.path.isfile(os.path.join(ledger.ROOT, ledger.DECISIONS_PATH)))
        files = ledger._evidence_files()
        self.assertNotIn(ledger.DECISIONS_PATH, files)
        self.assertTrue(any(f.startswith("rust/crates/") and f.endswith(".md") for f in files))

    def test_only_a_manual_entry_makes_a_class_exempt(self):
        manual = {"workflow_x_test.py::TestFoo": dict(verdict="exempt", reason="r")}
        self.assertEqual(self._decide(_row("TestFoo"), manual)[0], "exempt")
        rows = ledger.build()
        exempt = {f"{r['module']}::{r['cls']}" for r in rows if r["verdict"] == "exempt"}
        self.assertTrue(exempt)
        self.assertEqual(exempt, {k for k, v in ledger.load_manual().items()
                                  if v["verdict"] == "exempt"})


class TestNotes(unittest.TestCase):
    def test_a_negative_only_name_is_noted_on_any_verdict(self):
        row = _row("TestFoo", [("workflow_state", "ported_fn")])
        verdict, evidence = ledger.decide(row, {}, {"TestFoo": {"docs/x.md"}}, {"ported_fn"},
                                          set(), set(), {}, {})
        self.assertEqual(verdict, "function-covered")
        self.assertIn("named only negatively in `docs/x.md`", evidence)


class TestSubjects(unittest.TestCase):
    def _cls(self, source):
        return ast.parse(textwrap.dedent(source)).body[0]

    def test_a_docstring_only_file_mention_is_not_a_read(self):
        cls = self._cls("""
            class TestFoo:
                \"\"\"Binds `PLAN.md`'s wording.\"\"\"
                def test_a(self):
                    "Also `OTHER.md`."
                    return read("READ.md")
            """)
        self.assertEqual(ledger._subjects(cls), ["READ.md"])

    def test_a_class_whose_only_mention_is_a_docstring_has_no_subject(self):
        cls = self._cls("""
            class TestFoo:
                \"\"\"Checks `PLAN.md`.\"\"\"
                def test_a(self):
                    self.assertTrue(SPEC.exists())
            """)
        self.assertEqual(ledger._subjects(cls), [])


class TestGeneratorHelpers(unittest.TestCase):
    SOURCE = """
def _gen(repo):
    run(["bash", "scripts/prepare-ai-review.sh", "base", "plan"])

def copy_scripts(d):
    for name in ("prepare-ai-review.sh",):
        pass

class Fixture:
    def reach(self):
        return _gen(self.repo)

class TestUses(unittest.TestCase):
    def test_x(self):
        Fixture().reach()

class TestLocal(unittest.TestCase):
    def test_x(self):
        reach = lambda: None
        copy_scripts("d")
"""

    def test_a_helper_chain_that_runs_the_generator_is_found(self):
        import ast
        tree = ast.parse(self.SOURCE)
        gen = ledger.generator_helpers(tree, {})
        self.assertEqual(gen, {"_gen", "reach"})
        classes = {n.name: n for n in tree.body if isinstance(n, ast.ClassDef)}
        self.assertEqual(ledger._helper_calls(classes["TestUses"]) & gen, {"reach"})
        self.assertEqual(ledger._helper_calls(classes["TestLocal"]) & gen, set())

    def test_helper_command_is_evidence_but_not_function_coverage(self):
        tree = ast.parse(self.SOURCE)
        cls = next(n for n in tree.body if isinstance(n, ast.ClassDef) and n.name == "TestUses")
        row = _row("TestUses", category="generator")
        row["generator_via"] = sorted(ledger._helper_calls(cls) & ledger.generator_helpers(tree, {}))
        verdict, evidence = ledger.decide(row, {}, {}, set(), set(), set(), {}, {})
        self.assertEqual(verdict, "needs-verdict")
        self.assertIn("references no function of a ported module", evidence)
        self.assertIn("runs `prepare-ai-review.sh` through helpers `reach`", evidence)
        row["fns"] = [("workflow_state", "covered")]
        verdict, evidence = ledger.decide(row, {}, {}, {"covered"}, set(), set(), {}, {})
        self.assertEqual(verdict, "function-covered")
        self.assertIn("runs `prepare-ai-review.sh`", evidence)


if __name__ == "__main__":
    unittest.main()
