"""Read-only GitHub queries: what a run compares live, and whether a full live run was green.

    actions_runs.py plan [--force-full] [--bytecode-proof]
                                  rust.yml's `changes`: the inputs of live_plan.py, as job outputs
    actions_runs.py release --target SHA --tip SHA
                                  build-and-publish.yml: refuses a release without its full live run
    actions_runs.py failed-jobs --run-id ID     the text of rust-parity-alert.yml
"""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
from datetime import datetime, timedelta, timezone
from pathlib import Path
from urllib.parse import urlencode

import components
import live_plan
from recordings import MAIN_EVENTS, RUN, SHA, matches, require, validate_source

RUST_PATH = ".github/workflows/rust.yml"
CI_PATH = ".github/workflows/ci.yml"
FORCE_MARKER = "Record explicit full parity request"
PLAN_MARKER = "Record planned full parity run"
FULL_MARKER = "Record verified full parity coverage"
FULL_SHARD_MARKER = "Record full parity shard selection"
PROOF_MARKER = "Record verified bytecode comparison"
REQUIRE_STEP = "Require every job"
COVERAGE_STEP = "Verify parity coverage and proof"
STAMP_STEP = "Validate recording stamps"
#: The job that validates the stamps, and the one that did before the checks were split.
STAMP_JOBS = {"python-checks", "checks"}
#: Every way in which main runs rust.yml.
MAIN_SEARCHES = ((RUST_PATH, "schedule"), (RUST_PATH, "workflow_dispatch"),
                 (CI_PATH, "push"), (CI_PATH, "workflow_dispatch"))
