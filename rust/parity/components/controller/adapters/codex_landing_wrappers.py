#!/usr/bin/env python3
r"""The cases of the landing and of the record of a Codex worker (`c19b-*`).

1. `run_landing([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `codex_worker_landing.run`
   does. An outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is
       "constants"
       "sh"               runs a script with /bin/sh in the scene; its output is the answer
       "environment"      what a program that a runner starts has, for a ceiling and whether it is the fetch
       "prepare"          KEEP AS, ROOT, RUNTIME, JOB, BASE and the setting `workflow_metadata`: makes the clone
       "land"             ROOT, KEPT, RUNTIME, JOB, OPTIONS: the final block of the record and the tips that were announced.
                          In OPTIONS, "breach" and "clone_kept" are true or false, "work_item" is the one of an implementer,
                          "self_review" takes that profile, "branch" replaces the clone's, "intent_fails" is the text of an
                          exception of the callback
       "recover"          ROOT, RECORD, OPTIONS
       "unfinished_work"  CLONE, RUNTIME, JOB, OPTIONS
   With "commands" in OPTIONS, the answer has each Git command, after its ceiling and whether it is the fetch. "faults" is a
   list of
       {"when": TEXT, "nth": N, "before": SCRIPT, "missing": true, "exit": N, "stdout": TEXT, "stderr": TEXT, "after": SCRIPT}
   for the Nth command that has TEXT: the script that runs before it, then that it does not start, or how it ends in place
   of running, or after it ran and then the second script did.

2. `run_job` is the same for the Rust op `codex_worker_job.run`: "limit_fact" takes the readings, "stream_texts" and "usage"
   an object with "stdout", "stderr", "duration_ms", "diagnosis" and "model".

3. `codex_landing_wrappers.py SCENE -- COMMAND [ARG ...]` is `codex_sandbox_wrappers.py` for these calls. SCENE has the op too.
   What Git printed shows as <STDERR>, but not a text of the case, which starts with "kept".
"""
import errno
import os
import re
import subprocess
import sys
from types import SimpleNamespace
from unittest import mock

import codex_sandbox_wrappers as tester
import functional_run_wrappers as scenes
import review_run_wrappers as runs
from codex_sandbox_wrappers import path

CONSTANTS = ("CAUSES", "MAX_LANDED_COMMITS", "MAX_STATE_BYTES", "STATE_PATH", "SURFACE_DIRECTORIES", "SURFACE_FILES")


# ------------------------------------------------------------------ the wrapper

def watched(landing, options, asked):
    """`landing._runner` with the faults of the case; `asked` gets the commands."""
    real, faults = landing._runner, [[fault, 0] for fault in options.get("faults", [])]

    def runner(ceiling, *, fetch=False):
        own = real(ceiling, fetch=fetch)

        def run(argv):
            asked.append([str(ceiling), fetch, *argv])
            fault, command = {}, " ".join(argv)
            for entry in faults:
                matches = entry[0]["when"] in command
                entry[1] += matches
                if matches and entry[1] == entry[0].get("nth", 1):
                    fault = entry[0]
            if "before" in fault:
                scenes.shell(fault["before"])
            if fault.get("missing"):
                raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT), "git")
            if "exit" not in fault:
                return own(argv)
            if fault.get("after"):
                own(argv)
                scenes.shell(fault["after"])
            return subprocess.CompletedProcess(argv, fault["exit"], fault.get("stdout", "").encode(),
                                               fault.get("stderr", "").encode())
        return run
    return mock.patch.object(landing, "_runner", runner)


def land(landing, root, prepared, runtime, job, options):
    intents = []

    def on_intent(tip):
        intents.append(tip)
        if "intent_fails" in options:
            raise RuntimeError(options["intent_fails"])

    prepared = SimpleNamespace(**{**vars(prepared), **({"branch": options["branch"]} if "branch" in options else {})})
    policy = {}
    if "work_item" in options:
        policy = {"surface": landing.LandingSurface.IMPLEMENTER, "work_item_id": options["work_item"],
                  "state_profile": landing.SELF_REVIEW if options.get("self_review") else landing.CHECKPOINT}
    done = landing.land(SimpleNamespace(root=path(root)), prepared, path(runtime), job,
                        worker_breach=options.get("breach", False), on_intent=on_intent, **policy)
    return {"landing": done.to_block(clone_kept=options.get("clone_kept", False)), "intents": intents}


def landing_call(name, args, kept):
    from controller import codex_worker_landing as landing, codex_worker_sandbox as ws, codex_worker_tree as tree

    if name == "sh":
        return scenes.shell(*args)
    if name == "constants":
        profiles = {key: getattr(landing, key) for key in ("CHECKPOINT", "SELF_REVIEW")}
        return {**{key: getattr(landing, key) for key in CONSTANTS},
                **{key: {"name": value.name, "fields": sorted(value.fields)} for key, value in profiles.items()}}
    if name == "environment":
        done = landing._runner(path(args[0]), fetch=args[1])(["/usr/bin/env"])
        return sorted(done.stdout.decode("utf-8", "replace").splitlines())
    if name == "prepare":
        key, root, runtime, job, base, metadata = args
        kept[key] = tree.prepare(SimpleNamespace(root=path(root)), ws.WorkerLayout(path(runtime), job), base,
                                 workflow_metadata=metadata)
        return None
    *args, options = args
    asked = []
    with watched(landing, options, asked):
        if name == "land":
            root, key, *rest = args
            answer = land(landing, root, kept[key], *rest, options)
        elif name == "recover":
            answer = dict(vars(landing.recover(SimpleNamespace(root=path(args[0])), args[1])))
        elif name == "unfinished_work":
            answer = {"found": landing.unfinished_work(path(args[0]), path(args[1]), args[2])}
        else:
            raise SystemExit(f"no call {name}")
    return {**answer, **({"commands": asked} if options.get("commands") else {})}


def job_call(name, args, kept):
    from controller import codex_worker_job as job

    given, = args
    if name == "limit_fact":
        return job.limit_fact(given)
    result = SimpleNamespace(stdout=given["stdout"], stderr=given["stderr"], duration_ms=given["duration_ms"],
                             stream_diagnosis=given["diagnosis"])
    if name == "stream_texts":
        return job.stream_texts(result)
    if name == "usage":
        return job.usage_builder(result, SimpleNamespace(model=given["model"]))().to_dict()
    raise SystemExit(f"no call {name}")


def run(call, requests):
    out, kept = [], {}
    for name, *args in requests:
        try:
            answer = {"ok": call(name, args, kept)}
        except Exception as exc:
            answer = runs.failure(exc)
        out.append(scenes.clean(answer))
    return out


def run_landing(requests):
    return run(landing_call, requests)


def run_job(requests):
    return run(job_call, requests)


# -------------------------------------------------------------------- the scene

#: What Git printed, and its status, in the messages that have them.
PRINTED = re.compile(r"(?:\(exit -?\d+\): (?!kept|\)|$)|(file of the managed repository: )(?!kept))(.+?)"
                     r"(?=\) with the branch at |\) and the |$)", re.DOTALL)


def without_stderr(value):
    if isinstance(value, dict):
        return {key: without_stderr(item) for key, item in value.items()}
    if isinstance(value, list):
        return [without_stderr(item) for item in value]
    return PRINTED.sub(lambda found: (found[1] or "(exit <N>): ") + "<STDERR>", value) if isinstance(value, str) else value


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(tester.main, sys.argv[1:], without_stderr)
