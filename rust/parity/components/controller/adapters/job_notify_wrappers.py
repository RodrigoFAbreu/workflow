#!/usr/bin/env python3
"""The cases of the notifications of `job` (`c21d-*`).

1. `call(NAME, GIVEN)` is the Python side of the Rust op `jobnotify.call`; GIVEN is one object:
    derive     records, new: the events of each job record; "new" is the work item of a first plan
    merged     records: the `pr_merged` event of each binding record
    notes      blocks: the sentence about the sub-agents of each review block
    pending    logs, now: how long the checks are pending by each log
    gates      gates [{the fields of a gate, record, events, waited, spent, state_revision, pending_seconds}]
    bindings   runtime_root, key, records: the binding events of each record
    scene      root, runtime_root, steps, and optionally
                events     the setting `notifications.events`
                off        true: the setting `notifications.enabled` is false
                keyless    true: the notifier has no API key
                without    true: no notifier is installed
                cwd        the directory of the process
                script     the answers of the server, in order; 200 after the last. "hold": the server
                           has the event and never answers
   In place of a result that is an exception there is its class. Keys are those of the repository `repo`.

   A step is {"do": NAME, ...}; NAME is a key of STEPS, or "end": the process ends without a flush,
   with "sending" once the server holds a request. After every other step the notifier is flushed, unless
   the step has "later". The sender starts to send at the flush, so the lines of the caller always come
   first in a log. "run_finished" without "exit_code" is a run that a Ctrl-C ended; with "interrupted" the
   Ctrl-C comes while the run waits for the outcomes of its notices.
   The result has the requests of each step: key and body. The clocks are fixed.

2. `job_notify_wrappers.py SCENE -- COMMAND [ARG ...]` runs a scene of `job_record_wrappers.py` with
   more actions, for the files that lie below the runtime root by the name of a run or of `repo`:
    {"outcomes": RUN, "lines": [LINE, ...]}       the outcome log of a run; a LINE is a value or a text
    {"binding": WORK_ITEM, "value": RECORD}       a live binding record
    {"binding_log": WORK_ITEM, "lines": [LINE, ...]}
"""
import hashlib
import json
import os
import sys
import threading
import types
from pathlib import Path

import job_record_wrappers as records

REPOSITORY = "repo"


# ------------------------------------------------------------------ the wrapper

def _each(items, function):
    out = []
    for item in items:
        try:
            out.append(function(item))
        except Exception as exc:  # noqa: BLE001 -- its class is the result
            out.append({"raised": type(exc).__name__})
    return out


def _event(event):
    if event is None:
        return None
    return {"type": event.event_type, "ident": event.ident, "title": event.title, "work_item": event.work_item,
            "message": event.message, "link": event.link, "supersedes": event.supersedes,
            "key": event.key(REPOSITORY)}


def _gate(stated):
    from controller import milestone_branch

    return milestone_branch.Gate(
        code=stated["code"], work_item_id=stated.get("work_item_id"), branch=None, message=stated["message"],
        exits=tuple(stated.get("exits") or ()), waitable=stated.get("waitable", False))


def _of_gate(stated):
    from controller import job

    return _event(job.derive_branch_gate_event(
        _gate(stated), stated.get("record"), waited=stated.get("waited", False), spent=stated.get("spent", False),
        events=stated.get("events"), state_revision=stated.get("state_revision"),
        pending_seconds=stated.get("pending_seconds")))


def call(name, given):
    from controller import job

    if name == "derive":
        return _each(given["records"], lambda record: [
            _event(event) for event in job.derive_job_event(record, new_work_item_id=given.get("new"))])
    if name == "merged":
        return _each(given["records"], lambda record: _event(job.derive_pr_merged(record)))
    if name == "notes":
        return _each(given["blocks"], job.review_subagent_note)
    if name == "pending":
        return [job._pending_seconds(log, given.get("now")) for log in given["logs"]]
    if name == "gates":
        return _each(given["gates"], _of_gate)
    if name == "bindings":
        return _each(given["records"], lambda record: records._told(job._binding_events(
            Path(given["runtime_root"]), given["key"], record)))
    if name == "scene":
        return _Scene(given).run()
    raise ValueError(name)


class _Answer:
    def __init__(self, status):
        self.status = status

    def __enter__(self):
        return self

    def __exit__(self, *_):
        return False

    def read(self):
        return b""


