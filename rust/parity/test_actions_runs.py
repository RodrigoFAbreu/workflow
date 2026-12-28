"""Actions audit tests with a stand-in for GitHub's answers."""
import contextlib
import copy
import io
import json
import os
import subprocess
import tempfile
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path
from unittest.mock import patch

import actions_runs
import components
import live_plan
from actions_runs import (COVERAGE_STEP, FORCE_MARKER, FULL_MARKER, FULL_SHARD_MARKER, PLAN_MARKER, REQUIRE_STEP,
                          Actions, ActionsUnavailable, CI_PATH, RUST_PATH, audit, audit_text, failed_jobs, plan)

NOW = datetime(2026, 12, 27, 12, tzinfo=timezone.utc)
WORKFLOW = components.workflow()
ALPHA = components.Component("alpha", Path("/x"), 2, ("a",))
FOUND = {"workflow": WORKFLOW, "alpha": ALPHA}


class Clock(datetime):
    """A clock that stands at NOW."""

    @classmethod
    def now(cls, tz=None):
        return NOW.astimezone(tz)


def sha(number):
    return f"{number:040x}"


def step(name, conclusion="success"):
    return {"name": name, "conclusion": conclusion}


def job(name, conclusion="success", *steps):
    return {"name": name, "conclusion": conclusion, "steps": list(steps)}


def rust_jobs(*, full=True, forced=False, planned=False, found=FOUND, red=(), require="success", coverage="success",
              prefix=""):
    """The jobs of a rust.yml run: `red` maps a job name to its conclusion."""
    red = dict(red)
    if red and require == "success":
        require, coverage = "failure", "skipped"
    marker = "success" if full else "skipped"
    jobs = [job("changes", "success", step(FORCE_MARKER, "success" if forced else "skipped"),
                step(PLAN_MARKER, "success" if planned else "skipped")),
            job("python-checks", "success", step("Validate recording stamps"))]
    for component in found.values():
        for i in component.indexes:
            jobs.append(job(component.job(i), red.get(component.job(i), "success"), step(FULL_SHARD_MARKER, marker)))
    jobs += [job("supply-chain", red.get("supply-chain", "success")),
             job("verdict", "success" if (require, coverage) == ("success", "success") else "failure",
                 step(REQUIRE_STEP, require), step(COVERAGE_STEP, coverage),
                 step(FULL_MARKER, "success" if full and coverage == "success" else "skipped"))]
    return [{**entry, "name": prefix + entry["name"]} for entry in jobs]


