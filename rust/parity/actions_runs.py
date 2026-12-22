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

from recordings import MAIN_EVENTS, MANIFEST, RUN, load_manifest, matches, require, validate_source

RUST_PATH = ".github/workflows/rust.yml"
CI_PATH = ".github/workflows/ci.yml"
FORCE_MARKER = "Record explicit full parity request"
FULL_MARKER = "Record verified full parity coverage"
FULL_SHARD_MARKER = "Record full parity shard selection"
PROOF_MARKER = "Record verified bytecode comparison"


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
        return any(job["name"].rsplit(" / ", 1)[-1] == job_name
                   and any(step["name"] == marker and step["conclusion"] == "success"
                           for step in job.get("steps", [])) for job in jobs)

    @staticmethod
    def unrelated_to_parity(jobs):
        """Whether a red scheduled run's jobs prove that parity and the stamps passed.

        When "Require every job" fails, the verdict's later steps are skipped, so
        only the shards' own markers show that they ran the whole corpus. A
        bytecode proof is compared in those steps too, so a dispatch never qualifies.
        Anything missing, repeated or different leaves the run red.
        """
        def results(name, step):
            return [entry.get("conclusion") for job in jobs if job["name"].rsplit(" / ", 1)[-1] == name
                    for entry in job.get("steps", []) if entry["name"] == step]

        named = [(job["name"].rsplit(" / ", 1)[-1], str(job.get("conclusion"))) for job in jobs]
        shards = sorted(job for job in named if job[0].startswith("parity ("))
        return (shards == [("parity (1)", "success"), ("parity (2)", "success")]
                and all(results(name, FULL_SHARD_MARKER) == ["success"] for name, _ in shards)
                and results("checks", "Validate recording stamps") == ["success"]
                and results("verdict", "Require every job") == ["failure"]
                and results("verdict", "Verify parity coverage and proof") == ["skipped"])

    def download_reports(self, run_id, directory):
        self.gh("run", "download", run_id, "--repo", self.repository,
                "--pattern", "parity-report-*", "--dir", str(directory))

    def latest_red(self, after, *, stamping=False):
        """Return the newest relevant failed audit after the stamp's source.

        Keep a red audit in force when newer green runs have yet to be stamped.
        The explicit dispatch marker is recorded before the parity jobs start.
        """
        latest = after
        searches = [(RUST_PATH, "schedule"), (RUST_PATH, "workflow_dispatch")]
        if stamping:
            searches.append((CI_PATH, "push"))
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
                    if not stamping and self.unrelated_to_parity(self.jobs(run)):
                        continue
                    latest = run_id
                    break
                jobs = self.jobs(run)
                if self.has_marker(jobs, "changes", FORCE_MARKER) or (stamping and (
                        self.has_marker(jobs, "verdict", FULL_MARKER) or all(
                            self.has_marker(jobs, f"parity ({shard})", FULL_SHARD_MARKER)
                            for shard in (1, 2)))):
                    latest = run_id
                    break
                if event == "workflow_dispatch":
                    # Earlier versions did not record dispatch inputs in job steps.
                    # If evidence was lost, conservatively retain a red dispatch.
                    recorded = any(job["name"] == "changes" and any(
                        step["name"] == FORCE_MARKER for step in job.get("steps", [])) for job in jobs)
                    if stamping or not recorded:
                        full = self.reported_full(run, jobs)
                        if full is True or (not recorded and full is None):
                            latest = run_id
                            break
                elif stamping and self.reported_full(run, jobs):
                    latest = run_id
                    break
        return latest if latest > after else 0

    def reported_full(self, run, jobs):
        """Check legacy or failed runs for full coverage in their shard reports."""
        from parity_ci import read_reports

        # No usable reports means the caller cannot certify that this was full.
        if not any(job["name"].rsplit(" / ", 1)[-1].startswith("parity (")
                   and any(step["name"] == "Parity shard" for step in job.get("steps", []))
                   for job in jobs):
            return None
        artifacts = list(self.pages(f"runs/{run['id']}/artifacts", "artifacts"))
        if sum(a["name"].startswith("parity-report-") and not a["expired"] for a in artifacts) < 2:
            return None
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            self.download_reports(str(run["id"]), directory)
            source = {"run_id": str(run["id"]), "head_sha": run["head_sha"], "event": run["event"],
                      "ref": "refs/heads/main"}
            reports = read_reports(directory, 2, ("both", "check"), source)
            first = reports["check", "1/2"][1].keys()
            second = reports["check", "2/2"][1].keys()
            return bool(first | second) and not first & second and all(
                reports["both", shard][1].keys() == reports["check", shard][1].keys()
                for shard in ("1/2", "2/2")
            )


def audit_snapshot(actions, path=MANIFEST):
    try:
        source = load_manifest(path)["source"]
        # With no stamps there is no audit watermark to invalidate.
        if source is None:
            return "0"
        return str(actions.latest_red(int(source["run_id"])))
    except (OSError, ValueError, TypeError, KeyError) as exc:
        print(f"WARNING: parity audit unavailable: {exc}", file=sys.stderr)
        return "unavailable"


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
        print(audit_snapshot(actions))
    else:
        require(matches(RUN, args.run_id), "invalid alert run id")
        print(failed_jobs(actions.jobs({"id": args.run_id})))


if __name__ == "__main__":
    main()
