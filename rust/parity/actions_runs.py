"""Read-only GitHub Actions queries for parity coverage and audit status."""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from urllib.parse import urlencode

import components
from recordings import MAIN_EVENTS, MANIFEST, RUN, load_manifest, matches, require, validate_source

RUST_PATH = ".github/workflows/rust.yml"
CI_PATH = ".github/workflows/ci.yml"
FORCE_MARKER = "Record explicit full parity request"
FULL_MARKER = "Record verified full parity coverage"
FULL_SHARD_MARKER = "Record full parity shard selection"
PROOF_MARKER = "Record verified bytecode comparison"
REQUIRE_STEP = "Require every job"
COVERAGE_STEP = "Verify parity coverage and proof"
SHARD_JOB = re.compile(r"parity \((?:([a-z][a-z0-9-]*) )?[0-9]+\)")


def _own_name(job):
    """A job's own name, without the caller's prefix."""
    return job["name"].rsplit(" / ", 1)[-1]


def foreign_shard(name, component):
    """Whether a job is a shard of another component. A shard-like name that cannot be read
    as any component's shard is not, so it counts against every component."""
    shard = SHARD_JOB.fullmatch(name)
    return shard is not None and (shard[1] or components.WORKFLOW) != component.name


class ActionsUnavailable(OSError):
    """The Actions service could not answer the query."""