class FakeGitHub(Actions):
    """GitHub's answers: runs with their jobs, the commits of main and the published releases."""

    def __init__(self):
        super().__init__("owner/repo")
        self.runs, self.run_jobs, self.commits, self.releases = [], {}, [], {}
        self.broken = None  # a part of a path that has no answer
        self.asked = []

    def add(self, event, jobs, *, hours=1, conclusion=None, status="completed", attempt=1, commit=1, path=None, **fields):
        run_id = 100 + len(self.runs)
        path = path or (CI_PATH if event == "push" else RUST_PATH)
        verdict = next((j for j in jobs if j["name"].endswith("verdict")), {"conclusion": "cancelled"})
        self.runs.append({
            "id": run_id, "status": status, "run_attempt": attempt, "event": event, "path": path, "head_branch": "main",
            "conclusion": (conclusion or verdict["conclusion"]) if status == "completed" else None,
            "created_at": f"{NOW - timedelta(hours=hours):%Y-%m-%dT%H:%M:%SZ}", "head_sha": sha(commit),
            "repository": {"full_name": "owner/repo"}, "head_repository": {"full_name": "owner/repo"},
            "referenced_workflows": [{"path": f"owner/repo/{RUST_PATH}@x", "ref": "refs/heads/main"}], **fields})
        self.run_jobs[run_id] = jobs
        return run_id

    def push(self, commit=1, **kwargs):
        run = {key: kwargs.pop(key) for key in ("hours", "conclusion", "status", "attempt") if key in kwargs}
        return self.add("push", rust_jobs(prefix="rust / ", **{"full": False, **kwargs}), commit=commit, **run)

    def daily(self, **kwargs):
        run = {key: kwargs.pop(key) for key in ("hours", "conclusion", "status", "attempt", "commit") if key in kwargs}
        return self.add("schedule", rust_jobs(planned=True, **kwargs), **run)

    def repo_api(self, path, **params):
        self.asked.append(path)
        if self.broken and self.broken in path:
            raise ActionsUnavailable("timeout")
        if path == "commits":
            shas = [c["sha"] for c in self.commits]
            return self.commits[shas.index(params["sha"]):] if params["sha"] in shas else []
        if path.startswith("releases/tags/"):
            if path.rsplit("/", 1)[1] not in self.releases:
                raise ValueError("GitHub Actions rejected the query (HTTP 404)")
            return {"draft": self.releases[path.rsplit("/", 1)[1]]}
        if path.endswith("/jobs"):
            assert params["filter"] == "latest"
            return {"jobs": self.run_jobs[int(path.split("/")[2])]}
        file = path.split("/")[2]
        found = [run for run in self.runs if run["path"].endswith("/" + file) and run["event"] == params["event"]
                 and run["head_sha"] == params.get("head_sha", run["head_sha"])
                 and run["status"] == params.get("status", run["status"])]
        # `created` is not applied here: the code must check a run's age itself.
        assert params["branch"] == "main"
        return {"workflow_runs": sorted(found, key=lambda run: -run["id"])}


