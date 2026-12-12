"""--shard, --jobs, --report, `list --names` and `coverage`: how CI splits the
corpus over parallel jobs and proves every case ran exactly once."""
import contextlib
import io
import json
import random
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import parity  # noqa: E402

PY = sys.executable
PROG = "import sys\nprint('hello', sys.argv[1:])\n"


def run(*argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = parity.main(list(argv))
    return code, out.getvalue(), err.getvalue()


class FakeCase:
    def __init__(self, cid):
        self.id = cid


IDS = ["fp-a-%02d" % n for n in range(9)] + ["git-b-%02d" % n for n in range(7)] + ["z-%d" % n for n in range(7)]
COSTS = {cid: (i + 1) ** 2 for i, cid in enumerate(IDS)}


class SelectShardTest(unittest.TestCase):
    def test_the_shards_cover_every_case_exactly_once(self):
        cases = [FakeCase(c) for c in IDS]
        for n in range(1, len(IDS) + 3):
            with self.subTest(n=n):
                picked = [c.id for i in range(1, n + 1) for c in parity.select_shard(cases, (i, n), COSTS)]
                self.assertEqual(sorted(picked), sorted(IDS))
                self.assertEqual(len(picked), len(set(picked)))

    def test_the_selection_is_deterministic(self):
        cases = [FakeCase(c) for c in IDS]
        shuffled = list(cases)
        random.Random(7).shuffle(shuffled)
        # Equal weights exercise both the case-id and the shard-index tie breaks.
        costs = dict.fromkeys(IDS, 1)
        for n in (2, 3, 5):
            for i in range(1, n + 1):
                with self.subTest(shard="%d/%d" % (i, n)):
                    for picked in (cases, shuffled):
                        ids = [c.id for c in parity.select_shard(picked, (i, n), costs)]
                        self.assertEqual(ids, sorted(IDS)[i - 1::n])

    def test_synthetic_loads_differ_by_at_most_two_percent(self):
        cases = [FakeCase(c) for c in IDS]
        for n in (2, 3):
            loads = [sum(COSTS[c.id] for c in parity.select_shard(cases, (i, n), COSTS))
                     for i in range(1, n + 1)]
            self.assertLessEqual(max(loads) - min(loads), 0.02 * sum(loads) / n)

    def test_a_missing_case_gets_the_table_median(self):
        costs = {"a": 10, "b": 9, "c": 5, "d": 1}
        cases = [FakeCase(c) for c in [*costs, "unknown"]]
        # The median is 7, so the unknown case goes on shard 2 between b and c
        # in the assignment order and leaves both shards with load 16.
        first = parity.select_shard(cases, (1, 2), costs)
        second = parity.select_shard(cases, (2, 2), costs)
        self.assertEqual([c.id for c in first], ["a", "c", "d"])
        self.assertEqual([c.id for c in second], ["b", "unknown"])

    def test_no_shard_is_every_case(self):
        cases = [FakeCase(c) for c in IDS]
        self.assertEqual(parity.select_shard(cases, None), cases)

    def test_parse_shard(self):
        self.assertEqual(parity.parse_shard("1/1"), (1, 1))
        self.assertEqual(parity.parse_shard("3/4"), (3, 4))
        for bad in ("0/2", "3/2", "1/0", "2", "a/b", "1/2/3", " 1/2", "-1/2", "01/2", ""):
            with self.subTest(bad=bad), self.assertRaises(Exception):
                parity.parse_shard(bad)


class ShardCommandTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.tmp = Path(self._tmp.name)
        (self.tmp / "prog.py").write_text(PROG)
        self.cases = self.tmp / "cases"
        self.ids = ["b-%d" % n for n in range(4)] + ["a-%d" % n for n in range(3)]
        for cid in self.ids:
            self.make(cid)
        self.reports = self.tmp / "reports"

    def make(self, cid, rust_arg="x", rust=None):
        d = self.cases / cid
        d.mkdir(parents=True, exist_ok=True)
        argv = {"python": [PY, str(self.tmp / "prog.py"), "x"], "rust": [PY, str(self.tmp / "prog.py"), rust_arg]}
        if rust is not None:
            argv["rust"] = rust or None  # [] means "rust": null
        (d / "case.json").write_text(json.dumps({"id": cid, "kind": "cli", "argv": argv}))
        return d

    def shard_runs(self, n, commands=("both", "check"), jobs="1"):
        out = {}
        for command in commands:
            for i in range(1, n + 1):
                code, stdout, stderr = run(command, str(self.cases), "--shard", "%d/%d" % (i, n), "--jobs", jobs,
                                           "--report", str(self.reports / ("%s-%d.json" % (command, i))))
                out[(command, i)] = (code, stdout, stderr)
        return out

    def test_shards_run_their_slice_and_report_it(self):
        self.assertEqual(run("record", str(self.cases))[0], 0)
        runs = self.shard_runs(3)
        for (command, i), (code, stdout, _) in runs.items():
            self.assertEqual(code, 0, stdout)
            report = json.loads((self.reports / ("%s-%d.json" % (command, i))).read_text())
            self.assertEqual(report["command"], command)
            self.assertEqual(report["shard"], "%d/3" % i)
            self.assertEqual(report["exit_code"], 0)
            ran = [row[0] for row in report["cases"]]
            code, listed, _ = run("list", str(self.cases), "--names", "--shard", "%d/3" % i)
            self.assertEqual(code, 0)
            self.assertEqual(ran, listed.splitlines())
            self.assertEqual(report["summary"], {"PASS": len(ran)})
            self.assertIn("shard %d/3: %d case(s)" % (i, len(ran)), stdout)
            for cid in ran:
                self.assertIn("PASS     %s" % cid, stdout)
        code, stdout, stderr = run("coverage", str(self.reports), str(self.cases))
        self.assertEqual(code, 0, stdout + stderr)
        self.assertIn("coverage both: 7 case(s) in 3 shard(s); summary: 7 PASS", stdout)
        self.assertIn("coverage check: 7 case(s) in 3 shard(s); summary: 7 PASS", stdout)

    def test_the_shard_totals_equal_an_unsharded_run(self):
        self.make("a-1", rust_arg="different")  # one FAIL, in whichever shard holds it
        whole = run("both", str(self.cases), "--report", str(self.tmp / "whole.json"))
        self.assertEqual(whole[0], 1)
        self.shard_runs(2, commands=("both",))
        totals = {}
        for i in (1, 2):
            for k, v in json.loads((self.reports / ("both-%d.json" % i)).read_text())["summary"].items():
                totals[k] = totals.get(k, 0) + v
        self.assertEqual(totals, json.loads((self.tmp / "whole.json").read_text())["summary"])
        self.assertEqual(totals, {"PASS": 6, "FAIL": 1})
        # A failed shard fails coverage, even though every case ran once.
        code, _, stderr = run("coverage", str(self.reports), str(self.cases), "--commands", "both")
        self.assertEqual(code, 1)
        self.assertIn("the shard exited 1", stderr)

    def test_jobs_keep_the_order_and_the_results(self):
        self.assertEqual(run("record", str(self.cases))[0], 0)
        one = run("both", str(self.cases), "--jobs", "1")
        four = run("both", str(self.cases), "--jobs", "4")
        self.assertEqual(one[0], 0, one[1])
        self.assertEqual(one, four)
        self.assertIn("summary: 7 PASS", four[1])

    def test_list_names(self):
        code, stdout, _ = run("list", str(self.cases), "--names")
        self.assertEqual(code, 0)
        self.assertEqual(stdout.splitlines(), sorted(self.ids))

    def coverage_fails(self, *needles, commands="both,check"):
        code, stdout, stderr = run("coverage", str(self.reports), str(self.cases), "--commands", commands)
        self.assertEqual(code, 1, stdout + stderr)
        for needle in needles:
            self.assertIn(needle, stderr)

    def test_coverage_fails_on_a_missing_shard(self):
        run("record", str(self.cases))
        self.shard_runs(3)
        (self.reports / "check-2.json").unlink()
        self.coverage_fails("check: shards [1, 3], expected each of 1..3 once", "check: 2 case(s) never ran")

    def test_coverage_fails_on_a_duplicated_shard(self):
        run("record", str(self.cases))
        self.shard_runs(2)
        (self.reports / "both-9.json").write_text((self.reports / "both-1.json").read_text())
        self.coverage_fails("both: shards [1, 1, 2], expected each of 1..2 once", "case(s) ran more than once")

    def test_coverage_fails_on_mixed_shard_counts(self):
        run("record", str(self.cases))
        self.shard_runs(2, commands=("both",))
        run("both", str(self.cases), "--shard", "3/3", "--report", str(self.reports / "both-3.json"))
        self.coverage_fails("both: the reports disagree on the shard count: [2, 3]", commands="both")

    def test_coverage_fails_on_a_case_no_shard_ran(self):
        run("record", str(self.cases))
        self.shard_runs(2)
        self.make("c-new")
        self.coverage_fails("both: 1 case(s) never ran: c-new", "check: 1 case(s) never ran: c-new")

    def test_coverage_fails_on_a_case_that_is_not_in_the_target(self):
        run("record", str(self.cases))
        self.shard_runs(1, commands=("both",))
        report = json.loads((self.reports / "both-1.json").read_text())
        report["cases"].append(["ghost", "PASS", 0.0])
        (self.reports / "both-1.json").write_text(json.dumps(report))
        self.coverage_fails("is not a case of", "ghost", commands="both")

    def test_coverage_fails_without_reports_or_with_an_unsharded_one(self):
        self.coverage_fails("both: no report", "check: no report")
        run("record", str(self.cases))
        run("both", str(self.cases), "--report", str(self.reports / "both.json"))
        self.coverage_fails("both: both.json: shard None is not I/N", commands="both")

    def test_binaries_names_every_rust_target_binary(self):
        self.make("a-0", rust=["sh", "-c", '"$0"', "{RUST_TARGET}/zeta-shim"])
        self.make("a-1", rust=["{RUST_TARGET}/alpha", "--op"])
        self.make("a-2", rust=[])
        code, stdout, _ = run("binaries", str(self.cases))
        self.assertEqual(code, 0)
        self.assertEqual(stdout.splitlines(), ["alpha", "zeta-shim"])
        self.make("a-2", rust=["{RUST_TARGET}/../escape"])
        code, _, stderr = run("binaries", str(self.cases))
        self.assertEqual(code, 2)
        self.assertIn("a-2: {RUST_TARGET}/.. is not a binary name", stderr)

    def test_binaries_fails_when_no_case_runs_one(self):
        code, _, stderr = run("binaries", str(self.cases))
        self.assertEqual(code, 2)
        self.assertIn("no case under", stderr)

    def test_require_rust_refuses_a_skip_of_a_ported_case(self):
        run("record", str(self.cases))
        self.make("a-0", rust=[str(self.tmp / "no-such-binary")])  # ported, binary absent
        self.make("a-1", rust=[])                                   # "rust": null
        code, stdout, _ = run("check", str(self.cases))
        self.assertEqual(code, 0, stdout)
        self.assertIn("SKIP     a-0: rust-missing", stdout)
        self.assertIn("SKIP     a-1: rust-missing", stdout)
        code, stdout, _ = run("check", str(self.cases), "--require-rust", "--report", str(self.tmp / "r.json"))
        self.assertEqual(code, 1, stdout)
        self.assertIn('ERROR    a-0: SKIP (rust-missing) of a case with a Rust command', stdout)
        self.assertIn("SKIP     a-1: rust-missing", stdout)
        report = json.loads((self.tmp / "r.json").read_text())
        self.assertEqual(report["summary"], {"ERROR": 1, "SKIP": 1, "PASS": 5})

    def test_coverage_fails_on_a_skip_of_a_ported_case(self):
        run("record", str(self.cases))
        self.make("a-1", rust=[])
        self.shard_runs(2)
        code, stdout, stderr = run("coverage", str(self.reports), str(self.cases))
        self.assertEqual(code, 0, stdout + stderr)  # the "rust": null case may SKIP
        self.assertIn("1 SKIP", stdout)
        self.make("a-0", rust=[str(self.tmp / "no-such-binary")])
        self.shard_runs(2)  # without --require-rust, so the shards exit 0
        self.coverage_fails("both: 1 case(s) with a Rust command were SKIPped (a missing binary?): a-0",
                            "check: 1 case(s) with a Rust command were SKIPped (a missing binary?): a-0")

    def test_shard_argument_errors(self):
        for bad in ("0/2", "3/2", "x"):
            with self.subTest(bad=bad), contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                parity.main(["both", str(self.cases), "--shard", bad])
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            parity.main(["both", str(self.cases), "--jobs", "0"])


if __name__ == "__main__":
    unittest.main()