class _Scene:
    def __init__(self, given):
        self.given, self.script, self.requests = given, list(given.get("script") or ()), []
        self.root, self.runtime = Path(given["root"]), Path(given["runtime_root"])
        self.repo = types.SimpleNamespace(root=self.root)
        self.open, self.held = threading.Event(), threading.Event()

    def answer(self, request, timeout):
        from urllib.error import HTTPError

        self.open.wait()
        headers = {name.lower(): value for name, value in request.header_items()}
        self.requests.append({"key": headers["idempotency-key"], "body": request.data.decode("utf-8")})
        status = self.script.pop(0) if self.script else 200
        if status == "hold":
            self.held.set()
            threading.Event().wait()
        if 200 <= status < 300:
            return _Answer(status)
        raise HTTPError(request.full_url, status, "", {}, None)

    def run(self):
        from controller import notify

        if self.given.get("cwd") is not None:
            os.chdir(self.given["cwd"])
        if not self.given.get("without"):
            notify.install(
                notify.NotifierConfig(enabled=not self.given.get("off"), attempts=1, events=self.given.get("events")),
                runtime_root=self.runtime, credentials=notify.Credentials(
                    url="http://hub.invalid:1", url_source="made up", key_source="made up",
                    key=None if self.given.get("keyless") else "made-up-key"),
                opener=self.answer, sleeper=lambda seconds: None, monotonic=lambda: 1000.0,
                clock=lambda: "2026-10-12T00:00:00Z")
        out = []
        for step in self.given["steps"]:
            name = step["do"]
            if name == "end":
                if step.get("sending"):
                    self.open.set()
                    self.held.wait()
            else:
                STEPS[name](self, step)
                if not step.get("interrupted") and not step.get("later"):
                    self.open.set()
                    notify.flush()
                    self.open.clear()
            out.append([name, *self.requests])
            self.requests = []
            if name == "end":
                break
        return out

    def note_run(self, step):
        from controller import notify

        notify.note_run_opened(step["run_id"])

    def job_record(self, step):
        from controller import job

        job._notify_job_record(step["record"], step.get("run_id"))

    def branch_gate(self, step):
        from controller import job

        job._notify_branch_gate(self.repo, self.runtime, _gate(step["gate"]), run_id=step.get("run_id"),
                                wait_seconds=step.get("wait_seconds", 0), now=step.get("now"))

    def merge_events(self, step):
        from controller import job

        job._notify_merge_events(self.repo, self.runtime, step["since"], step["events"], step.get("run_id"))

    def recover_merges(self, step):
        from controller import job

        job._recover_merge_notices(self.repo, self.runtime, step.get("run_id"))

    def release_published(self, step):
        from controller import job

        job._notify_release_published(self.repo, step["binding"], step.get("run_id"))

    def refusal(self, step):
        from controller import errors, job

        job.notify_refusal(step["repo"], getattr(errors, step["class"])(
            step["message"], evidence=step.get("evidence")))

    def recover_jobs(self, step):
        import datetime

        from controller import job

        moment = datetime.datetime.fromisoformat(step["now"] + "+00:00")

        class Fixed(datetime.datetime):
            @classmethod
            def now(cls, tz=None):
                return moment.astimezone(tz)

        job.datetime = types.SimpleNamespace(datetime=Fixed, timezone=datetime.timezone)
        job._recover_job_notices(step.get("records") or [], self.runtime, self.repo)

    def run_finished(self, step):
        from controller import job, notify

        stated = step["run"]
        records._patched([stated["run_id"]])
        run = job.open_run(Path(step["runtime_root"]), command=stated["command"], target_repo=step["root"],
                           max_steps=stated.get("max_steps"), ident=records._identity(step["identity"]))
        if step.get("exit_code") is None:
            return run.interrupt()
        if step.get("interrupted"):
            def interrupting(seconds=None):
                raise KeyboardInterrupt
            notify.installed()._queue.all_tasks_done.wait = interrupting
        else:
            self.open.set()
        run.close(step["exit_code"])


STEPS = {name: getattr(_Scene, name) for name in (
    "note_run", "job_record", "branch_gate", "merge_events", "recover_merges", "release_published", "refusal",
    "recover_jobs", "run_finished")}


# -------------------------------------------------------------------- the scene

def _act(act):
    def run(scene, action):
        if not isinstance(action, dict) or not action.keys() & {"outcomes", "binding", "binding_log"}:
            return act(scene, action)
        common = os.path.realpath(scene.root / "repo" / ".git")
        milestones = f"runtime/repositories/{hashlib.sha256(common.encode('utf-8')).hexdigest()}/milestones"
        if "binding" in action:
            return act(scene, {"json": f"{milestones}/{action['binding']}.json", "value": action["value"]})
        path = (f"runtime/runs/{action['outcomes']}/notifications.jsonl" if "outcomes" in action
                else f"{milestones}/{action['binding_log']}/events.jsonl")
        lines = (line if isinstance(line, str) else json.dumps(line) for line in action["lines"])
        return act(scene, {"write": path, "text": "".join(line + "\n" for line in lines), "mode": "644"})
    return run


if __name__ == "__main__":
    import scene_setup

    stated = json.loads(Path(sys.argv[1]).read_text("utf-8")).get("bases", {}) if len(sys.argv) > 1 else {}
    records.base.act = _act(records._act(records.base.act, stated))
    records.base.perform = records._perform(stated)
    scene_setup.run(records.base.main, sys.argv[1:])