class Actions:
    def __init__(self, repository):
        require(bool(re.fullmatch(r"[\w.-]+/[\w.-]+", repository)), "invalid GitHub repository")
        self.repository = repository

    def gh(self, *args):
        env = dict(os.environ)
        if env.get("GITHUB_TOKEN"):
            env["GH_TOKEN"] = env["GITHUB_TOKEN"]
        try:
            proc = subprocess.run(["gh", *args], env=env, capture_output=True, text=True, timeout=60)
        except (OSError, subprocess.TimeoutExpired) as exc:
            raise ActionsUnavailable("GitHub Actions query could not run") from exc
        if proc.returncode:
            status = re.search(r"HTTP (\d{3})", proc.stderr)
            if status and status[1] in {"400", "404", "410", "422"}:
                raise ValueError(f"GitHub Actions rejected the query (HTTP {status[1]})")
            raise ActionsUnavailable("GitHub Actions query failed")
        return proc.stdout

    def api(self, path, **params):
        query = "?" + urlencode(params) if params else ""
        return json.loads(self.gh("api", f"repos/{self.repository}/actions/{path}{query}"))

    def pages(self, path, key, **params):
        for page in range(1, 11):
            data = self.api(path, per_page=100, page=page, **params)
            entries = data[key]
            require(isinstance(entries, list), f"invalid Actions {key} response")
            yield from entries
            if len(entries) < 100:
                return
        raise ActionsUnavailable(f"Actions {key} query exceeded the searchable history")

    def main_rust_run(self, run):
        path = run["path"]
        return (run["event"] in MAIN_EVENTS and run["head_branch"] == "main"
                and run["repository"]["full_name"].lower() == self.repository.lower()
                and run["head_repository"]["full_name"].lower() == self.repository.lower()
                and (path == RUST_PATH or (path == CI_PATH and any(
                    workflow["path"].split("@")[0].lower() == (self.repository + "/" + RUST_PATH).lower()
                    and workflow["ref"] == "refs/heads/main"
                    for workflow in run.get("referenced_workflows", [])))))

    def source_run(self, run_id):
        require(matches(RUN, run_id), "invalid source run id")
        run = self.api(f"runs/{run_id}")
        require(str(run["id"]) == run_id and self.main_rust_run(run),
                "source must be a Rust workflow run on main in this repository")
        require(run["status"] == "completed" and run["conclusion"], "source run is not completed")
        source = {"run_id": run_id, "head_sha": run["head_sha"], "event": run["event"],
                  "ref": "refs/heads/main"}
        validate_source(source)
        return run, source

    def jobs(self, run):
        return list(self.pages(f"runs/{run['id']}/jobs", "jobs", filter="latest"))

    @staticmethod
    def has_marker(jobs, job_name, marker):
        return any(_own_name(job) == job_name
                   and any(step["name"] == marker and step["conclusion"] == "success"
                           for step in job.get("steps", [])) for job in jobs)

    @staticmethod
    def ran_full(jobs, component):
        """Whether a run has the shards 1..N of a component, each once, green and marked full: the
        verdict's full marker says nothing of a component the run did not have."""
        shards = [job for job in jobs if (m := SHARD_JOB.fullmatch(_own_name(job))) and m[1] == component.name]
        return bool(shards) and sorted(map(_own_name, shards)) == sorted(
            component.job(i) for i in range(1, len(shards) + 1)) and all(
            job.get("conclusion") == "success" and any(
                step["name"] == FULL_SHARD_MARKER and step["conclusion"] == "success"
                for step in job.get("steps", [])) for job in shards)

    @staticmethod
    def step_results(jobs, name, step):
        return [entry.get("conclusion") for job in jobs if _own_name(job) == name
                for entry in job.get("steps", []) if entry["name"] == step]

    @staticmethod
    def shards_passed(jobs, component):
        """Whether every expected shard job of a component exists once and succeeded."""
        named = [(_own_name(job), str(job.get("conclusion"))) for job in jobs]
        shards = sorted(job for job in named
                        if job[0].startswith("parity (") and not foreign_shard(job[0], component))
        return shards == sorted((component.job(i), "success") for i in component.indexes)

    @classmethod
    def unrelated_to_parity(cls, jobs, component=components.workflow()):
        """Whether a red scheduled run's jobs prove that a component's parity and the stamps passed.

        When "Require every job" fails, the verdict's later steps are skipped, so
        only the shards' own markers show that they ran the whole corpus. A
        bytecode proof is compared in those steps too, so a dispatch never qualifies.
        Anything of the component missing, repeated or different leaves the run red for it;
        another component's shards do not matter.
        """
        return (cls.shards_passed(jobs, component)
                and all(cls.step_results(jobs, component.job(i), FULL_SHARD_MARKER) == ["success"]
                        for i in component.indexes)
                and cls.step_results(jobs, "checks", "Validate recording stamps") == ["success"]
                and cls.step_results(jobs, "verdict", REQUIRE_STEP) == ["failure"]
                and cls.step_results(jobs, "verdict", COVERAGE_STEP) == ["skipped"])

    @classmethod
    def push_parity_passed(cls, jobs, component):
        """Whether a red main push's jobs prove that a component's parity passed.

        Its shards passed, and the verdict either verified the coverage or never got to it
        because another job failed. A push selects its live cases, so no full marker is
        expected. Anything missing or unclear leaves the push red for the component.
        """
        return cls.shards_passed(jobs, component) and (
            cls.step_results(jobs, "verdict", REQUIRE_STEP),
            cls.step_results(jobs, "verdict", COVERAGE_STEP)) in (
                (["success"], ["success"]), (["failure"], ["skipped"]))

    def download_reports(self, run_id, directory):
        self.gh("run", "download", run_id, "--repo", self.repository,
                "--pattern", "parity-report-*", "--dir", str(directory))

    def latest_red(self, after, *, stamping=False, component=components.workflow()):
        """Return the newest failed audit relevant to a component after its stamps' source.

        Keep a red audit in force when newer green runs have yet to be stamped.
        The explicit dispatch marker is recorded before the parity jobs start.
        """
        latest = after
        searches = [(RUST_PATH, "schedule"), (RUST_PATH, "workflow_dispatch"), (CI_PATH, "push")]
        for path, event in searches:
            workflow = path.rsplit("/", 1)[-1]
            for run in self.pages(f"workflows/{workflow}/runs", "workflow_runs",
                                  event=event, branch="main", status="completed"):
                run_id = int(run["id"])
                if run_id <= latest:
                    break
                require(run["event"] == event and run["status"] == "completed"
                        and run["conclusion"], "invalid completed Actions run")
                if run["conclusion"] == "success" or not self.main_rust_run(run):
                    continue
                if event == "schedule":
                    # A new stamp's source stays strict: any red schedule after it counts.
                    if not stamping and self.unrelated_to_parity(self.jobs(run), component):
                        continue
                    latest = run_id
                    break
                jobs = self.jobs(run)
                if event == "push" and not stamping:
                    # ci.yml calls rust.yml from its job `rust`; its other jobs reuse step names.
                    jobs = [job for job in jobs if job["name"].startswith("rust / ")]
                    if self.push_parity_passed(jobs, component):
                        continue
                    latest = run_id
                    break
                if self.has_marker(jobs, "changes", FORCE_MARKER) or (stamping and (
                        self.has_marker(jobs, "verdict", FULL_MARKER) or all(
                            self.has_marker(jobs, component.job(shard), FULL_SHARD_MARKER)
                            for shard in component.indexes))):
                    latest = run_id
                    break
                if event == "workflow_dispatch":
                    # Earlier versions did not record dispatch inputs in job steps.
                    # If evidence was lost, conservatively retain a red dispatch.
                    recorded = any(job["name"] == "changes" and any(
                        step["name"] == FORCE_MARKER for step in job.get("steps", [])) for job in jobs)
                    if stamping or not recorded:
                        full = self.reported_full(run, jobs, component)
                        if full is True or (not recorded and full is None):
                            latest = run_id
                            break
                elif stamping and self.reported_full(run, jobs, component):
                    latest = run_id
                    break
        return latest if latest > after else 0

    def reported_full(self, run, jobs, component=components.workflow()):
        """Check legacy or failed runs for a component's full coverage in its shard reports."""
        from parity_ci import read_reports

        # No usable reports means the caller cannot certify that this was full.
        if not any(_own_name(job) in {component.job(shard) for shard in component.indexes}
                   and any(step["name"] == "Parity shard" for step in job.get("steps", []))
                   for job in jobs):
            return None
        artifacts = list(self.pages(f"runs/{run['id']}/artifacts", "artifacts"))
        available = {a["name"] for a in artifacts if not a["expired"]}
        if not {component.artifact(shard) for shard in component.indexes} <= available:
            return None
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            self.download_reports(str(run["id"]), directory)
            source = {"run_id": str(run["id"]), "head_sha": run["head_sha"], "event": run["event"],
                      "ref": "refs/heads/main"}
            reports = read_reports(directory, component.shards, ("both", "check"), source,
                                   component=component.name)
            seen = set()
            for i in component.indexes:
                shard = f"{i}/{component.shards}"
                checked = reports["check", shard][1].keys()
                if seen & checked or reports["both", shard][1].keys() != checked:
                    return False
                seen |= checked
            return bool(seen)


