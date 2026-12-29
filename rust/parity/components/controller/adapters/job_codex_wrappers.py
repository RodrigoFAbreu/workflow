#!/usr/bin/env python3
r"""The cases of the end of a Codex worker's job and of the landing of its commits in `job` (`c21g-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `jobcodex.run` does. An outcome is
   {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is
       "sh"               runs a script with /bin/sh in the scene; its output is the answer
       "prepare"          KEEP AS, ROOT, RUNTIME, JOB, BASE: makes the clone and keeps its block of the record
       "spawn"            KEEP AS, SCRIPT: the script prints the id of a process that it leaves behind, which is kept
       "gone"             whether that process ends within some seconds
       "show"             RUNTIME, JOB: the record on disk and its events
       "end_group"        RECORD, OPTIONS
       "settle_credentials"           RECORD, RUNTIME
       "settle_worker_dir"            RUNTIME, JOB, whether to keep the clone
       "clone"            RUNTIME, RECORD: both paths of the clone, and the record with the clone named
       "with_kept_clone"  RUNTIME, RECORD, EVIDENCE
       "refusal_evidence" BLOCK, CLONE
       "landing_evidence" EVIDENCE, RECORD, null or [whether it is refused, CLONE]
       "delete_ref"       ROOT, RUNTIME, JOB, OPTIONS
       "land"             ROOT, RUNTIME, RECORD, OPTIONS: the piece of a step after the worker's end; whether the job goes on
       "apply"            ROOT, RUNTIME, RECORD, OPTIONS
       "reconcile"        ROOT, RUNTIME, RECORD, OPTIONS
       "stops"            CALL, OPTIONS: see 2.
   A RECORD is an object, which "land", "apply", "reconcile" write to the runtime root first, or {"disk": [RUNTIME, JOB]}. In
   it, {"clone": NAME} is a kept block, and {"process": NAME} and {"pid": NAME} say which process one is. OPTIONS has the
   "faults" and "commands" of `codex_landing_wrappers.py`, and
       "breach"           what the launcher said of the run
       "scan"             [ENTRIES, whether all could be judged] in place of a look at the processes
       "clock"            scripts, one for each reading of the clock, each run before it
       "judged"           the fields that the judgement of the step gives; "judge_fails" is the text of its exception
   The clock starts at a fixed time and is one second later at each reading. The ids of processes show as `<NAME>`, and the
   digest of a clone's `.git` as <GUARD>.

2. "stops" makes the call "land" or "reconcile" and copies the folder `live` before each Git command and at each reading of
   the clock, so also between each record and its event. That is what a Controller leaves that is killed there. For each copy,
   it puts it back, reconciles a record that has not ended, and tells the point, how the record ended and what "look", a
   script, prints then. With "points" in OPTIONS, only these commands and readings count, and the end.

3. `job_codex_wrappers.py SCENE -- COMMAND [ARG ...]` is `codex_sandbox_wrappers.py` for these calls.
"""
import ast
import copy
import errno
import inspect
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import codex_landing_wrappers as landings
import codex_sandbox_wrappers as tester
import functional_run_wrappers as scenes
import job_record_wrappers as records
import review_run_wrappers as runs
from codex_sandbox_wrappers import path

FINISHED = {"status": "FINISHED", "transition_verified": True}


class Watch:
    """Runs the Git commands of one call with the faults of the case, and tells each point to `at`."""

    def __init__(self, options, at=lambda label: None):
        self.faults, self.asked, self.at = [[fault, 0] for fault in options.get("faults", [])], [], at
        self.scripts = iter(options.get("clock", []))

    def runner(self, real, ceiling, fetch):
        def run(argv, **given):
            words = iter(argv[1:])
            for word in words:
                if word in ("-C", "-c"):
                    next(words)
                elif not word.startswith("-"):
                    break
            self.at(f"git {word}")
            self.asked.append([str(ceiling), fetch, *argv])
            fault, command = {}, " ".join(argv)
            for entry in self.faults:
                matches = entry[0]["when"] in command
                entry[1] += matches
                if matches and entry[1] == entry[0].get("nth", 1):
                    fault = entry[0]
            if "before" in fault:
                scenes.shell(fault["before"])
            if fault.get("missing"):
                raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT), "git")
            if "exit" not in fault:
                return real(argv, **given)
            if fault.get("after"):
                real(argv, **given)
                scenes.shell(fault["after"])
            return subprocess.CompletedProcess(argv, fault["exit"], fault.get("stdout", "").encode(),
                                               fault.get("stderr", "").encode())
        return run

    def patches(self, job):
        landing, tree, now = job.codex_worker_landing, job.codex_worker_tree, job._now
        own, scrubbed = landing._runner, tree.scrubbed_runner

        def clock():
            self.at("clock")
            script = next(self.scripts, None)
            if script:
                scenes.shell(script)
            return now()

        return (mock.patch.object(landing, "_runner",
                                  lambda ceiling, *, fetch=False: self.runner(own(ceiling, fetch=fetch), ceiling, fetch)),
                mock.patch.object(tree, "scrubbed_runner", lambda ceiling, *, no_optional_locks=False: self.runner(
                    scrubbed(ceiling, no_optional_locks=no_optional_locks), ceiling, False)),
                mock.patch.object(job, "_now", clock))