#: How old the newest green full live run may be. The daily run can start hours late.
AUDIT_HOURS = 36
HOW_TO_START = "gh workflow run rust.yml --ref main -f force_full=true"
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

    def repo_api(self, path, **params):
        query = "?" + urlencode(params) if params else ""
        return json.loads(self.gh("api", f"repos/{self.repository}/{path}{query}"))

    def api(self, path, **params):
        return self.repo_api(f"actions/{path}", **params)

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
        """The jobs of the run's latest attempt, with those that it took over from an earlier one."""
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
                and [result for name in STAMP_JOBS for result in cls.step_results(jobs, name, STAMP_STEP)]
                == ["success"]
                and cls.step_results(jobs, "verdict", REQUIRE_STEP) == ["failure"]
                and cls.step_results(jobs, "verdict", COVERAGE_STEP) == ["skipped"])

    @staticmethod
    def rust_jobs(run, jobs):
        """The jobs of rust.yml. ci.yml calls it from its job `rust`; its other jobs reuse step names."""
        return [job for job in jobs if job["name"].startswith("rust / ")] if run["path"] == CI_PATH else jobs

    @classmethod
    def verified(cls, jobs, *steps):
        """Whether the one verdict job is green, with each of these steps."""
        return ([job.get("conclusion") for job in jobs if _own_name(job) == "verdict"] == ["success"]
                and all(cls.step_results(jobs, "verdict", step) == ["success"] for step in (REQUIRE_STEP, *steps)))

    @classmethod
    def full_result(cls, run, jobs, component=None):
        """What a run says as a full live run, of one component or of all: "green", "red", or None.

        None: it was not a full live run, or it failed for a reason that its jobs prove to be
        unrelated to parity. Green needs the verdict and every shard. Anything unclear in a run
        that was meant to be full is red. The jobs are those of the run's latest attempt."""
        jobs = cls.rust_jobs(run, jobs)
        shards = [job for job in jobs if _own_name(job).startswith("parity (")
                  and (component is None or not foreign_shard(_own_name(job), component))]
        marked = [any(step["name"] == FULL_SHARD_MARKER and step.get("conclusion") == "success"
                      for step in job.get("steps", [])) for job in shards]
        passed = [job.get("conclusion") == "success" for job in shards]
        # The verdict checked every component's shards; its own marker says that all of them ran in full.
        if cls.verified(jobs, COVERAGE_STEP, *([FULL_MARKER] if component is None else [])):
            if not shards:
                return None  # the component did not exist yet
            if all(marked) and all(passed):
                return "green"
        meant = (run["event"] == "schedule" or cls.has_marker(jobs, "changes", FORCE_MARKER)
                 or cls.has_marker(jobs, "changes", PLAN_MARKER)
                 or bool(shards) and (all(marked) or any(marked) and not all(passed)))
        if not meant:
            return None
        if (component is not None and run["event"] != "workflow_dispatch"
                and cls.unrelated_to_parity(jobs, component)):
            return None
        return "red"

    def recent_main_runs(self, since):
        """The runs of rust.yml on main that were created since then, the newest first."""
        found = []
        for path, event in MAIN_SEARCHES:
            for run in self.pages(f"workflows/{path.rsplit('/', 1)[-1]}/runs", "workflow_runs", event=event,
                                  branch="main", created=f">={since:%Y-%m-%dT%H:%M:%SZ}"):
                require(run["event"] == event, "invalid Actions run")
                if self.main_rust_run(run) and created(run) >= since:
                    found.append(run)
        return sorted(found, key=lambda run: (created(run), int(run["id"])), reverse=True)

    def full_run_states(self, found, now):
        """{component: live_plan state}: the newest full live run of the last AUDIT_HOURS decides.

        A run that is in its first attempt says nothing yet. One that is being run again had a
        result, which must not vanish meanwhile: it counts as red until it is green, also before its
        `changes` job says again whether everything runs live."""
        states = {}
        for run in self.recent_main_runs(now - timedelta(hours=AUDIT_HOURS)):
            if len(states) == len(found):
                break
            finished = run["status"] == "completed"
            if not finished and run["run_attempt"] == 1:
                continue
            jobs = self.jobs(run)
            unplanned = run["run_attempt"] > 1 and not any(
                _own_name(job) == "changes" and job["conclusion"] == "success"
                for job in self.rust_jobs(run, jobs))
            for name, component in found.items():
                if name not in states and (result := "red" if unplanned
                                           else self.full_result(run, jobs, component)):
                    states[name] = (live_plan.GREEN if result == "green" and finished
                                    else f"{live_plan.RED}{run['id']}")
        return {name: states.get(name, live_plan.STALE) for name in found}

    def green_base(self, head):
        """The nearest ancestor of `head` on main whose CI push run ended green and complete, or "".

        A commit whose run is red, cancelled, unfinished, missing or unreadable is passed over, so
        that its changes count as changes since the base."""
        commits = {commit["sha"]: commit for commit in self.repo_api("commits", sha=head, per_page=100)}
        require(head in commits, "the pushed commit is not in the answer")
        newest = {}
        for run in self.api(f"workflows/{CI_PATH.rsplit('/', 1)[-1]}/runs", event="push", branch="main",
                            per_page=100)["workflow_runs"]:
            other = newest.setdefault(run["head_sha"], run)
            if int(run["id"]) > int(other["id"]):
                newest[run["head_sha"]] = run
        sha = head
        while sha in commits and commits[sha]["parents"]:
            sha = commits[sha]["parents"][0]["sha"]
            run = newest.get(sha)
            if (run and run["event"] == "push" and run["status"] == "completed"
                    and run["conclusion"] == "success" and self.main_rust_run(run)
                    and self.verified(self.rust_jobs(run, self.jobs(run)), COVERAGE_STEP)):
                require(matches(SHA, sha), "invalid commit id")
                return sha
        return ""

    def will_publish(self, version):
        """Whether main publishes this version once its run is green: it has no published release yet.
        The same question as `release.py next-release`; no clear answer means yes."""
        try:
            return self.repo_api(f"releases/tags/v{version}")["draft"] is not False
        except (OSError, ValueError, TypeError, KeyError):
            return True

    def download_reports(self, run_id, directory):
        self.gh("run", "download", run_id, "--repo", self.repository,
                "--pattern", "parity-report-*", "--dir", str(directory))

    def latest_red(self, after, component=components.workflow()):
        """The newest failed full run on main after the source of new stamps, or 0. Strict: every
        red scheduled run counts, whatever failed in it."""
        latest = after
        for path, event in MAIN_SEARCHES:
            for run in self.pages(f"workflows/{path.rsplit('/', 1)[-1]}/runs", "workflow_runs",
                                  event=event, branch="main", status="completed"):
                run_id = int(run["id"])
                if run_id <= latest:
                    break
                require(run["event"] == event and run["status"] == "completed"
                        and run["conclusion"], "invalid completed Actions run")
                if run["conclusion"] == "success" or not self.main_rust_run(run):
                    continue
                if event != "schedule":
                    jobs = self.jobs(run)
                    # An old run without the step that records a forced dispatch stays red when in doubt.
                    legacy = event == "workflow_dispatch" and not any(
                        step["name"] == FORCE_MARKER for job in jobs for step in job.get("steps", []))
                    if not (any(self.has_marker(jobs, "changes", marker) for marker in (FORCE_MARKER, PLAN_MARKER))
                            or self.has_marker(jobs, "verdict", FULL_MARKER)
                            or all(self.has_marker(jobs, component.job(shard), FULL_SHARD_MARKER)
                                   for shard in component.indexes)
                            or (full := self.reported_full(run, jobs, component)) or legacy and full is None):
                        continue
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


