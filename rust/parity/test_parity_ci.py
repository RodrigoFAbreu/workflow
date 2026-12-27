"""Coverage replay and bytecode proof at the report and child-process boundaries."""
import copy
import contextlib
import io
import itertools
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import fingerprint
import live_plan
import parity
import parity_ci
import recordings
from recordings import case_digest
from test_changed import git
from test_fingerprint import example_fingerprint


class ParityCITest(unittest.TestCase):
    def setUp(self):
        self.temp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.source = {"run_id": "42", "head_sha": "a" * 40, "event": "push", "ref": "refs/heads/main"}
        self.fingerprint = example_fingerprint()
        self.target = self.temp / "rust/parity/cases"
        for name in ("alpha", "beta", "gamma", "delta"):
            path = self.target / name
            path.mkdir(parents=True)
            (path / "case.json").write_text(json.dumps({
                "id": name, "kind": "cli",
                "argv": {"python": ["{PYTHON}", "-c", "pass"], "rust": ["{PYTHON}", "-c", "pass"]},
            }))
        self.cases = parity.discover(str(self.target))

    def commit(self, message):
        git(self.temp, "add", "-A")
        git(self.temp, "commit", "-qm", message)

    def write_recordings(self):
        for case in self.cases:
            parity.write_expected(case, parity.run_side(case, "python"))

    def run_ci(self, command, event, ref, *flags, error=None):
        head = parity_ci.git(self.temp, "rev-parse", "HEAD")
        output = self.temp / "output"
        stderr, stdout = io.StringIO(), io.StringIO()
        argv = [command, str(self.temp / "reports"), "--target", str(self.target),
                "--shards", "1", "--audit", '{"workflow":"green"}', "--manifest", str(self.temp / "manifest.json"), *flags]
        (self.temp / "manifest.json").write_text(json.dumps(recordings.EMPTY))
        with (patch.dict(os.environ, {"GITHUB_SHA": head, "GITHUB_REF": ref, "GITHUB_EVENT_NAME": event,
                                      "GITHUB_RUN_ID": "42", "GITHUB_OUTPUT": str(output), "PARITY_BYTECODE": "0"}),
              patch.object(parity, "REPO", self.temp),
              patch.object(parity, "python_scripts", return_value=self.temp / "scripts"),
              patch.object(parity_ci.oracle, "scripts_digest", return_value=self.fingerprint["fields"]["oracle_scripts"]),
              patch.object(parity_ci.fingerprint, "probe", return_value=self.fingerprint),
              contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr)):
            code = parity_ci.main(argv)
        self.stdout = stdout.getvalue()
        self.assertEqual(code, int(error is not None), stderr.getvalue())
        if error is not None:
            self.assertIn(error, stderr.getvalue())
        return head

    def selected(self, event, *, base=None, forced=False, cases=None, reasons=None):
        """(changed, whole) of `selection` in the repository of this test."""
        args = SimpleNamespace(force_full=forced, bytecode_proof=False, release=False, base=base, manifest=None,
                               audit='{"workflow":"green"}')
        with contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()):
            cases = cases or self.cases
            changed, whole, _ = parity_ci.selection(args, cases[0].component, cases, self.target,
                                                    {"event": event}, reasons)
        self.stdout = out.getvalue()
        return changed, whole

    def test_schedule_dispatch_and_routine_modes(self):
        for event, force, expected in (("schedule", False, (None, "forced-full")),
                                       ("workflow_dispatch", True, (None, "forced-full")),
                                       ("push", False, (None, "no-green-base")),
                                       ("workflow_dispatch", False, (None, None))):
            with self.subTest(event=event, force=force):
                self.assertEqual(self.selected(event, forced=force), expected)
        self.assertEqual(parity_ci.select_live(self.cases, recordings.EMPTY, self.fingerprint, "sha1", None, None),
                         {case.id: "unstamped" for case in self.cases})

    def test_pr_diff_uses_discovered_directories_and_drops_deleted_ids(self):
        nested = self.target / "group/deeper/gamma"
        nested.parent.mkdir(parents=True)
        (self.target / "gamma").rename(nested)
        (self.target / "alpha/input").mkdir()
        (self.target / "alpha/input/file").write_text("same file through the rename\n")
        git(self.temp, "init", "-q")
        self.commit("base")

        (self.target / "alpha").rename(self.target / "alpha-renamed")
        spec_path = self.target / "alpha-renamed/case.json"
        spec = json.loads(spec_path.read_text())
        spec["id"] = "alpha-renamed"
        spec_path.write_text(json.dumps(spec))
        git(self.temp, "rm", "-qr", str(self.target / "beta"))
        (nested / "expected").mkdir()
        (nested / "expected/out").write_text("updated\n")
        (self.target / "group/shared").write_text("outside the nested case\n")
        self.commit("rename, delete and change a nested recording")

        cases = parity.discover(str(self.target))
        self.assertEqual({case.id for case in cases}, {"alpha-renamed", "delta", "gamma"})
        self.assertEqual(self.selected("pull_request", cases=cases)[0],
                         {"alpha-renamed": "own-directory", "gamma": "own-directory"})

    def test_pr_runs_every_case_the_broad_selector_picks(self):
        for cid, argv in (("alpha", "{PARITY}/tools/steps/step.py"), ("beta", "-V")):
            (self.target / cid / "case.json").write_text(json.dumps({
                "id": cid, "kind": "cli", "argv": {"python": ["{PYTHON}", argv], "rust": None}}))
        (self.target / "gamma/case.json").write_text(json.dumps({
            "id": "gamma", "kind": "function", "function": {"python": "wrap.old", "rust_op": "x", "rust_shim": None}}))
        harness = self.target.parent
        for path in ("adapters", "tools/steps", "../../.github/workflows"):
            (harness / path).mkdir(parents=True)
        (harness / "adapters/wrap.py").write_text("def old():\n    return 1\n")
        git(self.temp, "init", "-q")
        self.commit("base")
        cases = parity.discover(str(self.target))
        for changes, expected in (
                ({"adapters/wrap.py": "def old():\n    return 2\n"}, {"gamma": "changed-input"}),
                ({"tools/steps/step.py": "pass\n"}, {"alpha": "changed-input"}),
                ({"tools/steps/step.py": "x = 1\n", "cases/alpha/note": "x", "cases/beta/note": "x"},
                 {"alpha": "own-directory", "beta": "own-directory"}),
                ({"parity.py": "x", "cases/delta/note": "x"}, {"delta": "own-directory"}),
                ({"../../.github/workflows/ci.yml": "x", "cases/delta/note": "y"}, {"delta": "own-directory"}),
                ({"README.md": "x"}, {})):
            with self.subTest(changes=list(changes)):
                for path, text in changes.items():
                    (harness / path).write_text(text)
                self.commit("change")
                every = []
                changed, whole = self.selected("pull_request", cases=cases, reasons=every)
                self.assertEqual((changed, whole), (expected, None))
                self.assertEqual(parity_ci.select_live(cases, recordings.EMPTY, self.fingerprint, "sha1", changed,
                                                       whole), expected)
                whole = [name for name in ("rust/parity/parity.py", ".github/workflows/ci.yml")
                         if any(path.endswith(name.rsplit("/", 1)[1]) for path in changes)]
                self.assertEqual(every, [f"{name} changes what every case runs" for name in whole])
                self.assertEqual("force_full dispatch is needed" in self.stdout, bool(every))

    def test_the_verdict_announces_a_needed_full_run_without_failing(self):
        self.write_recordings()
        git(self.temp, "init", "-q")
        self.commit("base")
        odd = "rust/parity/100%`\n::error::x"
        (self.temp / odd).write_text("x")
        (self.temp / "rust/parity/parity.py").write_text("x")
        (self.target / "alpha/note").write_text("x")
        self.commit("every case")
        event, ref = "pull_request", "refs/pull/42/merge"
        self.run_ci("shard", event, ref, "--shard", "1/1")
        summary = self.temp / "summary"
        with patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}):
            self.run_ci("verdict", event, ref)
        text = summary.read_text()
        self.assertIn("workflow: a force_full run on the integrated candidate is needed before the merge", text)
        self.assertIn("- `rust/parity/parity.py changes what every case runs`", text)
        self.assertIn("- `rust/parity/100%'\\n::error::x changes", text)
        warnings = [line for line in self.stdout.splitlines() if line.startswith("::")]
        self.assertEqual(len(warnings), 1)
        self.assertTrue(warnings[0].startswith("::warning title=Full parity run needed::workflow: a force_full run"))
        self.assertIn("rust/parity/parity.py", warnings[0])
        self.assertIn("100%25`\\n::error::x", warnings[0])
        self.assertEqual(json.loads((self.temp / "reports/both-1.json").read_text())["live"], {"alpha": "own-directory"})
        # An unwritable summary does not fail the job either.
        with patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(self.temp)}):
            self.run_ci("verdict", event, ref)

    def test_pr_global_changes_select_nothing_live(self):
        self.write_recordings()
        git(self.temp, "init", "-q")
        self.commit("base")
        for relative in ("rust/parity/cases/shared.txt", "rust/parity/adapters/wrapper.py",
                         "rust/parity/tools/steps/step.py", "rust/parity/defects/entry.toml",
                         "rust/parity/recording-env.json", ".github/workflows/rust.yml",
                         "rust/parity/oracle.json"):
            with self.subTest(path=relative):
                path = self.temp / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("updated\n")
                self.commit(relative)
                self.assertEqual(self.selected("pull_request"), ({}, None))
        event, ref = "pull_request", "refs/pull/42/merge"
        self.run_ci("shard", event, ref, "--shard", "1/1")
        self.run_ci("verdict", event, ref)
        report = json.loads((self.temp / "reports/both-1.json").read_text())
        self.assertEqual(report["live"], {})
        parent = parity_ci.git(self.temp, "rev-parse", "HEAD^")
        self.assertEqual(self.selected("push", base=parent),
                         (dict.fromkeys((case.id for case in self.cases), "changed-input"), None))

    def test_a_push_runs_live_what_changed_since_the_green_base(self):
        self.write_recordings()
        git(self.temp, "init", "-q")
        self.commit("green")
        base = parity_ci.git(self.temp, "rev-parse", "HEAD")
        for cid in ("alpha", "beta"):  # the run of the first of these two commits was not green
            (self.target / cid / "note").write_text("x")
            self.commit(cid)
        event, ref = "push", "refs/heads/main"
        for flags, live in ((("--base", base), dict.fromkeys(("alpha", "beta"), "own-directory")),
                            (("--base", ""), {case.id: "no-green-base" for case in self.cases}),
                            ((), {case.id: "no-green-base" for case in self.cases}),
                            (("--base", "a" * 40), {case.id: "diff-unavailable" for case in self.cases}),
                            (("--base", base, "--release"), {case.id: "release" for case in self.cases})):
            with self.subTest(flags=flags):
                self.run_ci("shard", event, ref, "--shard", "1/1", *flags)
                report = json.loads((self.temp / "reports/both-1.json").read_text())
                self.assertEqual(report["live"], live)
                self.run_ci("verdict", event, ref, *flags)
        # The verdict replays the decision: a shard that ran less than it finds is refused.
        self.run_ci("shard", event, ref, "--shard", "1/1", "--base", base)
        self.run_ci("verdict", event, ref, "--base", "", error="missing ['delta', 'gamma']")
        # A shard that could not read the diff ran everything, which is enough.
        self.run_ci("shard", event, ref, "--shard", "1/1", "--base", "a" * 40)
        self.run_ci("verdict", event, ref, "--base", base)

    def test_pr_verdict_requires_exact_own_directory_coverage(self):
        self.write_recordings()
        git(self.temp, "init", "-q")
        self.commit("base")
        (self.target / "alpha/notes.txt").write_text("updated\n")
        self.commit("one changed case")
        event, ref = "pull_request", "refs/pull/42/merge"
        self.run_ci("shard", event, ref, "--shard", "1/1")
        self.run_ci("verdict", event, ref)

        path = self.temp / "reports/both-1.json"
        original = json.loads(path.read_text())
        self.assertEqual(original["live"], {"alpha": "own-directory"})
        self.assertIn("full=false", (self.temp / "output").read_text().splitlines())
        for extra, error in ((False, "missing ['alpha']"), (True, "unexpected ['beta']")):
            with self.subTest(error=error):
                report = copy.deepcopy(original)
                if extra:
                    report["live"]["beta"] = "own-directory"
                    report["cases"].append(["beta", "PASS", 0])
                    report["summary"]["PASS"] += 1
                else:
                    report.update(live={}, cases=[], summary={})
                path.write_text(json.dumps(report))
                self.run_ci("verdict", event, ref, error=error)

    def test_pr_diff_failure_selects_full_corpus(self):
        self.write_recordings()
        git(self.temp, "init", "-q")
        self.commit("base without a parent")
        event, ref = "pull_request", "refs/pull/42/merge"
        self.run_ci("shard", event, ref, "--shard", "1/1")
        self.run_ci("verdict", event, ref)
        report = json.loads((self.temp / "reports/both-1.json").read_text())
        self.assertEqual(report["live"], {case.id: "diff-unavailable" for case in self.cases})

    def test_force_full_dispatch_verifies_non_main_branch_tip(self):
        self.write_recordings()
        git(self.temp, "init", "-qb", "parity-candidate")
        self.commit("candidate")
        event, ref = "workflow_dispatch", "refs/heads/parity-candidate"
        self.run_ci("shard", event, ref, "--shard", "1/1", "--force-full")
        head = self.run_ci("verdict", event, ref, "--force-full")
        self.assertEqual(head, parity_ci.git(self.temp, "rev-parse", ref))
        report = json.loads((self.temp / "reports/both-1.json").read_text())
        self.assertEqual(report["source"], {"head_sha": head, "event": event, "ref": ref, "run_id": "42"})
        self.assertEqual(report["live"], {case.id: "forced-full" for case in self.cases})
        self.assertEqual((self.temp / "output").read_text().splitlines()[-2:], ["full=true", "proof=false"])

    def test_verdict_replays_each_shards_fingerprint_and_checks_exact_coverage(self):
        manifest = {"source": self.source, "fingerprints": {self.fingerprint["id"]: self.fingerprint["fields"]},
                    "stamps": {case.id: {"fingerprint": self.fingerprint["id"], "digest": case_digest(case, "sha1")}
                               for case in self.cases}}
        first = parity.select_shard(self.cases, (1, 2))
        second = parity.select_shard(self.cases, (2, 2))
        changed = first[0].id
        manifest["stamps"][changed]["digest"] = "f" * 40
        drifted = {case.id: "fingerprint" for case in second}
        fields = {**self.fingerprint["fields"], "image_version": "new image"}
        other = {"fields": fields, "id": fingerprint.fingerprint_id(fields)}
        reports = {
            ("both", "1/2"): ({"fingerprint": self.fingerprint, "live": {changed: "digest"}},
                              {changed: "PASS"}),
            ("check", "1/2"): ({"fingerprint": self.fingerprint}, dict.fromkeys((c.id for c in first), "PASS")),
            ("both", "2/2"): ({"fingerprint": other, "live": drifted}, dict.fromkeys(drifted, "PASS")),
            ("check", "2/2"): ({"fingerprint": other}, dict.fromkeys(drifted, "PASS")),
        }

        def verify(data):
            parity_ci.verify_verdict(data, self.cases, 2, manifest, "sha1", None, None,
                                     scripts_digest=fields["oracle_scripts"])

        with contextlib.redirect_stdout(io.StringIO()):
            verify(reports)
        for key, cid in ((("both", "2/2"), second[0].id), (("check", "1/2"), first[0].id)):
            bad = copy.deepcopy(reports)
            del bad[key][1][cid]
            with self.assertRaisesRegex(ValueError, "missing"):
                verify(bad)
        bad = copy.deepcopy(reports)
        bad["both", "1/2"][1][first[1].id] = "PASS"
        with self.assertRaisesRegex(ValueError, "unexpected"):
            verify(bad)
        bad = copy.deepcopy(reports)
        first_id, second_id = first[0].id, second[0].id
        for shard, old, new in (("1/2", first_id, second_id), ("2/2", second_id, first_id)):
            del bad["check", shard][1][old]
            bad["check", shard][1][new] = "PASS"
        with self.assertRaisesRegex(ValueError, "check 1/2"):
            verify(bad)
        bad = copy.deepcopy(reports)
        bad["both", "1/2"][0]["live"][changed] = "unstamped"
        with self.assertRaisesRegex(ValueError, "live reasons differ"):
            verify(bad)
        bad = copy.deepcopy(reports)
        bad["check", "1/2"][0]["fingerprint"] = None
        with self.assertRaisesRegex(ValueError, "fingerprints disagree"):
            verify(bad)
        bad = copy.deepcopy(reports)
        for command in ("both", "check"):
            bad[command, "1/2"][0]["fingerprint"] = example_fingerprint("different oracle")
        with self.assertRaisesRegex(ValueError, "scripts digest differs"):
            verify(bad)

    def test_check_runs_after_live_command_failure(self):
        args = SimpleNamespace(
            shard=(1, 1), jobs=1, target=self.cases[0].dir.parent, reports=self.temp / "reports",
            manifest=self.temp / "recording-env.json", bytecode_proof=False,
        )
        recordings.write_manifest(args.manifest, recordings.EMPTY)
        for case in self.cases:
            parity.write_expected(case, parity.run_side(case, "python"))
        original = parity.run_suite

        def abort_live(command, *args, **kwargs):
            if command == "both":
                raise RuntimeError("live worker aborted")
            return original(command, *args, **kwargs)

        with (patch.dict(os.environ, {"PARITY_BYTECODE": "0"}),
              patch.object(parity_ci.fingerprint, "probe", return_value=self.fingerprint),
              patch.object(parity, "run_suite", side_effect=abort_live),
              contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO())):
            self.assertEqual(parity_ci.run_shard(args, self.cases, self.source, "sha1", {}, None), 1)
        report = json.loads((args.reports / "check-1.json").read_text())
        self.assertEqual(report["summary"], {"PASS": len(self.cases)})

    def test_timing_records_preserve_selection_and_verdict(self):
        target = self.cases[0].dir.parent
        args = SimpleNamespace(shard=(1, 1), jobs=1, target=target, reports=self.temp / "reports",
                               manifest=self.temp / "manifest.json", bytecode_proof=False)
        for case in self.cases:
            parity.write_expected(case, parity.run_side(case, "python"))
        manifest = {"source": self.source, "fingerprints": {self.fingerprint["id"]: self.fingerprint["fields"]},
                    "stamps": {case.id: {"fingerprint": self.fingerprint["id"],
                                         "digest": case_digest(case, "sha1")} for case in self.cases}}
        recordings.write_manifest(args.manifest, manifest)
        touched = {self.cases[0].id: "own-directory"}
        out = io.StringIO()
        with (patch.dict(os.environ, {"PARITY_BYTECODE": "0"}),
              patch.object(parity_ci.fingerprint, "probe", return_value=self.fingerprint),
              contextlib.redirect_stdout(out)):
            self.assertEqual(parity_ci.run_shard(args, self.cases, self.source, "sha1", touched, None), 0)
        reports = parity_ci.read_reports(args.reports, 1, ("both", "check"), self.source)
        self.assertEqual(set(reports["both", "1/1"][1]), set(touched))
        self.assertEqual(set(reports["check", "1/1"][1]), {case.id for case in self.cases})
        self.assertFalse(parity_ci.verify_verdict(
            reports, self.cases, 1, manifest, "sha1", touched, None,
            scripts_digest=self.fingerprint["fields"]["oracle_scripts"]))
        records = [json.loads(line) for line in (args.reports / "timing-1.jsonl").read_text().splitlines()]
        phases = [row for row in records if row["type"] == "phase"]
        self.assertEqual([row["phase"] for row in phases],
                         ["live_selection", "report_writing", "both", "report_writing", "check"])
        for row in phases:
            self.assertEqual(row["shard"], "1/1")
            self.assertTrue(row["start_utc"].endswith("+00:00"))
            self.assertTrue(row["end_utc"].endswith("+00:00"))
            self.assertGreaterEqual(row["elapsed_seconds"], 0)
        self.assertEqual([json.loads(line.removeprefix("parity-timing "))
                          for line in out.getvalue().splitlines() if line.startswith("parity-timing ")], phases)
        cases = [row for row in records if row["type"] == "case"]
        self.assertEqual({row["case_id"] for row in cases if row["command"] == "both"}, set(touched))
        self.assertEqual({row["case_id"] for row in cases if row["command"] == "check"},
                         {case.id for case in self.cases})
        self.assertTrue(all(isinstance(row["elapsed_ms"], int) and row["elapsed_ms"] >= 0 for row in cases))

    def reports(self, mode):
        statuses = dict.fromkeys((case.id for case in self.cases), "PASS")
        return {("both", "1/1"): ({
            "source": self.source, "fingerprint": self.fingerprint,
            "bytecode": mode, "outputs": {cid: {"python": "a" * 64, "rust": "b" * 64} for cid in statuses},
            "trees": {case.id: case_digest(case, "sha1") for case in self.cases},
        }, statuses)}

    def test_proof_rejects_case_status_output_tree_difference_and_partial_run(self):
        control, warmed = self.reports(False), self.reports(True)
        with contextlib.redirect_stdout(io.StringIO()):
            parity_ci.compare_proof(control, warmed, self.cases)
        for field in ("status", "python", "rust", "trees", "coverage", "mode", "fingerprint", "source"):
            with self.subTest(field=field):
                bad = copy.deepcopy(warmed)
                report, statuses = bad["both", "1/1"]
                if field == "status":
                    statuses["alpha"] = "DIVERGED"
                elif field in ("python", "rust"):
                    report["outputs"]["alpha"][field] = "f" * 64
                elif field == "trees":
                    report["trees"]["alpha"] = "f" * 40
                elif field == "coverage":
                    statuses.pop("alpha")
                elif field == "mode":
                    report["bytecode"] = False
                elif field == "source":
                    report["source"] = dict(self.source, run_id="43")
                else:
                    report["fingerprint"] = None
                with self.assertRaises(ValueError):
                    parity_ci.compare_proof(control, bad, self.cases)

    def test_proof_records_digests_of_normalized_bytes_and_files(self):
        case = self.cases[0]
        case.normalize = [parity.parse_use(case.id, {"name": "pid", "where": "stdout:re:pid=([0-9]+)"})]
        result = {
            "stdout": b"pid=123", "stderr": b"", "exit_code": 0, "root": "/tmp/root", "repo": "/repo",
            "files": {"file": {"type": "file", "exec": False, "data": b"data", "sha256": "stale"}},
            "deleted": [],
        }
        original = parity.result_digest(case, result)
        self.assertEqual(original, parity.result_digest(case, {**result, "stdout": b"pid=456"}))
        for change in ({"stderr": b"different"}, {"exit_code": 2}, {"deleted": ["gone"]},
                       {"files": {"file": {**result["files"]["file"], "data": b"updated"}}}):
            self.assertNotEqual(original, parity.result_digest(case, {**result, **change}))

    def test_bytecode_compile_and_hermetic_child_environment(self):
        for dir_name in ("stdlib", "scripts", "adapters"):
            directory = self.temp / dir_name
            directory.mkdir()
            (directory / "sample.py").write_text("value = 42\n")
        case = self.cases[0]
        probe = ("import os; print(os.environ.get('PYTHONPYCACHEPREFIX')); "
                 "print(os.environ.get('PYTHONDONTWRITEBYTECODE'))")
        for side in ("python", "rust"):
            case.spec["argv"][side] = ["{PYTHON}", "-c", probe]
        with (patch.dict(os.environ, {"RUNNER_TEMP": str(self.temp), "PARITY_BYTECODE": "0",
                                      "PYTHONPYCACHEPREFIX": "/ambient"}),
              patch.object(parity_ci.sysconfig, "get_path", return_value=str(self.temp / "stdlib")),
              patch.object(parity, "python_scripts", return_value=self.temp / "scripts"),
              patch.object(parity, "HERE", self.temp)):
            self.assertEqual(parity.run_side(case, "python")["stdout"], b"None\n1\n")
            parity_ci.prepare_bytecode()
            prefix = Path(os.environ["PYTHONPYCACHEPREFIX"])
            self.assertEqual(prefix.parent, self.temp)
            self.assertTrue(prefix.name.startswith("pycache-parity-"))
            compiled = list(prefix.rglob("sample.*.pyc"))
            self.assertEqual({pyc.parent.name for pyc in compiled}, {"stdlib", "scripts", "adapters"})
            for pyc in compiled:
                self.assertEqual(int.from_bytes(pyc.read_bytes()[4:8], "little"), 3)
                self.assertNotIn(".opt-", pyc.name)
            os.environ["PARITY_BYTECODE"] = "1"
            self.assertEqual(parity.run_side(case, "python")["stdout"], os.fsencode(prefix) + b"\n1\n")
            self.assertEqual(parity.run_side(case, "rust")["stdout"], b"None\n1\n")
            del os.environ["PYTHONPYCACHEPREFIX"]
            with self.assertRaisesRegex(parity.HarnessError, "requires a compiled"):
                parity.run_side(case, "python")


    def test_run_refuses_checked_out_head_different_from_github_sha(self):
        with patch.object(parity_ci, "git", return_value="a" * 40):
            with self.assertRaisesRegex(ValueError, "HEAD differs"):
                parity_ci.run_source(self.temp, {"GITHUB_SHA": "b" * 40})

    def test_bytecode_requires_green_proof_before_use(self):
        target = self.cases[0].dir.parent
        args = SimpleNamespace(shard=(1, 1), jobs=1, target=target, reports=self.temp / "reports",
                               manifest=self.temp / "manifest.json", bytecode_proof=False)
        proof = self.temp / "bytecode-proof.json"
        recordings.write_manifest(args.manifest, recordings.EMPTY)

        def git(*args):
            subprocess.run(["git", "-C", str(self.temp), *args], check=True, capture_output=True)

        def commit_proof():
            git("add", proof.name)
            git("-c", "user.name=Parity test", "-c", "user.email=test@example.invalid",
                "commit", "-m", "proof fixture")

        git("init")
        with (patch.dict(os.environ, {"PARITY_BYTECODE": "1"}),
              patch.object(recordings, "PROOF", proof),
              patch.object(parity_ci.fingerprint, "probe", return_value=self.fingerprint),
              patch.object(parity_ci, "prepare_bytecode") as prepare,
              patch.object(parity, "run_suite", return_value=0) as suite):
            with self.assertRaisesRegex(ValueError, "green bytecode proof"):
                parity_ci.run_shard(args, self.cases, self.source, "sha1", {}, "forced-full")
            prepare.assert_not_called()
            suite.assert_not_called()
            source = dict(self.source, event="workflow_dispatch")
            proof.write_text(json.dumps({"source": source, "result": "failure"}))
            commit_proof()
            with self.assertRaisesRegex(ValueError, "green bytecode proof"):
                parity_ci.run_shard(args, self.cases, self.source, "sha1", {}, "forced-full")
            proof.write_text(json.dumps({"source": source, "result": "success"}))
            with self.assertRaisesRegex(ValueError, "green bytecode proof"):
                parity_ci.run_shard(args, self.cases, self.source, "sha1", {}, "forced-full")
            commit_proof()
            self.assertEqual(parity_ci.run_shard(args, self.cases, self.source, "sha1", {}, "forced-full"), 0)
            prepare.assert_called_once()

    def test_verdict_and_shard_use_the_same_audit_override(self):
        target = self.cases[0].dir.parent
        args = SimpleNamespace(shard=(1, 1), jobs=1, target=target, reports=self.temp / "reports",
                               manifest=self.temp / "manifest.json", bytecode_proof=False)
        manifest = {"source": self.source, "fingerprints": {self.fingerprint["id"]: self.fingerprint["fields"]},
                    "stamps": {case.id: {"fingerprint": self.fingerprint["id"], "digest": case_digest(case, "sha1")}
                               for case in self.cases}}
        recordings.write_manifest(args.manifest, manifest)
        for case in self.cases:
            parity.write_expected(case, parity.run_side(case, "python"))
            manifest["stamps"][case.id]["digest"] = case_digest(case, "sha1")
        recordings.write_manifest(args.manifest, manifest)
        for event, (state, reason) in itertools.product(("push", "pull_request"), (
                ("red:43", "audit-red"), ("stale", "audit-stale"), ("unavailable", "audit-unavailable"),
                ("green", None))):
            source = dict(self.source, event=event)
            with (self.subTest(event=event, state=state), patch.dict(os.environ, {"PARITY_BYTECODE": "0"}),
                  patch.object(parity_ci.fingerprint, "probe", return_value=self.fingerprint),
                  contextlib.redirect_stdout(io.StringIO())):
                audit = live_plan.audit_reason(state)
                self.assertEqual(audit, reason)
                self.assertEqual(parity_ci.run_shard(args, self.cases, source, "sha1", {}, audit), 0)
                reports = parity_ci.read_reports(args.reports, 1, ("both", "check"), source)
                self.assertEqual(reports["both", "1/1"][0]["live"],
                                 {case.id: reason for case in self.cases} if reason else {})
                self.assertEqual(parity_ci.verify_verdict(
                    reports, self.cases, 1, manifest, "sha1", {}, audit,
                    scripts_digest=self.fingerprint["fields"]["oracle_scripts"]), bool(reason))


if __name__ == "__main__":
    unittest.main()