def step_piece(job):
    """The statements of `_launch_job` that land the commits of the job and write how it went, as a function."""
    step = ast.parse(inspect.getsource(job._launch_job)).body[0]
    pieces = [node for node in ast.walk(step) if isinstance(node, ast.If) and isinstance(node.test, ast.Name)
              and node.test.id == "codex" and "_land_codex_worker" in ast.dump(node.body[0])]
    piece, = pieces
    names = ["managed_repo", "runtime", "job_id", "record", "result", "run_id"]
    function = ast.parse(f"def piece({', '.join(names)}):\n    return record, True").body[0]
    function.body[:0] = piece.body
    scope = {}
    exec(compile(ast.fix_missing_locations(ast.Module([function], [])), "step", "exec"), job.__dict__, scope)
    return scope["piece"]


class Scene:
    def __init__(self, job):
        self.job, self.clones, self.processes = job, {}, {}

    def filled(self, value):
        if isinstance(value, list):
            return [self.filled(item) for item in value]
        if not isinstance(value, dict):
            return value
        if value.keys() == {"clone"} and isinstance(value["clone"], str) and value["clone"] in self.clones:
            return copy.deepcopy(self.clones[value["clone"]])
        if value.keys() == {"process"}:
            return dict(self.processes[value["process"]])
        if value.keys() == {"pid"} and isinstance(value["pid"], str):
            return self.processes[value["pid"]]["pid"]
        return {key: self.filled(item) for key, item in value.items()}

    def record(self, value):
        if value.keys() == {"disk"}:
            runtime, job_id = value["disk"]
            return json.loads((path(runtime) / "jobs" / f"{job_id}.json").read_text("utf-8"))
        return self.filled(value)

    def shown(self, value):
        if isinstance(value, dict):
            hidden = {"guard": "<GUARD>", "current": "<CONTEXT>", "recorded": "<PROCESS>"}
            return {key: hidden[key] if key in hidden and isinstance(item, dict) else self.shown(item)
                    for key, item in value.items()}
        if isinstance(value, list):
            return [self.shown(item) for item in value]
        for name, process in self.processes.items():
            if type(value) is int and value == process["pid"]:
                return f"<{name}>"
            if type(value) is int and value == process["start_ticks"]:
                return f"<{name} ticks>"
            if isinstance(value, str):
                # Not in a time or a fraction.
                value = re.sub(rf"(?<!\d[-:.])\b{process['pid']}\b(?![-:.]\d)", f"<{name}>", value)
        return value

    # ------------------------------------------------------------- the calls

    def call(self, name, args):
        job = self.job
        if name == "sh":
            return scenes.shell(*args)
        if name == "prepare":
            key, root, runtime, job_id, base = args
            made = job.codex_worker_tree.prepare(
                SimpleNamespace(root=path(root)), job.codex_worker_sandbox.WorkerLayout(path(runtime), job_id), base,
                workflow_metadata=True)
            self.clones[key] = {"path": str(made.path), "branch": made.branch, "base": made.base, "guard": made.guard}
            return None
        if name == "spawn":
            key, script = args
            self.processes[key] = job.worker.capture_worker_process(int(scenes.shell(script))).to_dict()
            return None
        if name == "gone":
            return self.gone(self.processes[args[0]]["pid"])
        if name == "show":
            runtime, job_id = args
            log = path(runtime) / "jobs" / job_id / "events.jsonl"
            events = [json.loads(line) for line in log.read_text("utf-8").splitlines()] if log.exists() else []
            return {"record": self.record({"disk": args}), "events": events}
        if name == "end_group":
            record, options = args
            with self.looks(options):
                return job._end_review_group(self.record(record), Path("/managed"))
        if name == "settle_credentials":
            return job._settle_codex_credentials(self.record(args[0]), path(args[1]))
        if name == "settle_worker_dir":
            return job._settle_codex_worker_dir(path(args[0]), args[1], keep_tree=args[2])
        if name == "clone":
            runtime, record = path(args[0]), self.record(args[1])
            named = job._name_kept_clone(record, runtime)
            return {"path": job._codex_clone_path(record, runtime), "standing": job._standing_clone_path(record, runtime),
                    "named": named is not record, "evidence": named.get("reconciliation_evidence")}
        if name == "with_kept_clone":
            return job._with_kept_clone(args[2], self.record(args[1]), path(args[0]))
        if name == "refusal_evidence":
            return job._landing_refusal_evidence(*args)
        if name == "landing_evidence":
            evidence, record, found = args
            found = found and job.codex_worker_landing.Recovery({}, None, found[0], False, False, found[1], "")
            return job._with_landing_evidence(evidence, record, found)
        if name == "stops":
            return self.stops(*args)
        return self.act(name, args, None)

    def gone(self, pid):
        end = time.monotonic() + 10
        while time.monotonic() < end:
            try:
                if Path(f"/proc/{pid}/stat").read_text("utf-8").rpartition(")")[2].split()[0] in "ZX":
                    return True
            except (FileNotFoundError, ProcessLookupError):
                return True
            time.sleep(0.02)
        return False

    def looks(self, options):
        """What the job knows about processes; without a "scan" it looks at them."""
        found = {"_unverifiable_guidance": lambda job_id, assessment, root: f"<GUIDANCE for {assessment.row}>"}
        if "scan" in options:
            found["_scan_record_owned"] = lambda record: tuple(copy.deepcopy(options["scan"]))
        return mock.patch.multiple(self.job, **found)

    def act(self, name, args, at):
        """The calls that run Git."""
        job, (*args, options) = self.job, args
        watch = Watch(options, at) if at else Watch(options)
        root, runtime = SimpleNamespace(root=path(args[0])), path(args[1])
        patches = watch.patches(job)
        if name != "delete_ref":
            record = self.record(args[2])
            if args[2].keys() != {"disk"}:
                job.runtime.write_json(runtime, f"jobs/{record['job_id']}.json", record)
        with patches[0], patches[1], patches[2]:
            if name == "delete_ref":
                answer = job._delete_landing_ref(root, runtime, args[2])
            elif name == "land":
                ended = []
                result = SimpleNamespace(subtype="sandbox_breach" if options.get("breach") else None)
                with mock.patch.object(job, "_run_job_ended", lambda run_id, *rest: ended.append(rest)):
                    done = step_piece(job)(root, runtime, record["job_id"], record, result, None)
                goes_on = isinstance(done, tuple)
                assert ended == ([] if goes_on else [(record["job_id"], "FAILED", done)])
                answer = {"goes_on": goes_on, "landing": (done[0] if goes_on else done)["codex_worker"]["landing"]}
            elif name == "apply":
                record, found = job._apply_codex_landing(record, managed_repo=root, runtime_root=runtime)
                answer = {"refused": found.refused, "clone": found.clone, "landing": record["codex_worker"]["landing"]}
            elif name == "reconcile":
                answer = self.reconcile(root, runtime, record, options)
            else:
                raise SystemExit(f"no call {name}")
        return {"answer": answer, "commands": watch.asked} if options.get("commands") else answer

    def reconcile(self, root, runtime, record, options):
        def judge(record, **given):
            if "judge_fails" in options:
                raise RuntimeError(options["judge_fails"])
            return options.get("judged", FINISHED)

        with self.looks({"scan": [[], True], **options}), mock.patch.multiple(
                self.job, _protocol_resolution=judge, _branch_invariant_violation=lambda *given: None):
            done = self.job._reconcile_codex_worker({**record, "protocol": {}}, managed_repo=root, runtime_root=runtime)
        return {"status": done["status"], "evidence": done.get("reconciliation_evidence"),
                "landing": done["codex_worker"].get("landing")}

    def stops(self, call, options):
        points, live, copies = [], path(options["live"]), path(options["live"]).parent / "copies"

        def at(label):
            if label not in (*options.get("points", [label]), "the end"):
                return
            scenes.shell(f"mkdir -p '{copies}' && cp -a '{live}' '{copies}/{len(points)}'")
            points.append(label)

        name, *args = call
        try:
            self.act(name, args, at)
        except Exception as exc:
            at(f"{type(exc).__name__}")
        at("the end")
        lines = []
        for number, label in enumerate(points):
            scenes.shell(f"rm -rf '{live}' && mv '{copies}/{number}' '{live}'")
            root, runtime = args[:2]
            record = self.record({"disk": [runtime, options["job"]]})
            before = record["status"], (record["codex_worker"].get("landing") or {}).get("outcome")
            if record["status"] in ("LAUNCHED", "COMPLETED"):
                try:
                    self.act("reconcile", [root, runtime, {"disk": [runtime, options["job"]]}, options.get("after", {})], None)
                except Exception as exc:
                    lines.append(f"{type(exc).__name__}: {exc}")
                record = self.record({"disk": [runtime, options["job"]]})
            block, evidence = record["codex_worker"].get("landing") or {}, record.get("reconciliation_evidence") or {}
            facts = [block.get(key) for key in ("outcome", "cause", "moved", "clone_kept", "ref_left")]
            lines.append(f"{label} {json.dumps(before)} -> {json.dumps([record['status'], *facts, evidence.get('code')])} "
                         f"{scenes.shell(options['look'])}")
        return "\n".join(lines)


def run(requests):
    from controller import job

    records._patched([])
    scene, out = Scene(job), []
    for name, *args in requests:
        try:
            answer = {"ok": scene.call(name, args)}
        except Exception as exc:
            answer = runs.failure(exc)
        out.append(scenes.clean(scene.shown(answer)))
    return out


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(tester.main, sys.argv[1:], landings.without_stderr)