def created(run):
    return datetime.fromisoformat(run["created_at"].replace("Z", "+00:00"))


UNREADABLE = (OSError, ValueError, TypeError, KeyError)


def audit(actions, found, now=None):
    """{component: the state of main's full live runs}, for `live_plan.decide`."""
    try:
        return actions.full_run_states(found, now or datetime.now(timezone.utc))
    except UNREADABLE as exc:
        print(f"WARNING: parity audit unavailable: {exc}", file=sys.stderr)
        return dict.fromkeys(found, "unavailable")


def audit_text(states):
    """What someone who reads the run must know when the audit sends every case live, or ""."""
    names = {}
    for name, state in states.items():
        if state.startswith(live_plan.RED):
            run = state.removeprefix(live_plan.RED)
            names.setdefault(f"the newest full live run on main, {run}, is not green", []).append(name)
        elif state == live_plan.STALE:
            names.setdefault(f"main has no green full live run of the last {AUDIT_HOURS} hours", []).append(name)
        elif state != live_plan.GREEN:
            names.setdefault("the runs of main could not be read", []).append(name)
    if not names:
        return ""
    return ("; ".join(f"{', '.join(who)}: {why}" for why, who in names.items())
            + ". So every case runs live here. A green full live run on main ends this. It starts every day; "
              f"anyone with write access starts one at once with `{HOW_TO_START}`.")


def plan(actions, found, env, root, *, forced):
    """The inputs of `live_plan.decide` that need the network, as {job output: text}."""
    event, main = env.get("GITHUB_EVENT_NAME", ""), env.get("GITHUB_REF") == "refs/heads/main"
    states, base, release = audit(actions, found), "", False
    if main and event in ("push", "workflow_dispatch"):
        try:
            version = json.loads((root / "manifest.json").read_text("utf-8"))["workflow_version"]
            require(matches(re.compile(r"[0-9]+\.[0-9]+\.[0-9]+"), version), "malformed workflow_version")
            release = actions.will_publish(version)
        except UNREADABLE as exc:
            print(f"WARNING: manifest.json names no version: {exc}", file=sys.stderr)
            release = True
    # A push that is run again as a whole takes no base: its first attempt may have run everything
    # live and found something, which a smaller attempt would hide.
    if event == "push" and main and env.get("GITHUB_RUN_ATTEMPT", "1") == "1":
        try:
            base = actions.green_base(env["GITHUB_SHA"])
        except UNREADABLE as exc:
            print(f"WARNING: the last green commit of main is unknown: {exc}", file=sys.stderr)
    full = all(live_plan.decide(event, forced=forced, release=release, audit=state, base=base)[0]
               == live_plan.EVERYTHING for state in states.values())
    return {"audit": json.dumps(states, separators=(",", ":")), "base": base,
            "release": str(release).lower(), "full": str(full).lower()}


def holds_program(repo, commit):
    """Whether the files of a release hold a compiled program: any file with a NUL byte counts."""
    listed = subprocess.run(["git", "-C", str(repo), "ls-tree", "-r", "-z", commit, "--",
                             "manifest.json", "payload", "fixtures", "templates"],
                            capture_output=True, check=True, timeout=60).stdout
    blobs = [entry.split(b"\t")[0].split()[2] for entry in listed.split(b"\0") if entry]
    require(bool(blobs), f"{commit} holds no release files")
    content = subprocess.run(["git", "-C", str(repo), "cat-file", "--batch"], input=b"\n".join(blobs) + b"\n",
                             capture_output=True, check=True, timeout=120).stdout
    return b"\0" in content


