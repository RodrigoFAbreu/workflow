#!/usr/bin/env python3
"""Tests of shipped_cases.py, with a stand-in for parity.py and made-up cases.

    python3 -m unittest test_shipped_cases

A case of the stand-in ends with the `status` its case.json names; `slow` hits its time limit the
first time, or every time when it is `always`; when it is `then dies`, the second run ends without a report.
"""

import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import shipped_cases as shipped  # noqa: E402

PARITY = r'''import json, os, pathlib, sys
args = sys.argv[1:]
value = lambda name: args[args.index(name) + 1]
cases = pathlib.Path(args[1])
assert cases.is_absolute()
assert os.listdir(os.environ["PARITY_RUST_TARGET"]) == ["workflow-manager"]
assert "--require-rust" in args
rows = []
for case in pathlib.Path(value("--cases-from")).read_text().split():
    spec = json.loads((cases / case / "case.json").read_text())
    status, seen = spec.get("status", "PASS"), cases / case / "seen"
    if spec.get("slow") == "then dies" and seen.exists():
        sys.exit(3)
    if spec.get("slow") == "always" or (spec.get("slow") and not seen.exists()):
        seen.write_text("")
        status = "ERROR"
        print(f"ERROR    {case}: {case}: rust side timed out after 5s")
    else:
        print(f"{status:8} {case}")
    rows.append([case, status, 0])
pathlib.Path(value("--report")).write_text(json.dumps({"cases": rows}))
'''
PROGRAM = "{RUST_TARGET}/workflow-manager"


class ShippedCases(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.cases = self.root / shipped.CASES["workflow-manager"]
        (self.root / "rust/parity").mkdir(parents=True)
        (self.root / "rust/parity/parity.py").write_text(PARITY)
        self.program = self.root / "packed"
        self.program.write_text("")
        self.program.chmod(0o755)

    def case(self, name, argv=(PROGRAM,), **more):
        (self.cases / name).mkdir(parents=True)
        spec = {"kind": "cli", "argv": {"rust": list(argv)}, **more}
        (self.cases / name / "case.json").write_text(json.dumps(spec))

    def run_it(self, minimum=1, versioned=None, component="workflow-manager"):
        data = self.root / "data.json"
        data.write_text(json.dumps({component: {"minimum": minimum, "versioned": versioned or {}}}))
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            code = shipped.main(["--component", component, "--program", str(self.program),
                                 "--repo", str(self.root), "--data", str(data),
                                 "--report", str(self.root / "report.json")])
        return code, out.getvalue()

    def test_the_cases_of_the_program_pass_and_the_others_are_named(self):
        self.case("a")
        self.case("b", ("sh", "-c", f"exec {PROGRAM} x"), status="DIVERGED")
        self.case("c", ("{RUST_TARGET}/workflow-manager-parity-cli",), status="FAIL")
        self.case("d", ("python", PROGRAM, "{RUST_TARGET}/workflow-manager-parity-shim"),
                  status="FAIL")
        self.case("e", ("sh",), status="FAIL")
        self.case("g", kind="function", function={"rust_shim": [PROGRAM]})
        self.case("f", status="FAIL")
        code, out = self.run_it(minimum=3, versioned={"f": "no version"})
        self.assertEqual(code, 0, out)
        for words in ("running 3 case(s) with the packed", "3 passed of 3 run, 4 not run", "needs workflow-manager-parity-cli",
                      "needs workflow-manager-parity-shim", "runs no program",
                      "without a version"):
            self.assertIn(words, out)
        self.assertNotIn("PASS ", out)
        self.assertIn("DIVERGED b", out)
        left = json.loads((self.root / "report.json").read_text())["not_run"]
        self.assertEqual(sorted(sum(left.values(), [])), ["c", "d", "e", "f"])

    def test_a_failed_case_fails(self):
        self.case("a")
        self.case("b", status="FAIL")
        code, out = self.run_it()
        self.assertEqual(code, 1)
        self.assertIn("1 case(s) did not pass: b (FAIL)", out)

    def test_a_skipped_case_fails(self):
        self.case("a", status="SKIP")
        self.assertEqual(self.run_it()[0], 1)

    def test_fewer_passes_than_the_data_file_says_fail(self):
        self.case("a")
        code, out = self.run_it(minimum=2)
        self.assertEqual(code, 1)
        self.assertIn("fewer than the 2", out)

    def test_no_case_fails_whatever_the_data_file_says(self):
        self.case("c", ("{RUST_TARGET}/workflow-manager-parity-cli",))
        code, out = self.run_it(minimum=0)
        self.assertEqual(code, 1)
        self.assertIn("no case ran", out)

    def test_a_case_that_hits_its_time_limit_is_run_again_alone(self):
        self.case("a", slow="once")
        self.case("b")
        code, out = self.run_it(minimum=2)
        self.assertEqual(code, 0, out)
        self.assertIn("running 1 case(s) again", out)
        self.case("c", slow="always")
        self.assertEqual(self.run_it()[0], 1)

    def test_a_run_without_a_report_fails(self):
        self.case("a", slow="then dies")
        code, out = self.run_it()
        self.assertEqual(code, 1)
        self.assertIn("parity.py exited 3 and wrote no report", out)

    def test_the_repository_may_be_named_from_here(self):
        self.addCleanup(os.chdir, os.getcwd())
        os.chdir(self.root)
        self.case("a")
        self.root = Path(".")
        self.assertEqual(self.run_it()[0], 0)

    def test_the_data_file_asks_for_no_more_cases_than_there_are(self):
        repo = Path(__file__).resolve().parents[2]
        for component, wanted in json.loads(shipped.DATA.read_text(encoding="utf-8")).items():
            ids, _ = shipped.classify(repo / shipped.CASES[component], component, list(wanted["versioned"]))
            self.assertGreaterEqual(len(ids), wanted["minimum"])

    def test_the_set_of_the_controller_is_its_shipped_cases_and_every_other_one_has_a_reason(self):
        repo = Path(__file__).resolve().parents[2]
        cases = repo / shipped.CASES["workflow-controller"]
        ids, left = shipped.classify(cases, "workflow-controller", [])
        self.assertEqual(ids, sorted(path.parent.name for path in cases.glob("shipped-*/case.json")))
        self.assertIn("shipped-admit", ids)
        for why in left:
            self.assertRegex(why, r"^(runs no program of the build|needs workflow-controller-parity-\w+( and \S+)*)$")
        total = len(ids) + sum(map(len, left.values()))
        self.assertEqual(total, len(list(cases.rglob("case.json"))))

    def test_a_stale_name_in_the_data_file_fails(self):
        self.case("a")
        code, out = self.run_it(versioned={"gone": "x"})
        self.assertEqual(code, 1)
        self.assertIn("would not run anyway: gone", out)

    def test_refusals(self):
        self.case("a")
        self.program.chmod(0o644)
        self.assertIn("is not a program", self.run_it()[1])
        self.assertIn("no case ran", self.run_it_as_program("workflow"))
        with contextlib.redirect_stderr(io.StringIO()) as out:
            code = shipped.main(["--component", "workflow", "--program", str(self.program)])
        self.assertEqual((code, out.getvalue()), (1, "shipped_cases.py: shipped_cases.json has no entry for workflow\n"))

    def run_it_as_program(self, component):
        self.program.chmod(0o755)
        (self.root / shipped.CASES[component]).mkdir(parents=True)
        return self.run_it(component=component)[1]


if __name__ == "__main__":
    unittest.main()
