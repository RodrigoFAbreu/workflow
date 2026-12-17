"""Coverage replay and bytecode proof at the report and child-process boundaries."""
import copy
import contextlib
import io
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import fingerprint
import parity
import parity_ci
import recordings
from recordings import case_digest
from test_fingerprint import example_fingerprint


class ParityCITest(unittest.TestCase):
    def setUp(self):
        self.temp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.source = {"run_id": "42", "head_sha": "a" * 40, "event": "push", "ref": "refs/heads/main"}
        self.fingerprint = example_fingerprint()
        case_root = self.temp / "cases"
        for name in ("alpha", "beta", "gamma", "delta"):
            path = case_root / name
            path.mkdir(parents=True)
            (path / "case.json").write_text(json.dumps({
                "id": name, "kind": "cli",
                "argv": {"python": ["{PYTHON}", "-c", "pass"], "rust": ["{PYTHON}", "-c", "pass"]},
            }))
        self.cases = parity.discover(str(case_root))

    def test_schedule_dispatch_and_routine_modes(self):
        self.assertTrue(parity_ci.is_full("schedule", False, False))
        self.assertTrue(parity_ci.is_full("workflow_dispatch", True, False))
        self.assertTrue(parity_ci.is_full("workflow_dispatch", False, True))
        for event in ("push", "pull_request", "workflow_dispatch"):
            self.assertFalse(parity_ci.is_full(event, False, False))

    def test_verdict_replays_each_shards_fingerprint_and_checks_exact_coverage(self):
        manifest = {"source": self.source, "fingerprints": {self.fingerprint["id"]: self.fingerprint["fields"]},
                    "stamps": {case.id: {"fingerprint": self.fingerprint["id"], "digest": case_digest(case, "sha1")}
                               for case in self.cases}}
        first = parity.select_shard(self.cases, (1, 2))
        second = parity.select_shard(self.cases, (2, 2))
        changed = first[0].id
        drifted = {case.id: "fingerprint" for case in second}
        fields = {**self.fingerprint["fields"], "image_version": "new image"}
        other = {"fields": fields, "id": fingerprint.fingerprint_id(fields)}
        reports = {
            ("both", "1/2"): ({"fingerprint": self.fingerprint, "live": {changed: "touched"}},
                              {changed: "PASS"}),
            ("check", "1/2"): ({"fingerprint": self.fingerprint}, dict.fromkeys((c.id for c in first), "PASS")),
            ("both", "2/2"): ({"fingerprint": other, "live": drifted}, dict.fromkeys(drifted, "PASS")),
            ("check", "2/2"): ({"fingerprint": other}, dict.fromkeys(drifted, "PASS")),
        }

        def verify(data):
            parity_ci.verify_verdict(data, self.cases, 2, manifest, "sha1", {changed}, False,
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
        args.manifest.write_text(json.dumps({"source": None, "fingerprints": {}, "stamps": {}}))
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
            self.assertEqual(parity_ci.run_shard(args, self.cases, self.source, "sha1", set(), False), 1)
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
        args.manifest.write_text(json.dumps(manifest))
        touched = {self.cases[0].id}
        out = io.StringIO()
        with (patch.dict(os.environ, {"PARITY_BYTECODE": "0"}),
              patch.object(parity_ci.fingerprint, "probe", return_value=self.fingerprint),
              contextlib.redirect_stdout(out)):
            self.assertEqual(parity_ci.run_shard(args, self.cases, self.source, "sha1", touched, False), 0)
        reports = parity_ci.read_reports(args.reports, 1, ("both", "check"), self.source)
        self.assertEqual(set(reports["both", "1/1"][1]), touched)
        self.assertEqual(set(reports["check", "1/1"][1]), {case.id for case in self.cases})
        self.assertFalse(parity_ci.verify_verdict(
            reports, self.cases, 1, manifest, "sha1", touched, False,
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
        self.assertEqual({row["case_id"] for row in cases if row["command"] == "both"}, touched)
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
        args.manifest.write_text(json.dumps(recordings.EMPTY))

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
                parity_ci.run_shard(args, self.cases, self.source, "sha1", set(), True)
            prepare.assert_not_called()
            suite.assert_not_called()
            source = dict(self.source, event="workflow_dispatch")
            proof.write_text(json.dumps({"source": source, "result": "failure"}))
            commit_proof()
            with self.assertRaisesRegex(ValueError, "green bytecode proof"):
                parity_ci.run_shard(args, self.cases, self.source, "sha1", set(), True)
            proof.write_text(json.dumps({"source": source, "result": "success"}))
            with self.assertRaisesRegex(ValueError, "green bytecode proof"):
                parity_ci.run_shard(args, self.cases, self.source, "sha1", set(), True)
            commit_proof()
            self.assertEqual(parity_ci.run_shard(args, self.cases, self.source, "sha1", set(), True), 0)
            prepare.assert_called_once()

    def test_verdict_and_shard_use_the_same_audit_override(self):
        target = self.cases[0].dir.parent
        args = SimpleNamespace(shard=(1, 1), jobs=1, target=target, reports=self.temp / "reports",
                               manifest=self.temp / "manifest.json", bytecode_proof=False)
        manifest = {"source": self.source, "fingerprints": {self.fingerprint["id"]: self.fingerprint["fields"]},
                    "stamps": {case.id: {"fingerprint": self.fingerprint["id"], "digest": case_digest(case, "sha1")}
                               for case in self.cases}}
        args.manifest.write_text(json.dumps(manifest))
        for case in self.cases:
            parity.write_expected(case, parity.run_side(case, "python"))
            manifest["stamps"][case.id]["digest"] = case_digest(case, "sha1")
        args.manifest.write_text(json.dumps(manifest))
        for status, reason in (("43", "audit-red"), ("unavailable", "audit-unavailable"),
                               ("41", None), ("0", None)):
            with (self.subTest(status=status), patch.dict(os.environ, {"PARITY_BYTECODE": "0"}),
                  patch.object(parity_ci.fingerprint, "probe", return_value=self.fingerprint),
                  contextlib.redirect_stdout(io.StringIO())):
                audit = recordings.audit_reason(status, manifest)
                self.assertEqual(audit, reason)
                self.assertEqual(parity_ci.run_shard(args, self.cases, self.source, "sha1", set(), False,
                                                    audit=audit), 0)
                reports = parity_ci.read_reports(args.reports, 1, ("both", "check"), self.source)
                self.assertEqual(reports["both", "1/1"][0]["live"],
                                 {case.id: reason for case in self.cases} if reason else {})
                self.assertEqual(parity_ci.verify_verdict(
                    reports, self.cases, 1, manifest, "sha1", set(), False, audit=audit,
                    scripts_digest=self.fingerprint["fields"]["oracle_scripts"]), bool(reason))