class AuditTest(unittest.TestCase):
    """The state of main's full live runs."""

    def setUp(self):
        self.github = FakeGitHub()

    def states(self):
        with contextlib.redirect_stderr(io.StringIO()):
            return audit(self.github, FOUND, NOW)

    def expect(self, workflow, alpha=None):
        self.assertEqual(self.states(), {"workflow": workflow, "alpha": alpha or workflow})

    def test_a_daily_run_is_green_for_36_hours(self):
        self.expect("stale")  # the first day
        self.github.daily(hours=36)
        self.expect("green")
        self.github.runs[0]["created_at"] = f"{NOW - timedelta(hours=36, seconds=1):%Y-%m-%dT%H:%M:%SZ}"
        self.expect("stale")

    def test_the_full_run_of_a_push_ends_the_first_day(self):
        self.github.push(full=True)
        self.expect("green")
        # A run of the version before this rule had no planned marker, and a red one still counts.
        self.github.push(full=True, red={"parity (2)": "failure"})
        self.expect("red:101", "green")

    def test_later_small_runs_never_hide_a_red_full_one(self):
        self.github.daily(hours=30)
        red = self.github.daily(hours=6, red={"parity (3)": "failure"})
        for hours in (5, 4, 3):
            self.github.push(hours=hours)
        self.expect(f"red:{red}", "green")  # alpha's shards of the red run do not matter, the older one is green
        self.github.daily(hours=1)
        self.expect("green")

    def test_a_small_red_push_is_no_full_run(self):
        self.github.daily(hours=6)
        self.github.push(red={"parity (3)": "failure"})
        self.expect("green")

    def test_a_shard_run_again_counts_by_its_latest_attempt(self):
        self.github.daily(hours=30)
        run = self.github.daily(hours=6, red={"parity (3)": "failure"})
        self.expect(f"red:{run}", "green")
        # Its failed job runs again: until it ends, the run is not finished, and stays red.
        self.github.runs[1].update(status="in_progress", conclusion=None, run_attempt=2)
        self.github.run_jobs[run] = rust_jobs(planned=True, red={"parity (3)": None, "verdict": None})
        self.assertEqual(self.states()["workflow"], f"red:{run}")
        self.github.runs[1].update(status="completed", conclusion="success")
        self.github.run_jobs[run] = rust_jobs(planned=True)
        self.expect("green")

    def test_a_run_counts_as_green_only_when_all_of_it_has_ended(self):
        run = self.github.push(full=True, planned=True)
        self.github.runs[0].update(status="in_progress", conclusion=None, run_attempt=2)
        self.expect(f"red:{run}")
        self.github.runs[0].update(status="completed", conclusion="success")
        self.expect("green")

    def test_a_run_started_again_as_a_whole_stays_red_from_its_first_moment(self):
        self.github.daily(hours=20)
        run = self.github.push(full=True, planned=True, red={"parity (3)": "failure"})
        self.expect(f"red:{run}", "green")
        for jobs in ([], [job("rust / changes", None)], [job("rust / changes", "cancelled")]):
            for status in ("in_progress", "completed"):
                self.github.runs[1].update(status=status, conclusion="cancelled", run_attempt=2)
                self.github.run_jobs[run] = jobs
                self.expect(f"red:{run}")

    def test_a_first_attempt_that_still_runs_says_nothing(self):
        self.github.daily(hours=20)
        self.github.daily(status="in_progress")
        self.expect("green")
        self.github.runs.pop(0)
        self.expect("stale")

    def test_a_full_run_that_ended_early_is_red(self):
        for change in ("cancelled", "timed_out", None):
            for name in ("parity (1)", "parity (alpha 2)"):
                with self.subTest(change=change, name=name):
                    self.github = FakeGitHub()
                    self.github.daily(hours=20)
                    run = self.github.daily(red={name: change})
                    alpha = "alpha" in name
                    self.expect("green" if alpha else f"red:{run}", f"red:{run}" if alpha else "green")
        for jobs in ([], [job("changes", "cancelled")]):  # nothing started
            self.github = FakeGitHub()
            self.github.daily(hours=20)
            run = self.github.add("schedule", jobs, conclusion="cancelled")
            self.expect(f"red:{run}")
        # A push that was planned in full, and whose shards never started.
        self.github = FakeGitHub()
        self.github.daily(hours=20)
        run = self.github.add("push", [job("rust / changes", "success", step(PLAN_MARKER))], conclusion="cancelled")
        self.expect(f"red:{run}")

    def test_missing_evidence_in_a_successful_run_is_not_green(self):
        def edit(change):
            jobs = rust_jobs(planned=True)
            change(jobs)
            return jobs
        shard = 2
        for name, jobs in {
                "an unmarked shard": edit(lambda jobs: jobs[shard]["steps"].clear()),
                "a skipped shard": edit(lambda jobs: jobs[shard].update(conclusion="skipped")),
                "no shard at all but alpha's": edit(lambda jobs: jobs.__delitem__(slice(2, 2 + WORKFLOW.shards))),
                "a red verdict": edit(lambda jobs: jobs[-1].update(conclusion="failure")),
                "no verdict": edit(lambda jobs: jobs.pop()),
                "two verdicts": edit(lambda jobs: jobs.append(copy.deepcopy(jobs[-1]))),
                "coverage not verified": edit(lambda jobs: jobs[-1]["steps"][1].update(conclusion="skipped")),
                "requirement not verified": edit(lambda jobs: jobs[-1]["steps"][0].update(conclusion="failure")),
                }.items():
            with self.subTest(name):
                self.github = FakeGitHub()
                self.github.add("schedule", jobs, conclusion="success")
                self.assertNotEqual(self.states()["workflow"], "green")

    def test_a_failure_outside_the_comparison_is_neither_red_nor_green(self):
        run = self.github.daily(red={"supply-chain": "failure"})
        self.expect("stale")
        self.github.daily(hours=20)
        self.expect("green")
        self.github.run_jobs[run][1]["steps"][0]["conclusion"] = "failure"  # the stamps
        self.expect(f"red:{run}")
        # A forced dispatch always counts: its bytecode proof may not have been compared.
        self.github.runs[0].update(event="workflow_dispatch")
        self.github.run_jobs[run] = rust_jobs(forced=True, red={"supply-chain": "failure"})
        self.expect(f"red:{run}")

    def test_a_push_whose_other_tests_failed_still_proves_its_comparison(self):
        self.github.push(full=True, planned=True, conclusion="failure")
        self.github.run_jobs[100].append(job("tests / verdict", "failure", step(REQUIRE_STEP, "failure")))
        self.expect("green")

    def test_a_dispatch_counts_only_when_it_was_forced(self):
        self.github.add("workflow_dispatch", rust_jobs(full=False, red={"parity (1)": "failure"}))
        self.expect("stale")
        run = self.github.add("workflow_dispatch", rust_jobs(forced=True, red={"parity (1)": "failure"}))
        self.expect(f"red:{run}", f"red:{run}")

    def test_a_component_that_the_run_did_not_have_is_not_green(self):
        self.github.daily(found={"workflow": WORKFLOW})
        self.expect("green", "stale")

    def test_a_push_can_be_full_for_one_component(self):
        self.github.daily(hours=20, red={"parity (alpha 1)": "failure"})
        jobs = rust_jobs(full=False, prefix="rust / ")
        for entry in jobs:
            if "alpha" in entry["name"]:
                entry["steps"][0]["conclusion"] = "success"
        self.github.add("push", jobs)
        # Alpha is green by the push. The verdict of the daily run never verified the Workflow's coverage.
        self.expect("stale", "green")

    def test_a_change_of_the_shard_count_keeps_an_older_green_run(self):
        self.github.daily(found={"workflow": components.Component("workflow", Path("/x"), 2, ("a",)), "alpha": ALPHA})
        self.expect("green")

    def test_a_shard_that_no_component_owns_counts_against_all(self):
        run = self.github.daily(red={"supply-chain": "failure"})
        self.github.run_jobs[run].append(job("parity (${{ matrix.label }})", "failure"))
        self.expect(f"red:{run}")

    def test_other_repositories_branches_and_workflows_do_not_count(self):
        for change in ({"head_repository": {"full_name": "fork/repo"}}, {"head_branch": "topic"}, {"path": "x/rust.yml"}):
            self.github = FakeGitHub()
            self.github.daily(**{})
            self.github.runs[0].update(change)
            self.expect("stale")
        self.github = FakeGitHub()
        self.github.push(full=True, planned=True)
        self.github.runs[0]["referenced_workflows"][0]["ref"] = "refs/heads/topic"
        self.expect("stale")

    def test_no_answer_is_not_green(self):
        self.github.daily()
        for part in ("runs", "/jobs"):
            self.github.broken = part
            self.expect("unavailable")
        self.github.broken = None
        self.github.runs[0]["created_at"] = "yesterday"
        self.expect("unavailable")

    def test_the_text_says_why_and_how_to_start_a_run(self):
        self.assertEqual(audit_text({"workflow": "green"}), "")
        for state, words in (("red:43", "43, is not green"), ("stale", "last 36 hours"), ("unavailable", "could not be read")):
            text = audit_text({"workflow": state, "alpha": "green"})
            self.assertIn(words, text)
            self.assertIn("workflow:", text)
            self.assertNotIn("alpha", text)
            self.assertIn("`gh workflow run rust.yml --ref main -f force_full=true`", text)
            self.assertIn("anyone with write access", text)


