"""Actions audit tests with mocked API responses."""
import copy
import json
import recordings
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from actions_runs import (Actions, ActionsUnavailable, CI_PATH, FORCE_MARKER, FULL_SHARD_MARKER,
                          RUST_PATH, audit_snapshot, failed_jobs)
from test_fingerprint import example_fingerprint


class ActionsTest(unittest.TestCase):
    def setUp(self):
        self.actions = Actions("owner/repo")
        self.path = Path(self.enterContext(tempfile.TemporaryDirectory())) / "recording-env.json"
        fp = example_fingerprint()
        recordings.write_manifest(self.path, {
            "source": {"run_id": "42", "head_sha": "a" * 40,
                       "event": "schedule", "ref": "refs/heads/main"},
            "fingerprints": {fp["id"]: fp["fields"]},
            "stamps": {"case": {"fingerprint": fp["id"], "digest": "b" * 40}},
        })

    @staticmethod
    def run_data(run_id, conclusion="failure", event="schedule", **fields):
        return {"id": run_id, "status": "completed", "conclusion": conclusion, "event": event,
                "path": CI_PATH if event == "push" else RUST_PATH, "head_branch": "main",
                "repository": {"full_name": "owner/repo"}, "head_repository": {"full_name": "owner/repo"},
                "head_sha": "a" * 40, **fields}

    def audit(self, *runs):
        def api(path, **params):
            self.assertEqual(path, "workflows/rust.yml/runs")
            self.assertEqual(params["branch"], "main")
            self.assertEqual(params["status"], "completed")
            return {"workflow_runs": [run for run in runs if run["event"] == params["event"]]}
        with patch.object(self.actions, "api", side_effect=api):
            return audit_snapshot(self.actions, self.path)

    def test_red_newer_red_older_and_green_newer(self):
        self.enterContext(patch.object(self.actions, "jobs", return_value=[]))
        self.assertEqual(self.audit(self.run_data(43)), "43")
        self.assertEqual(self.audit(self.run_data(41)), "0")
        self.assertEqual(self.audit(self.run_data(45, "success")), "0")
        self.assertEqual(self.audit(self.run_data(45, "success"), self.run_data(43)), "43")
        data = json.loads(self.path.read_text())
        data["source"]["run_id"] = "45"
        recordings.write_manifest(self.path, data)
        self.assertEqual(self.audit(self.run_data(45, "success"), self.run_data(43)), "0")

    def test_force_full_red_dispatch_is_identified_from_its_recorded_input(self):
        run = self.run_data(44, event="workflow_dispatch")
        step = {"name": FORCE_MARKER, "conclusion": "skipped"}
        jobs = [{"name": "changes", "steps": [step]}]
        with patch.object(self.actions, "jobs", return_value=jobs):
            self.assertEqual(self.audit(run), "0")
            step["conclusion"] = "success"
            self.assertEqual(self.audit(run), "44")

    def test_stamping_refuses_a_later_full_red_main_push_even_without_reports(self):
        run = self.run_data(44, event="push", referenced_workflows=[
            {"path": f"owner/repo/{RUST_PATH}@{'a' * 40}", "ref": "refs/heads/main"},
        ])
        jobs = [{"name": f"rust / parity ({shard})",
                 "steps": [{"name": FULL_SHARD_MARKER, "conclusion": "success"}]}
                for shard in (1, 2)]
        with (patch.object(self.actions, "api", side_effect=lambda path, **params: {
                "workflow_runs": [run] if params["event"] == "push" else []}),
              patch.object(self.actions, "jobs", return_value=jobs),
              patch.object(self.actions, "reported_full", return_value=None)):
            self.assertEqual(self.actions.latest_red(42, stamping=True), 44)
            self.assertEqual(self.actions.latest_red(42), 0)
            jobs.pop()
            self.assertEqual(self.actions.latest_red(42, stamping=True), 0)

    @staticmethod
    def unrelated_failure_jobs():
        def step(name, conclusion):
            return {"name": name, "conclusion": conclusion}
        return [
            {"name": "caller / changes", "conclusion": "success",
             "steps": [step(FORCE_MARKER, "success")]},
            {"name": "caller / checks", "conclusion": "success",
             "steps": [step("Validate recording stamps", "success")]},
            *[{"name": f"caller / parity ({shard})", "conclusion": "success",
               "steps": [step(FULL_SHARD_MARKER, "success")]}
              for shard in (1, 2)],
            {"name": "caller / supply-chain", "conclusion": "failure", "steps": []},
            {"name": "caller / verdict", "conclusion": "failure", "steps": [
                step("Require every job", "failure"),
                step("Verify parity coverage and proof", "skipped"),
                step("Record verified full parity coverage", "skipped"),
                step("Record verified bytecode comparison", "skipped")]},
        ]

    def test_skip_unrelated_scheduled_failure(self):
        with patch.object(self.actions, "jobs", return_value=self.unrelated_failure_jobs()) as jobs:
            self.assertEqual(self.audit(self.run_data(44)), "0")
            jobs.assert_called_once()

    def test_forced_dispatch_stays_red_as_its_bytecode_proof_may_be_unchecked(self):
        with patch.object(self.actions, "jobs", return_value=self.unrelated_failure_jobs()):
            self.assertEqual(self.audit(self.run_data(44, event="workflow_dispatch")), "44")

    def test_older_parity_red_behind_unrelated_failure(self):
        jobs = self.unrelated_failure_jobs()
        older = copy.deepcopy(jobs)
        older[2]["conclusion"] = "failure"
        with patch.object(self.actions, "jobs", side_effect=[jobs, older]):
            self.assertEqual(self.audit(self.run_data(45), self.run_data(44)), "44")

    def test_uncertain_or_parity_failure_stays_red(self):
        for case in ("failed shard", "cancelled shard", "missing shard", "duplicate shard",
                     "duplicate failed shard",
                     "failed validation", "skipped validation", "failed proof", "missing verdict",
                     "extra shard", "missing full marker",
                     "skipped full marker", "duplicate proof", "passed job check"):
            with self.subTest(case=case):
                jobs = self.unrelated_failure_jobs()
                if case == "failed shard":
                    jobs[2]["conclusion"] = "failure"
                elif case == "cancelled shard":
                    jobs[2]["conclusion"] = "cancelled"
                elif case == "missing shard":
                    jobs.pop(2)
                elif case == "duplicate shard":
                    jobs.append(copy.deepcopy(jobs[2]))
                elif case == "duplicate failed shard":
                    jobs.insert(0, {"name": "parity (1)", "conclusion": "failure", "steps": []})
                elif case in ("failed validation", "skipped validation"):
                    jobs[1]["steps"][0]["conclusion"] = "failure" if case.startswith("failed") else "skipped"
                elif case == "failed proof":
                    jobs[-1]["steps"][1]["conclusion"] = "failure"
                elif case == "missing verdict":
                    jobs.pop()
                elif case == "missing full marker":
                    jobs[2]["steps"].clear()
                elif case == "skipped full marker":
                    jobs[3]["steps"][0]["conclusion"] = "skipped"
                elif case == "extra shard":
                    jobs.append({"name": "caller / parity (3)", "conclusion": "success", "steps": []})
                elif case == "duplicate proof":
                    jobs[-1]["steps"].append(copy.deepcopy(jobs[-1]["steps"][1]))
                else:
                    jobs[-1]["steps"][0]["conclusion"] = "success"
                with patch.object(self.actions, "jobs", return_value=jobs):
                    self.assertEqual(self.audit(self.run_data(44)), "44")

    def test_stamping_keeps_unrelated_scheduled_failure_red(self):
        run = self.run_data(44)
        with patch.object(self.actions, "api", side_effect=lambda path, **params: {
                "workflow_runs": [run] if params["event"] == "schedule" else []}):
            self.assertEqual(self.actions.latest_red(42, stamping=True), 44)

    def test_jobs_query_error_makes_audit_unavailable(self):
        with patch.object(self.actions, "jobs", side_effect=ActionsUnavailable("timeout")):
            self.assertEqual(self.audit(self.run_data(44)), "unavailable")

    def test_api_unavailable(self):
        with patch.object(self.actions, "api", side_effect=ActionsUnavailable("timeout")):
            self.assertEqual(audit_snapshot(self.actions, self.path), "unavailable")

    def test_ci_caller_must_reference_the_main_rust_workflow(self):
        run = self.run_data(44, event="push")
        self.assertFalse(self.actions.main_rust_run(run))
        run["referenced_workflows"] = [{"path": f"owner/repo/{RUST_PATH}@{'a' * 40}",
                                        "ref": "refs/heads/main"}]
        self.assertTrue(self.actions.main_rust_run(run))
        run["referenced_workflows"][0]["ref"] = "refs/heads/topic"
        self.assertFalse(self.actions.main_rust_run(run))

    def test_alert_identifies_failed_parity_or_other_jobs(self):
        supply = {"name": "supply-chain", "conclusion": "failure"}
        parity = {"name": "rust / parity (1)", "conclusion": "failure"}
        skipped = {"name": "parity (2)", "conclusion": "skipped"}
        self.assertEqual(failed_jobs([supply, skipped]),
                         "Failure outside the parity shards. Failed jobs: supply-chain.")
        self.assertEqual(failed_jobs([supply, parity, skipped]),
                         "Parity failed. Failed jobs: rust / parity (1), supply-chain.")