def audit_snapshot(actions, path=MANIFEST, component=components.workflow()):
    try:
        source = load_manifest(path)["source"]
        # With no stamps there is no audit watermark to invalidate.
        if source is None:
            return "0"
        return str(actions.latest_red(int(source["run_id"]), component=component))
    except (OSError, ValueError, TypeError, KeyError) as exc:
        print(f"WARNING: parity audit unavailable: {exc}", file=sys.stderr)
        return "unavailable"


def audit(actions, found):
    """{component: watermark}, each from its own manifest's source."""
    return {name: audit_snapshot(actions, component.manifest, component) for name, component in found.items()}


def failed_jobs(jobs):
    failed = sorted(job["name"] for job in jobs
                    if job["conclusion"] not in {"success", "skipped", "neutral"})
    parity_failed = any(name.rsplit(" / ", 1)[-1].startswith("parity (") for name in failed)
    kind = "Parity failed" if parity_failed else "Failure outside the parity shards"
    names = ", ".join(" ".join(name.splitlines()) for name in failed)
    return f"{kind}. Failed jobs: {names or 'unavailable'}."


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("audit", "failed-jobs"))
    parser.add_argument("--run-id")
    parser.add_argument("--repository", default=os.environ.get("GITHUB_REPOSITORY", ""))
    args = parser.parse_args()
    actions = Actions(args.repository)
    if args.command == "audit":
        print(json.dumps(audit(actions, components.discover()), separators=(",", ":")))
    else:
        require(matches(RUN, args.run_id), "invalid alert run id")
        print(failed_jobs(actions.jobs({"id": args.run_id})))


if __name__ == "__main__":
    main()