class PlanTest(unittest.TestCase):
    """The base of a push, whether it publishes, and the job outputs."""

    def setUp(self):
        self.github = FakeGitHub()
        self.github.commits = [{"sha": sha(n), "parents": [{"sha": sha(n - 1)}]} for n in range(9, 0, -1)]
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.version("2.0.0")
        self.github.releases = {"v2.0.0": False}

    def version(self, value):
        (self.root / "manifest.json").write_text(json.dumps({"workflow_version": value}))

    def plan(self, event="push", ref="refs/heads/main", head=9, forced=False, **env):
        # The runs of this file lie before NOW, so the plan is asked at that time too.
        with contextlib.redirect_stderr(io.StringIO()), patch.object(actions_runs, "datetime", Clock):
            found = plan(self.github, FOUND, {"GITHUB_EVENT_NAME": event, "GITHUB_REF": ref, "GITHUB_SHA": sha(head), **env},
                         self.root, forced=forced)
        self.assertEqual(found.keys(), {"audit", "base", "release", "full"})
        return found

    def test_the_base_is_the_nearest_green_commit_before_the_push(self):
        self.github.daily()
        self.github.push(5)
        self.assertEqual(self.plan()["base"], sha(5))
        self.github.push(7)
        self.assertEqual(self.plan(), {"audit": '{"workflow":"green","alpha":"green"}', "base": sha(7),
                                       "release": "false", "full": "false"})
        self.github.push(9)  # a run of this very commit says nothing about what came before
        self.assertEqual(self.plan()["base"], sha(7))

    def test_a_push_run_again_as_a_whole_compares_everything(self):
        """Its first attempt may have been a full run that found something."""
        self.github.daily()
        self.github.push(8)
        self.assertEqual(self.plan(GITHUB_RUN_ATTEMPT="1")["base"], sha(8))
        found = self.plan(GITHUB_RUN_ATTEMPT="2")
        self.assertEqual((found["base"], found["full"]), ("", "true"))

    def test_a_commit_without_a_green_and_complete_run_is_passed_over(self):
        def without_coverage(jobs):
            jobs[-1]["steps"][1]["conclusion"] = "skipped"
        for name, change in {
                "red": {"conclusion": "failure"}, "cancelled": {"conclusion": "cancelled"},
                "running": {"status": "in_progress"}, "queued": {"status": "queued"},
                "coverage not verified": without_coverage, "no jobs": lambda jobs: jobs.clear(),
                "no rust job": lambda jobs: [j.update(name="tests / " + j["name"][7:]) for j in jobs],
                "missing": None}.items():
            with self.subTest(name):
                self.github.runs.clear()
                self.github.push(6)
                if change is not None:
                    run = self.github.push(8, **(change if isinstance(change, dict) else {"conclusion": "success"}))
                    if callable(change):
                        change(self.github.run_jobs[run])
                self.assertEqual(self.plan()["base"], sha(6))

    def test_a_commit_run_twice_counts_by_its_newest_run(self):
        self.github.push(6)
        self.github.push(8)
        self.github.push(8, conclusion="failure")
        self.assertEqual(self.plan()["base"], sha(6))

    def test_only_an_ancestor_can_be_the_base(self):
        self.github.daily()
        self.github.push(77)
        self.assertEqual(self.plan()["base"], "")
        self.assertEqual(self.plan()["full"], "true")
        self.github.push(5)
        self.github.commits = [c for c in self.github.commits if c["sha"] != sha(6)]  # a gap in the history
        self.assertEqual(self.plan()["base"], "")

    def test_a_base_that_cannot_be_read_means_everything(self):
        self.github.daily()
        self.github.push(8)
        self.assertEqual(self.plan()["full"], "false")
        for part in ("commits", "ci.yml", "/jobs"):
            self.github.broken = part
            found = self.plan()
            self.assertEqual((found["base"], found["full"]), ("", "true"), part)
        self.github.broken = None
        self.github.commits = []
        self.assertEqual(self.plan()["base"], "")

    def test_a_commit_that_will_publish_runs_everything(self):
        self.github.daily()
        self.github.push(8)
        self.version("2.0.1")
        for event in ("push", "workflow_dispatch"):
            found = self.plan(event)
            self.assertEqual((found["release"], found["full"]), ("true", "true"))
        self.assertEqual(self.plan("workflow_dispatch", "refs/heads/topic")["release"], "false")
        self.assertEqual(self.plan("pull_request", "refs/pull/1/merge")["release"], "false")
        self.github.releases["v2.0.1"] = True  # a draft is not published
        self.assertEqual(self.plan()["release"], "true")
        self.github.releases["v2.0.1"] = False
        self.assertEqual(self.plan()["release"], "false")
        self.github.broken = "releases/"
        self.assertEqual(self.plan()["release"], "true")
        self.github.broken = None
        for text in ("{", "{}", '{"workflow_version": 2}', '{"workflow_version": "2.0.0/../x"}'):
            (self.root / "manifest.json").write_text(text)
            self.assertEqual(self.plan()["release"], "true", text)

    def test_the_planned_marker_follows_the_decision(self):
        self.github.push(8)
        self.assertEqual(self.plan()["full"], "true")  # no full run yet: stale
        self.github.daily()
        self.assertEqual(self.plan()["full"], "false")
        self.assertEqual(self.plan("schedule")["full"], "true")
        self.assertEqual(self.plan("workflow_dispatch", forced=True)["full"], "true")
        self.assertEqual(self.plan("workflow_dispatch")["full"], "false")
        self.assertEqual(self.plan("pull_request", "refs/pull/1/merge")["full"], "false")

    def test_the_command_writes_the_outputs_and_the_warning(self):
        output = self.root / "output"
        with (patch.object(actions_runs, "Actions", return_value=self.github),
              patch.object(components, "REPO", self.root), patch.object(components, "discover", return_value=FOUND),
              patch.dict(os.environ, {"GITHUB_EVENT_NAME": "pull_request", "GITHUB_REF": "refs/pull/1/merge",
                                      "GITHUB_OUTPUT": str(output)}),
              patch("sys.argv", ["actions_runs.py", "plan"]), contextlib.redirect_stdout(io.StringIO()) as out):
            self.assertEqual(actions_runs.main(), 0)
        self.assertEqual(output.read_text().splitlines(),
                         ['audit={"workflow":"stale","alpha":"stale"}', "base=", "release=false", "full=true"])
        self.assertIn("::warning title=Everything runs live::workflow, alpha: main has no green full", out.getvalue())


