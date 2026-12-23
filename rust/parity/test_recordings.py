"""Trust and stamping, exercised on small Git worktrees and report fixtures."""
import contextlib
import copy
import io
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import actions_runs
import parity
import parity_ci
import recordings
import stamp_recordings
from test_fingerprint import example_fingerprint


class RecordingTest(unittest.TestCase):
    def setUp(self):
        self.repo = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.target = self.repo / "rust/parity/cases"
        self.path = self.target.parent / "recording-env.json"
        self.reports = self.repo / "reports"
        self.reports.mkdir()
        self.fingerprint = example_fingerprint()
        self.path.parent.mkdir(parents=True)
        recordings.write_manifest(self.path, recordings.EMPTY)
        for cid in ("one", "two"):
            directory = self.target / cid
            directory.mkdir(parents=True)
            self.write(directory / "case.json", {
                "id": cid, "kind": "cli",
                "argv": {"python": ["{PYTHON}", "-c", "pass"], "rust": ["{PYTHON}", "-c", "pass"]},
            })
        self.enterContext(patch.dict(os.environ, {"GITHUB_TOKEN": "", "GH_TOKEN": "",
                                                 "GITHUB_REPOSITORY": "owner/repo"}))
        # The tests run on GitHub Actions too: the strict on-Actions check is
        # opted into by the tests that cover it, never inherited from the runner.
        os.environ.pop("GITHUB_ACTIONS", None)
        self.git("init", "--initial-branch=main", "--object-format=sha1")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "user.name", "Parity test")
        self.commit()
        self.source = {"run_id": "42", "head_sha": self.git("rev-parse", "HEAD"),
                       "event": "schedule", "ref": "refs/heads/main"}
        self.cases = parity.discover(str(self.target))

    def git(self, *args):
        return subprocess.check_output(["git", "-C", str(self.repo), *args], text=True).strip()

    def commit(self):
        self.git("add", "rust")
        self.git("commit", "-m", "case fixture")

    @staticmethod
    def write(path, data):
        path.write_text(json.dumps(data), "utf-8")

    def report(self, command, statuses, *, source=None, fp=None):
        data = {"command": command, "shard": "1/1", "source": source or self.source,
                "fingerprint": self.fingerprint if fp is None else fp, "bytecode": False,
                "cases": [[cid, status, 0] for cid, status in statuses.items()],
                "summary": parity._counts(statuses.values()),
                "exit_code": int(bool(set(statuses.values()) & {"FAIL", "ERROR"}))}
        if command == "both":
            data["live"] = dict.fromkeys(statuses, "forced-full")
        self.write(self.reports / f"{command}.json", data)

    def reports_green(self):
        for command in ("both", "check"):
            self.report(command, {"one": "PASS", "two": "PASS"})

    def stamp(self, *, check=False, source=None, expected=0, online=False, proof=False, keep_live=()):
        source = source or self.source
        args = ["--worktree", str(self.repo)]
        if check:
            args += ["--check"]
        else:
            args += ["--shards", "1", "--run-id", source["run_id"]]
            if not online:
                args += ["--offline-reports", str(self.reports), "--head-sha", source["head_sha"],
                         "--event", source["event"], "--ref", source["ref"]]
            if proof:
                args += ["--record-bytecode-proof"]
        for cid in keep_live:
            args += ["--keep-live", cid]
        out = io.StringIO()
        with contextlib.redirect_stderr(out), contextlib.redirect_stdout(out):
            self.assertEqual(stamp_recordings.main(args), expected, out.getvalue())
        return out.getvalue()

    def live(self, *, manifest=None, fp=True, touched=(), full=False, event="push"):
        if manifest is None:
            manifest = recordings.load_manifest(self.path)
        return parity_ci.select_live(self.cases, manifest, self.fingerprint if fp is True else fp,
                                     "sha1", touched, full, event=event, audit=None)

    def test_manifest_serialization(self):
        data = {"stamps": {"z\ncase": {"z": 1, "a": [2, 3]}, "a": {"digest": "x"}},
                "source": None, "fingerprints": {"f": {"value": 1}}}
        recordings.write_manifest(self.path, data)
        first = self.path.read_bytes()
        self.assertEqual(json.loads(first), data)
        lines = first.decode().splitlines()
        stamp_lines = lines[lines.index('  "stamps": {') + 1:-2]
        self.assertEqual(stamp_lines, ['    "a": {"digest":"x"},',
                                       '    "z\\ncase": {"a":[2,3],"z":1}'])
        recordings.write_manifest(self.path, json.loads(first))
        self.assertEqual(self.path.read_bytes(), first)
        recordings.write_manifest(self.path, recordings.EMPTY)
        self.assertEqual(json.loads(self.path.read_bytes()), recordings.EMPTY)

    def test_empty_manifest_and_full_green_main_stamp_use_reported_fingerprint(self):
        self.assertEqual(self.live(), {"one": "unstamped", "two": "unstamped"})
        self.stamp(check=True)
        for event in ("push", "schedule", "workflow_dispatch"):
            with self.subTest(event=event):
                self.source["event"] = event
                self.reports_green()
                with patch("fingerprint.collect", side_effect=AssertionError("local probe must not run")):
                    self.assertIn("stamped 2 green cases from run 42", self.stamp())
                manifest = recordings.load_manifest(self.path)
                self.assertEqual(manifest["source"], self.source)
                self.assertEqual(manifest["fingerprints"], {self.fingerprint["id"]: self.fingerprint["fields"]})
                for cid in ("one", "two"):
                    self.assertEqual(manifest["stamps"][cid],
                                     {"fingerprint": self.fingerprint["id"],
                                      "digest": self.git("rev-parse", f"HEAD:rust/parity/cases/{cid}")})
                self.assertEqual(self.live(), {})
                self.stamp(check=True)

    def test_rerecord_needs_live_then_a_new_main_stamp(self):
        expected = self.target / "one/expected/stdout"
        expected.parent.mkdir()
        expected.write_text("before")
        self.commit()
        self.source["head_sha"] = self.git("rev-parse", "HEAD")
        self.reports_green()
        self.stamp()
        self.commit()
        expected.write_text("after")
        self.commit()
        self.assertEqual(self.live(), {"one": "digest"})
        self.assertIn("stale recording stamp(s): ['one']", self.stamp(check=True, expected=1))
        touched = parity_ci.diff_cases(self.target, self.cases, "pull_request")
        self.assertEqual(touched, {"one": "own-directory"})
        self.assertEqual(self.live(touched=touched, event="pull_request"), {"one": "own-directory"})
        self.source.update(head_sha=self.git("rev-parse", "HEAD"), event="pull_request", ref="refs/pull/42/merge")
        self.reports_green()
        self.stamp(expected=1)
        self.assertEqual(self.live(), {"one": "digest"})
        self.source.update(event="schedule", ref="refs/heads/main", run_id="43")
        self.reports_green()
        self.stamp()
        self.assertEqual(self.live(), {})

    def test_expected_expected_rust_fixture_and_wrapper_are_touched(self):
        for name in ("expected/value", "expected-rust/value", "input/fixture", "case.json"):
            with self.subTest(path=name):
                result = parity.select_changed(
                    [f"rust/parity/cases/one/{name}"], "rust/parity/cases",
                    {"rust/parity/cases/one", "rust/parity/cases/two"}, set())
                self.assertEqual(self.live(touched=set(result[2]))["one"], "touched")
        module = "rust/parity/adapters/wrappers/step.py"
        _, _, ids = parity.select_changed(
            [module], "rust/parity/cases", {"rust/parity/cases/one", "rust/parity/cases/two"}, set(),
            adapters={module: ({"two"}, "appended wrapper and canary")})
        self.assertEqual(self.live(touched=set(ids)), {"one": "unstamped", "two": "touched"})

    def test_tree_digest_covers_paths_content_links_and_executable_bit(self):
        case = self.cases[0]
        before = recordings.case_digest(case, "sha1")
        fixture = case.dir / "fixture"
        fixture.write_text("data")
        regular = recordings.case_digest(case, "sha1")
        fixture.chmod(0o755)
        executable = recordings.case_digest(case, "sha1")
        fixture.unlink()
        fixture.symlink_to("data")
        link = recordings.case_digest(case, "sha1")
        fixture.rename(case.dir / "renamed")
        self.assertEqual(len({before, regular, executable, link, recordings.case_digest(case, "sha1")}), 5)

    def test_fail_closed_and_fingerprint_transition(self):
        self.reports_green()
        self.stamp()
        manifest = recordings.load_manifest(self.path)
        all_fingerprint = {"one": "fingerprint", "two": "fingerprint"}
        self.assertEqual(self.live(fp=None), all_fingerprint)
        self.assertEqual(self.live(fp=example_fingerprint("new image")), all_fingerprint)
        self.assertEqual(self.live(fp={"id": self.fingerprint["id"], "fields": {}}), all_fingerprint)
        other = example_fingerprint("other image")
        manifest["fingerprints"][other["id"]] = other["fields"]
        manifest["stamps"]["two"]["fingerprint"] = other["id"]
        self.assertEqual(self.live(manifest=manifest), {"two": "fingerprint"})
        self.assertEqual(self.live(full=True), {"one": "forced-full", "two": "forced-full"})
        with patch.object(recordings, "case_digest", side_effect=PermissionError("unreadable")):
            self.assertEqual(self.live(), {"one": "digest", "two": "digest"})
        with patch.object(parity, "changed_cases", side_effect=parity.HarnessError("unreadable")):
            self.assertEqual(self.live(touched=parity_ci.diff_cases(self.target, self.cases, "push")),
                             {"one": "touched", "two": "touched"})
        self.path.unlink()
        self.assertEqual(self.live(manifest=parity_ci.load_for_selection(self.path)),
                         {"one": "unstamped", "two": "unstamped"})

    def test_live_only_drift_is_caught_by_push_fingerprint_or_pr_case_change(self):
        for case in self.cases:
            parity.write_expected(case, parity.run_side(case, "python"))
            (case.expected / "files").rmdir()
        self.commit()
        self.source["head_sha"] = self.git("rev-parse", "HEAD")
        self.reports_green()
        self.stamp()
        case = self.cases[0]
        case.spec["argv"]["python"] = ["{PYTHON}", "-c", "print('drift')"]
        self.assertEqual(parity.cmd_check(case)[0], "PASS")
        self.assertEqual(parity.cmd_both(case)[0], "FAIL")
        drift = example_fingerprint("live drift")
        self.assertEqual(self.live(fp=drift)[case.id], "fingerprint")
        self.assertEqual(self.live(fp=drift, event="pull_request"), {})
        self.assertEqual(self.live(fp=drift, touched={case.id: "own-directory"}, event="pull_request"), {case.id: "own-directory"})
        self.assertEqual(self.live(full=True)[case.id], "forced-full")

    def test_stamp_refuses_wrong_head_run_id_ref_pr_and_partial_coverage(self):
        self.reports_green()
        self.assertIn("differs from worktree HEAD",
                      self.stamp(source={**self.source, "head_sha": "0" * 40}, expected=1))
        self.assertIn("source run id", self.stamp(source={**self.source, "run_id": "43"}, expected=1))
        self.assertIn("on main", self.stamp(source={**self.source, "ref": "refs/heads/topic"}, expected=1))
        self.assertIn("on main", self.stamp(source={**self.source, "event": "pull_request"}, expected=1))
        for command in ("both", "check"):
            self.reports_green()
            self.report(command, {"one": "PASS"})
            self.assertIn("missing ['two']", self.stamp(expected=1))
        self.assertEqual(recordings.load_manifest(self.path), recordings.EMPTY)

    def test_stamp_refuses_forged_report_or_dirty_head(self):
        self.reports_green()
        forged = dict(self.fingerprint, id="0" * 64)
        self.report("both", {"one": "PASS", "two": "PASS"}, fp=forged)
        self.assertIn("invalid reported fingerprint", self.stamp(expected=1))
        self.reports_green()
        (self.target / "one/untracked").write_text("uncommitted")
        error = self.stamp(expected=1)
        self.assertIn("worktree case digest differs from HEAD", error)
        self.assertNotIn("checkout expanded $Id$", error)

    def test_keep_live_leaves_checkout_transformed_case_unstamped(self):
        case_dir = self.target / "one"
        fixture = case_dir / "ident.txt"
        (case_dir / ".gitattributes").write_text("ident.txt ident\n")
        fixture.write_text("$Id$\n")
        self.commit()
        self.source["head_sha"] = self.git("rev-parse", "HEAD")
        self.reports_green()
        self.stamp()
        self.assertIn("one", recordings.load_manifest(self.path)["stamps"])

        fixture.unlink()
        self.git("checkout", "HEAD", "--", str(fixture))
        self.assertIn("$Id: ", fixture.read_text())
        error = self.stamp(expected=1)
        self.assertIn("worktree case digest differs from HEAD", error)
        self.assertIn("ident.txt", error)
        self.assertIn("checkout expanded $Id$ through the ident attribute", error)
        self.assertIn("--keep-live one", error)
        self.assertIn("unknown --keep-live case", self.stamp(keep_live=("unknown",), expected=1))
        self.stamp(keep_live=("one",))
        self.assertEqual(self.live(), {"one": "unstamped"})
        self.stamp(check=True)

        self.report("both", {"two": "PASS"})
        self.assertIn("missing ['one']", self.stamp(keep_live=("one",), expected=1))
        self.report("both", {"one": "FAIL", "two": "PASS"})
        self.assertIn("source run is red", self.stamp(keep_live=("one",), expected=1))
        self.assertEqual(self.live(), {"one": "unstamped"})
        self.assertIn("only for stamp refreshes", self.stamp(check=True, keep_live=("one",), expected=1))
        self.assertIn("only for stamp refreshes", self.stamp(proof=True, keep_live=("one",), expected=1))

    def test_manifest_check_rejects_hand_edits_missing_provenance_and_duplicate_keys(self):
        self.reports_green()
        self.stamp()
        original = recordings.load_manifest(self.path)
        for key in ("run_id", "head_sha"):
            altered = copy.deepcopy(original)
            altered["source"].pop(key)
            recordings.write_manifest(self.path, altered)
            self.assertIn("source", self.stamp(check=True, expected=1))
        altered = copy.deepcopy(original)
        altered["fingerprints"][self.fingerprint["id"]]["python_build"] = "hand edit"
        recordings.write_manifest(self.path, altered)
        self.assertIn("does not match its fields", self.stamp(check=True, expected=1))
        altered = copy.deepcopy(original)
        altered["stamps"]["one"]["digest"] = "f" * 40
        recordings.write_manifest(self.path, altered)
        self.assertIn("stale recording stamp", self.stamp(check=True, expected=1))
        recordings.write_manifest(self.path, {"source": original["source"],
                                              "fingerprints": {}, "stamps": {}})
        error = self.stamp(check=True, expected=1)
        self.assertIn("manifest cites source run 42 but has no stamps", error)
        recordings.write_manifest(self.path, recordings.EMPTY)
        self.assertEqual(recordings.load_manifest(self.path), recordings.EMPTY)
        self.path.write_text('{"source": null, "stamps": {}, "stamps": {}, "fingerprints": {}}')
        self.assertIn("duplicate JSON key", self.stamp(check=True, expected=1))

    def test_red_case_is_revoked_without_stamping_others(self):
        for failing in ("both", "check"):
            self.reports_green()
            self.stamp()
            prior = recordings.load_manifest(self.path)
            self.source["run_id"] = str(int(self.source["run_id"]) + 1)
            self.reports_green()
            self.report(failing, {"one": "FAIL", "two": "PASS"})
            self.assertIn("removed 1 stamp(s), issued none", self.stamp(expected=1))
            now = recordings.load_manifest(self.path)
            self.assertEqual(now["source"]["run_id"], prior["source"]["run_id"])
            self.assertEqual(now["stamps"], {"two": prior["stamps"]["two"]})
            self.assertEqual(self.live(), {"one": "unstamped"})

    def test_red_source_removing_last_stamp_resets_manifest_to_empty(self):
        self.reports_green()
        self.stamp()
        self.source["run_id"] = str(int(self.source["run_id"]) + 1)
        for command in ("both", "check"):
            self.report(command, {"one": "FAIL", "two": "FAIL"})
        self.assertIn("removed 2 stamp(s), issued none", self.stamp(expected=1))
        self.assertEqual(recordings.load_manifest(self.path), recordings.EMPTY)


    def run_metadata(self, source=None, **changes):
        source = source or self.source
        return {"id": int(source["run_id"]), "status": "completed", "conclusion": "success",
                "head_branch": "main", "head_sha": source["head_sha"], "event": source["event"],
                "repository": {"full_name": "owner/repo"}, "head_repository": {"full_name": "owner/repo"},
                "path": actions_runs.RUST_PATH, **changes}

    def mock_download(self, run_id, directory):
        self.assertEqual(run_id, self.source["run_id"])
        import shutil

        shutil.copytree(self.reports, directory, dirs_exist_ok=True)

    def test_p1_restored_stamp_selects_live_on_push(self):
        self.reports_green()
        self.stamp()
        good = recordings.load_manifest(self.path)
        self.source["run_id"] = "43"
        self.reports_green()
        self.report("both", {"one": "FAIL", "two": "PASS"})
        self.stamp(expected=1)
        self.commit()
        self.assertIn("self-consistency only", self.stamp(check=True))
        recordings.write_manifest(self.path, good)
        self.commit()
        touched = parity_ci.diff_cases(self.target, self.cases, "push")
        self.assertEqual(touched, {"one"})
        self.assertEqual(self.live(touched=touched), {"one": "touched"})
        self.assertEqual(parity_ci.diff_cases(self.target, self.cases, "pull_request"), {"one": "changed-input"})

    def test_manifest_stamp_changes_and_fingerprint_table_edits_are_touched(self):
        self.reports_green()
        self.stamp()
        self.commit()
        current = recordings.load_manifest(self.path)
        current["stamps"]["one"]["digest"] = "c" * 40
        recordings.write_manifest(self.path, current)
        self.commit()
        self.assertEqual(parity_ci.diff_cases(self.target, self.cases, "push"), {"one"})
        current["stamps"].pop("one")
        recordings.write_manifest(self.path, current)
        self.commit()
        self.assertEqual(parity_ci.diff_cases(self.target, self.cases, "push"), {"one"})
        current["fingerprints"][self.fingerprint["id"]]["python_build"] = "hand edit"
        recordings.write_manifest(self.path, current)
        self.commit()
        self.assertEqual(parity_ci.diff_cases(self.target, self.cases, "push"), {"two"})
        self.assertEqual(parity_ci.diff_cases(self.target, self.cases, "pull_request"), {"two": "changed-input"})
        current["source"]["run_id"] = "43"
        recordings.write_manifest(self.path, current)
        self.commit()
        self.assertEqual(parity_ci.diff_cases(self.target, self.cases, "push"), {"two"})
        self.assertEqual(parity_ci.diff_cases(self.target, self.cases, "pull_request"), {"two": "changed-input"})

    def test_p2_older_green_run_cannot_restore_revoked_case(self):
        self.reports_green()
        self.stamp()
        old = copy.deepcopy(self.source)
        self.source["run_id"] = "43"
        self.reports_green()
        self.report("both", {"one": "FAIL", "two": "PASS"})
        self.stamp(expected=1)
        failure = self.run_metadata(conclusion="failure")
        self.source = copy.deepcopy(old)
        self.reports_green()
        def api(path, **params):
            if path == "runs/42":
                return self.run_metadata()
            self.assertIn(path, {"workflows/rust.yml/runs", "workflows/ci.yml/runs"})
            return {"workflow_runs": [failure] if params["event"] == "schedule" else []}
        with (patch.object(actions_runs.Actions, "api", side_effect=api),
              patch.object(actions_runs.Actions, "download_reports") as download):
            self.assertIn("later red full main run", self.stamp(expected=1, online=True))
            download.assert_not_called()
        self.assertEqual(self.live(), {"one": "unstamped"})
        self.source["run_id"] = "44"
        self.reports_green()
        self.stamp()
        self.assertIn("older than the manifest", self.stamp(source=old, expected=1))

    def test_p3_invented_source_is_refused_by_online_check(self):
        self.reports_green()
        self.stamp()
        manifest = recordings.load_manifest(self.path)
        manifest["source"].update(run_id="1", head_sha="a" * 40)
        recordings.write_manifest(self.path, manifest)
        self.assertIn("offline: self-consistency only", self.stamp(check=True))
        with (patch.dict(os.environ, {"GITHUB_TOKEN": "mock"}),
              patch.object(actions_runs.Actions, "api", side_effect=ValueError("HTTP 404")) as api):
            self.assertIn("HTTP 404", self.stamp(check=True, expected=1))
            api.assert_called_once_with("runs/1")

    def test_check_on_github_actions_never_falls_back_to_offline(self):
        self.reports_green()
        self.stamp()
        unavailable = actions_runs.ActionsUnavailable("API unreachable")
        with (patch.dict(os.environ, {"GITHUB_ACTIONS": "true", "GITHUB_TOKEN": "mock"}),
              patch.object(actions_runs.Actions, "api", side_effect=unavailable)):
            out = self.stamp(check=True, expected=1)
            self.assertIn("API unreachable", out)
            self.assertNotIn("self-consistency only", out)
        env = {k: v for k, v in os.environ.items() if k not in ("GITHUB_TOKEN", "GH_TOKEN")}
        env["GITHUB_ACTIONS"] = "true"
        with patch.dict(os.environ, env, clear=True):
            self.assertIn("no token is set", self.stamp(check=True, expected=1))
        with (patch.dict(os.environ, {"GITHUB_TOKEN": "mock"}),
              patch.object(actions_runs.Actions, "api", side_effect=unavailable)):
            os.environ.pop("GITHUB_ACTIONS", None)
            self.assertIn("self-consistency only", self.stamp(check=True))

    def test_online_check_authenticates_run_and_full_coverage(self):
        self.reports_green()
        self.stamp()
        validated = [{"name": "rust / verdict", "steps": [
            {"name": actions_runs.FULL_MARKER, "conclusion": "success"}]}]
        with (patch.dict(os.environ, {"GITHUB_TOKEN": "mock"}),
              patch.object(actions_runs.Actions, "api") as api,
              patch.object(actions_runs.Actions, "jobs", return_value=validated) as jobs,
              patch.object(actions_runs.Actions, "reported_full", return_value=False)):
            api.return_value = self.run_metadata()
            self.assertIn("Actions sources verified", self.stamp(check=True))
            for changes, error in (
                ({"status": "in_progress"}, "not completed"),
                ({"head_sha": "a" * 40}, "head SHA"),
                ({"event": "push"}, "event or ref"),
                ({"event": "pull_request"}, "on main"),
                ({"head_branch": "elsewhere"}, "on main"),
                ({"head_repository": {"full_name": "fork/repo"}}, "this repository"),
                ({"repository": {"full_name": "owner/other"}}, "this repository"),
                ({"path": "other.yml"}, "Rust workflow"),
                ({"conclusion": "failure"}, "did not succeed"),
            ):
                with self.subTest(changes=changes):
                    api.return_value = self.run_metadata(**changes)
                    self.assertIn(error, self.stamp(check=True, expected=1))
            api.return_value = self.run_metadata()
            jobs.return_value = []
            self.assertIn("no evidence", self.stamp(check=True, expected=1))

    def test_stamping_downloads_actions_reports_and_checks_agreement(self):
        self.reports_green()
        with (patch.object(actions_runs.Actions, "api", return_value=self.run_metadata()),
              patch.object(actions_runs.Actions, "latest_red", return_value=0),
              patch.object(actions_runs.Actions, "download_reports", side_effect=self.mock_download) as download):
            self.assertIn("stamped 2 green cases", self.stamp(online=True))
            download.assert_called_once()
            self.report("check", {"one": "DIVERGED", "two": "PASS"})
            self.assertIn("disagree on fingerprints or case outcomes", self.stamp(online=True, expected=1))
            self.reports_green()
            self.report("check", {"one": "PASS", "two": "PASS"}, fp=example_fingerprint("different"))
            self.assertIn("disagree on fingerprints or case outcomes", self.stamp(online=True, expected=1))

    def test_stamping_refuses_a_worktree_missing_a_committed_case(self):
        for child in (self.target / "two").iterdir():
            child.unlink()
        (self.target / "two").rmdir()
        for command in ("both", "check"):
            self.report(command, {"one": "PASS"})
        self.assertIn("worktree corpus differs from HEAD", self.stamp(expected=1))

    def test_unknown_fingerprint_takes_precedence_over_unstamped(self):
        self.reports_green()
        self.stamp()
        manifest = recordings.load_manifest(self.path)
        manifest["stamps"].pop("two")
        self.assertEqual(self.live(manifest=manifest, fp=example_fingerprint("new image")),
                         {"one": "fingerprint", "two": "fingerprint"})

    def test_unreferenced_fingerprint_is_rejected(self):
        self.reports_green()
        self.stamp()
        manifest = recordings.load_manifest(self.path)
        extra = example_fingerprint("unused")
        manifest["fingerprints"][extra["id"]] = extra["fields"]
        recordings.write_manifest(self.path, manifest)
        self.assertIn("unreferenced fingerprint", self.stamp(check=True, expected=1))

    def test_proof_writer_requires_completed_green_comparison_output(self):
        self.source["event"] = "workflow_dispatch"
        self.reports_green()
        cold = recordings.read_json(self.reports / "both.json")
        cold["trees"] = {case.id: recordings.case_digest(case, "sha1") for case in self.cases}
        cold["outputs"] = {case.id: {"python": "a" * 64, "rust": "b" * 64} for case in self.cases}
        self.write(self.reports / "both.json", cold)
        warm = self.reports / "bytecode" / "both.json"
        warm.parent.mkdir()
        hot = copy.deepcopy(cold)
        hot["bytecode"] = True
        self.write(warm, hot)
        jobs = [{"name": "verdict", "steps": [{"name": actions_runs.PROOF_MARKER, "conclusion": "success"}]}]
        proof_path = self.path.with_name("bytecode-proof.json")
        with (patch.object(actions_runs.Actions, "api", return_value=self.run_metadata()) as api,
              patch.object(actions_runs.Actions, "jobs", return_value=jobs),
              patch.object(actions_runs.Actions, "download_reports", side_effect=self.mock_download)):
            hot["outputs"]["one"]["python"] = "c" * 64
            self.write(warm, hot)
            self.assertIn("bytecode differs", self.stamp(online=True, proof=True, expected=1))
            self.assertFalse(proof_path.exists())
            hot["outputs"]["one"]["python"] = "a" * 64
            self.write(warm, hot)
            self.assertIn("recorded green bytecode proof", self.stamp(online=True, proof=True))
            self.assertEqual(recordings.read_json(proof_path), {"source": self.source, "result": "success"})
            api.return_value = self.run_metadata(conclusion="failure")
            self.assertIn("did not succeed", self.stamp(online=True, proof=True, expected=1))
