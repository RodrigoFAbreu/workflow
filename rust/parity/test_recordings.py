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
        self.write(self.path, recordings.EMPTY)
        for cid in ("one", "two"):
            directory = self.target / cid
            directory.mkdir(parents=True)
            self.write(directory / "case.json", {
                "id": cid, "kind": "cli",
                "argv": {"python": ["{PYTHON}", "-c", "pass"], "rust": ["{PYTHON}", "-c", "pass"]},
            })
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

    def stamp(self, *, check=False, source=None, expected=0):
        source = source or self.source
        args = ["--worktree", str(self.repo)]
        if check:
            args += ["--check"]
        else:
            args += [str(self.reports), "--shards", "1",
                     "--run-id", source["run_id"], "--head-sha", source["head_sha"],
                     "--event", source["event"], "--ref", source["ref"]]
        out = io.StringIO()
        with contextlib.redirect_stderr(out), contextlib.redirect_stdout(out):
            self.assertEqual(stamp_recordings.main(args), expected, out.getvalue())
        return out.getvalue()

    def live(self, *, manifest=None, fp=True, touched=(), full=False):
        if manifest is None:
            manifest = recordings.load_manifest(self.path)
        return recordings.live_reasons(self.cases, manifest, self.fingerprint if fp is True else fp,
                                       "sha1", touched=touched, force_full=full)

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
        expected.write_text("after")
        self.commit()
        self.assertEqual(self.live(), {"one": "digest"})
        self.assertIn("stale recording stamp(s): ['one']", self.stamp(check=True, expected=1))
        touched = parity_ci.touched_cases(self.target, self.cases, "pull_request")
        self.assertEqual(touched, {"one"})
        self.assertEqual(self.live(touched=touched), {"one": "touched"})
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
            self.assertEqual(self.live(touched=parity_ci.touched_cases(self.target, self.cases, "pull_request")),
                             {"one": "touched", "two": "touched"})
        self.path.unlink()
        self.assertEqual(self.live(manifest=parity_ci.load_for_selection(self.path)),
                         {"one": "unstamped", "two": "unstamped"})

    def test_live_only_drift_is_caught_by_fingerprint_or_pr_touch(self):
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
        self.assertEqual(self.live(fp=example_fingerprint("live drift"))[case.id], "fingerprint")
        self.assertEqual(self.live(touched={case.id})[case.id], "touched")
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
        self.assertIn("worktree case digest differs from HEAD", self.stamp(expected=1))

    def test_manifest_check_rejects_hand_edits_missing_provenance_and_duplicate_keys(self):
        self.reports_green()
        self.stamp()
        original = recordings.load_manifest(self.path)
        for key in ("run_id", "head_sha"):
            altered = copy.deepcopy(original)
            altered["source"].pop(key)
            self.write(self.path, altered)
            self.assertIn("source", self.stamp(check=True, expected=1))
        altered = copy.deepcopy(original)
        altered["fingerprints"][self.fingerprint["id"]]["python_build"] = "hand edit"
        self.write(self.path, altered)
        self.assertIn("does not match its fields", self.stamp(check=True, expected=1))
        altered = copy.deepcopy(original)
        altered["stamps"]["one"]["digest"] = "f" * 40
        self.write(self.path, altered)
        self.assertIn("stale recording stamp", self.stamp(check=True, expected=1))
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