class ReleaseGateTest(unittest.TestCase):
    """No release without its green full live run on main."""

    def setUp(self):
        self.github = FakeGitHub()
        self.repo = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.git("init", "-q")
        self.target = self.commit("payload/a.py", b"text\n")
        self.tip = self.commit("docs/b.md", b"later\n")

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                               *args], check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, path, data):
        (self.repo / path).parent.mkdir(parents=True, exist_ok=True)
        (self.repo / path).write_bytes(data)
        self.git("add", "-A")
        self.git("commit", "-qm", path)
        return self.git("rev-parse", "HEAD")

    def run_on(self, commit, event="push", **kwargs):
        run = self.github.push(planned=True, **{"full": True, **kwargs}) if event == "push" else self.github.daily(**kwargs)
        self.github.runs[-1]["head_sha"] = commit
        return run

    def gate(self, target=None, tip=None, current=None):
        with contextlib.redirect_stdout(io.StringIO()) as out:
            run = actions_runs.release_gate(self.github, self.repo, target or self.target, tip or self.tip, current)
        self.assertIn(f"full live run {run} of", out.getvalue())
        return run

    def refused(self, words="no green full live run", **kwargs):
        with self.assertRaisesRegex(ValueError, words):
            self.gate(**kwargs)

    def test_a_python_release_takes_the_run_of_its_commit_or_of_the_tip(self):
        self.refused()
        run = self.run_on(self.tip)
        self.assertEqual(self.gate(), run)
        run = self.run_on(self.target)
        self.assertEqual(self.gate(), run)
        self.assertEqual(self.gate(tip=self.target), run)

    def test_a_release_with_a_program_needs_exactly_its_tree(self):
        target = self.commit("payload/scripts/workflow", b"\x7fELF\0\1")
        tip = self.commit("docs/b.md", b"other\n")
        self.run_on(tip)
        self.run_on(self.tip)
        self.refused("run the CI run of " + target, target=target, tip=tip)
        same = self.commit("payload/scripts/workflow", b"\x7fELF\0\1\2")
        self.run_on(same)
        self.refused(target=target, tip=same)
        run = self.run_on(target, "schedule")
        self.assertEqual(self.gate(target=target, tip=tip), run)
        # Another commit with the same tree is the same release.
        self.git("commit", "-q", "--allow-empty", "-m", "empty")
        empty = self.git("rev-parse", "HEAD")
        self.assertEqual(self.gate(target=same, tip=empty), run - 1)
        self.assertEqual(self.gate(target=empty, tip=same), run - 1)

    def test_a_small_red_or_unfinished_run_is_not_enough(self):
        for kwargs in ({"full": False}, {"red": {"parity (1)": "failure"}}, {"red": {"parity (alpha 2)": "cancelled"}},
                       {"red": {"supply-chain": "failure"}}, {"status": "in_progress"},
                       {"status": "in_progress", "attempt": 2}):
            with self.subTest(kwargs):
                self.github.runs.clear()
                self.run_on(self.target, **kwargs)
                self.refused("gh workflow run rust.yml --ref main -f force_full=true", tip=self.target)

    def test_the_newest_full_run_of_a_commit_decides(self):
        green = self.run_on(self.target)
        self.github.push()
        self.github.runs[-1]["head_sha"] = self.target
        self.assertEqual(self.gate(), green)  # a small run says nothing
        self.run_on(self.target, red={"parity (1)": "failure"})
        self.refused()
        green = self.run_on(self.target, "schedule")
        self.assertEqual(self.gate(), green)

    def test_the_run_that_publishes_counts_once_its_comparison_is_done(self):
        run = self.run_on(self.target, status="in_progress")
        self.refused()
        self.assertEqual(self.gate(current=str(run)), run)
        self.github.run_jobs[run][3]["conclusion"] = None
        self.refused(current=str(run))

    def test_a_run_elsewhere_does_not_count(self):
        self.run_on(self.target)
        self.github.runs[-1]["head_branch"] = "topic"
        self.refused()

    def test_no_answer_refuses(self):
        self.run_on(self.target)
        self.github.broken = "/jobs"
        with (patch.object(actions_runs, "Actions", return_value=self.github), patch.object(components, "REPO", self.repo),
              contextlib.redirect_stdout(io.StringIO()) as out):
            argv = ["actions_runs.py", "release", "--target", self.target, "--tip", self.tip]
            with patch("sys.argv", argv):
                self.assertEqual(actions_runs.main(), 1)
                self.github.broken = None
                self.assertEqual(actions_runs.main(), 0)
            with patch("sys.argv", [*argv[:3], "HEAD", *argv[4:]]):
                self.assertEqual(actions_runs.main(), 1)
        self.assertIn("::error::timeout", out.getvalue())
        self.assertIn("::notice::the full live comparison of this release is run 100", out.getvalue())

    def test_every_release_file_is_looked_at(self):
        for folder in ("payload", "fixtures", "templates"):
            commit = self.commit(f"{folder}/deep/x", b"a\0b")
            self.assertTrue(actions_runs.holds_program(self.repo, commit))
            self.commit(f"{folder}/deep/x", b"text")
        self.assertFalse(actions_runs.holds_program(self.repo, self.commit("rust/x", b"a\0b")))