def release_gate(actions, repo, target, tip, current_run=None):
    """The id of the green full live run that allows the release of `target`; ValueError without one.

    A release that holds a compiled program needs it on exactly the released tree. For any other,
    the tree of `tip`, the commit whose tests allow the publication, is as good, as before."""
    def tree(commit):
        return subprocess.run(["git", "-C", str(repo), "rev-parse", "--verify", commit + "^{tree}"],
                              capture_output=True, check=True, text=True, timeout=60).stdout.strip()

    for commit in (target, tip):
        require(matches(SHA, commit), f"not a commit id: {commit!r}")
    program = holds_program(repo, target)
    allowed = [target] + ([tip] if tip != target and (not program or tree(tip) == tree(target)) else [])
    for commit in allowed:
        runs = [run for path, event in MAIN_SEARCHES
                for run in actions.pages(f"workflows/{path.rsplit('/', 1)[-1]}/runs", "workflow_runs",
                                         event=event, branch="main", head_sha=commit)
                if run["head_sha"] == commit and actions.main_rust_run(run)]
        for run in sorted(runs, key=lambda run: int(run["id"]), reverse=True):
            # The run that publishes is not finished, but its comparison is.
            finished = run["status"] == "completed" or str(run["id"]) == current_run
            if not finished and run["run_attempt"] == 1:
                continue
            result = actions.full_result(run, actions.jobs(run))
            if result == "green" and finished:
                kind = "holds a compiled program" if program else "holds no compiled program"
                print(f"release of {target} ({kind}): full live run {run['id']} of {commit} is green")
                return int(run["id"])
            if result:
                print(f"full live run {run['id']} of {commit} is not green")
                break
    again = (f"Start one with `{HOW_TO_START}`" if target == tip else
             f"main has moved since: run the CI run of {target} again (`gh run rerun`), which compares everything")
    raise ValueError(f"no green full live run on {' or '.join(allowed)}. {again}. When it is green, publish with "
                     "`gh workflow run build-and-publish.yml --ref main`")


def failed_jobs(jobs):
    failed = sorted(job["name"] for job in jobs
                    if job["conclusion"] not in {"success", "skipped", "neutral"})
    parity_failed = any(name.rsplit(" / ", 1)[-1].startswith("parity (") for name in failed)
    kind = "Parity failed" if parity_failed else "Failure outside the parity shards"
    names = ", ".join(" ".join(name.splitlines()) for name in failed)
    return f"{kind}. Failed jobs: {names or 'unavailable'}."


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repository", default=os.environ.get("GITHUB_REPOSITORY", ""))
    sub = parser.add_subparsers(dest="command", required=True)
    planned = sub.add_parser("plan")
    planned.add_argument("--force-full", action="store_true")
    planned.add_argument("--bytecode-proof", action="store_true")
    release = sub.add_parser("release")
    release.add_argument("--target", required=True)
    release.add_argument("--tip", required=True)
    sub.add_parser("failed-jobs").add_argument("--run-id", required=True)
    args = parser.parse_args()
    actions = Actions(args.repository)
    if args.command == "plan":
        outputs = plan(actions, components.discover(), os.environ, components.REPO,
                       forced=args.force_full or args.bytecode_proof)
        for name, value in outputs.items():
            print(f"{name}={value}")
        if text := audit_text(json.loads(outputs["audit"])):
            print(f"::warning title=Everything runs live::{text}")
        if os.getenv("GITHUB_OUTPUT"):
            with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
                stream.writelines(f"{name}={value}\n" for name, value in outputs.items())
    elif args.command == "release":
        try:
            run = release_gate(actions, components.REPO, args.target, args.tip, os.getenv("GITHUB_RUN_ID"))
        except (*UNREADABLE, subprocess.SubprocessError) as exc:
            print(f"::error::{exc}")
            return 1
        print(f"::notice::the full live comparison of this release is run {run}")
    else:
        require(matches(RUN, args.run_id), "invalid alert run id")
        print(failed_jobs(actions.jobs({"id": args.run_id})))
    return 0


if __name__ == "__main__":
    sys.exit(main())