class StampSourceTest(unittest.TestCase):
    """`latest_red`: a later red full run on main refuses an older source of new stamps."""

    def setUp(self):
        self.github = FakeGitHub()

    def red(self, after=99, component=WORKFLOW):
        return self.github.latest_red(after, component)

    def test_every_red_scheduled_run_counts(self):
        self.github.daily()
        self.assertEqual(self.red(), 0)
        run = self.github.daily(red={"supply-chain": "failure"})
        self.github.daily()
        self.assertEqual(self.red(), run)
        self.assertEqual(self.red(run), 0)

    def test_a_red_push_or_dispatch_counts_when_it_was_full(self):
        self.github.push(red={"parity (1)": "failure"})
        with patch.object(self.github, "reported_full", return_value=None):
            self.assertEqual(self.red(), 0)
            for options in ({"full": True}, {"planned": True}):
                run = self.github.push(red={"parity (1)": "failure"}, **options)
                self.assertEqual(self.red(run - 1), run)
            run = self.github.add("workflow_dispatch", rust_jobs(forced=True, red={"parity (1)": "failure"}))
            self.assertEqual(self.red(run - 1), run)
            run = self.github.add("workflow_dispatch", [job("changes", "failure")])  # before the marker existed
            self.assertEqual(self.red(run - 1), run)
        run = self.github.push(red={"parity (1)": "failure"})
        with patch.object(self.github, "reported_full", return_value=True):
            self.assertEqual(self.red(run - 1), run)


class ActionsTest(unittest.TestCase):
    def setUp(self):
        self.actions = Actions("owner/repo")

    @staticmethod
    def run_data(run_id, conclusion="failure", event="schedule", **fields):
        return {"id": run_id, "status": "completed", "conclusion": conclusion, "event": event,
                "path": CI_PATH if event == "push" else RUST_PATH, "head_branch": "main",
                "repository": {"full_name": "owner/repo"}, "head_repository": {"full_name": "owner/repo"},
                "head_sha": "a" * 40, **fields}

    @staticmethod
    def unrelated_failure_jobs():
        jobs = rust_jobs(found={"workflow": WORKFLOW}, forced=True, red={"supply-chain": "failure"})
        return [{**entry, "name": "caller / " + entry["name"]} for entry in jobs]

    def unrelated(self, jobs):
        return self.actions.unrelated_to_parity(jobs)

    def test_only_a_failure_outside_parity_is_unrelated(self):
        self.assertTrue(self.unrelated(self.unrelated_failure_jobs()))
        first = 2  # the first shard
        for name, change in {
                "failed shard": lambda jobs: jobs[first].update(conclusion="failure"),
                "cancelled shard": lambda jobs: jobs[first].update(conclusion="cancelled"),
                "missing shard": lambda jobs: jobs.pop(first),
                "duplicate shard": lambda jobs: jobs.append(copy.deepcopy(jobs[first])),
                "duplicate failed shard": lambda jobs: jobs.insert(0, job("parity (1)", "failure")),
                "extra shard": lambda jobs: jobs.append(job(f"caller / parity ({WORKFLOW.shards + 1})")),
                "missing full marker": lambda jobs: jobs[first]["steps"].clear(),
                "skipped full marker": lambda jobs: jobs[first]["steps"][0].update(conclusion="skipped"),
                "failed validation": lambda jobs: jobs[1]["steps"][0].update(conclusion="failure"),
                "skipped validation": lambda jobs: jobs[1]["steps"][0].update(conclusion="skipped"),
                "no validation": lambda jobs: jobs.pop(1),
                "validated twice": lambda jobs: jobs.append(
                    job("caller / checks", "success", step("Validate recording stamps"))),
                "failed proof": lambda jobs: jobs[-1]["steps"][1].update(conclusion="failure"),
                "duplicate proof": lambda jobs: jobs[-1]["steps"].append(copy.deepcopy(jobs[-1]["steps"][1])),
                "missing verdict": lambda jobs: jobs.pop(),
                "passed job check": lambda jobs: jobs[-1]["steps"][0].update(conclusion="success")}.items():
            with self.subTest(name):
                jobs = self.unrelated_failure_jobs()
                change(jobs)
                self.assertFalse(self.unrelated(jobs))

    def test_the_stamps_may_have_been_validated_by_the_old_checks_job(self):
        jobs = self.unrelated_failure_jobs()
        jobs[1]["name"] = "caller / checks"
        self.assertTrue(self.unrelated(jobs))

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


if __name__ == "__main__":
    unittest.main()
