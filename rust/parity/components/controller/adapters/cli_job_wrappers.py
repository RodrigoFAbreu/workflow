#!/usr/bin/env python3
"""The cases of whole steps that ask what `c23d-*` could not (`c24c1-*`).

    cli_job_wrappers.py SCENE [--pythonpath DIR] -- PROGRAM [ARG ...]

It is `cli_step_wrappers.py`, whose docstring has the fields of SCENE. A call can also have

    stderr   "closed": nobody reads it
    then     {"args": ARGS}: a second command of PROGRAM, which runs while the first one does. `$root/second` has its exit
             code and what it said. With "before" and "after", scripts that run around it.

A run with "events": true says of the log of each job what no line of it shows: the kinds of its events in the order in which
each came first, with those of the supervision, the states that the worker came to, whether they are numbered from 1 on without a gap, and whether the record has
the last number, the process of `worker_spawned`, the processes of `worker_exited` and the offset of `worker_ending`. When a
number is missing, it says between which two events.

A run with "seen": false does not show which processes of the worker were seen: a look at them can meet one of the scene that
is not yet what it will be.
"""
import json
import os
import re
import subprocess
import sys

import cli_step_wrappers as steps
import cli_target_wrappers as views
import contract_wrappers as base
import job_external_wrappers as external


class Scene(steps.Scene):
    def shown(self, lines):
        return super().shown(lines + (self.told() if self.run.get("events") else []))

    def masked(self, text):
        text = super().masked(text)
        if self.run.get("seen") is not False:
            return text
        text = re.sub(r'("owned_processes_seen": )\{.*?\]\}(?=, "permission_denials")', r"\1<SEEN>", text)
        return re.sub(r'("owned_processes_seen_count": )\d+', r"\1<SEEN>", text)

    def told(self):
        """What the logs of the jobs say that is the same in every run."""
        out = []
        for record in sorted(self.runtime.glob("jobs/*.json"), key=lambda path: self.order(path.stem)):
            job, log = json.loads(record.read_text("utf-8")), record.with_suffix("") / "events.jsonl"
            events = [json.loads(line) for line in log.read_text("utf-8").splitlines()] if log.exists() else []
            kinds = list(dict.fromkeys(event["event"] for event in events))
            numbers = [event["seq"] for event in events]
            spawned = [{key: event.get(key) for key in ("pid", "pgid")} for event in events if event["event"] == "worker_spawned"]
            process = job.get("worker_process") or {}
            exited = [event.get("remaining_pids") for event in events if event["event"] == "worker_exited"]
            anchor = (job.get("worker_anchor") or {}).get("pid")
            facts = {"the worker leads its group, and its anchor is another process":
                     process.get("pid") == process.get("pgid") and anchor not in (None, process.get("pid")) if process else None,
                     "numbered from 1 on": numbers == list(range(1, len(events) + 1)),
                     "the record has the last number": [job.get("event_seq")] == numbers[-1:],
                     "worker_spawned has the process of the record": spawned == [{key: process.get(key) for key in ("pid", "pgid")}],
                     "worker_exited has the processes of the record": exited == [(job.get("worker_group_drain") or {}).get(
                         "remaining_pids")] if exited else None}
            facts["worker_exited is of the worker"] = {event.get("pid") for event in events if event["event"] == "worker_exited"} == {
                process.get("pid")} if exited else None
            endings = {event.get("ending_offset") for event in events if event["event"] == "worker_ending"}
            facts["worker_ending has the offset of the record"] = endings == {job.get("ending_offset")} if endings else None
            # How often a wait is told differs: another event stands for what follows, and it is not among the kinds then.
            for before, after in zip(events, events[1:]):
                if after["seq"] != before["seq"] + 1:
                    follows = next(event["event"] for event in events if event["seq"] >= after["seq"] and event["event"] != "worker_draining")
                    kinds = [kind for kind in kinds if kind != "worker_draining"]
                    facts["a number is missing"] = f"after {before['event']}, before {follows}"
            changes = [event["event"][len("worker_"):] + (f" {json.dumps(event['tasks'])}" if event.get("tasks") else "")
                       for event in events if event.get("state_changed")]
            name = f"events {record.stem}"
            out += [f"{name}: {', '.join(kinds)}", f"{name}: the states: {', '.join(changes)}", *(f"{name}: {fact}: {value}" for fact, value in facts.items())]
        return out

    def command(self, program, pythonpath, call):
        second = call.get("then") if isinstance(call.get("then"), dict) else None
        if second is None and call.get("stderr") != "closed":
            return super().command(program, pythonpath, call)
        python = {"PYTHONPATH": pythonpath, "PYTHONPYCACHEPREFIX": str(self.root.parent / "compiled")} if pythonpath else {}
        place = ["--runtime-dir", str(self.runtime)]
        errors = subprocess.PIPE
        if call.get("stderr") == "closed":
            reader, errors = os.pipe()
            os.close(reader)
        side = subprocess.Popen([*program, *place, *(self.fill(word) for word in call["args"])], cwd=self.root,
                                env=self.env(python), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=errors)
        if errors != subprocess.PIPE:
            os.close(errors)
        self.begun(side)
        try:
            if second is not None:
                self.wait_for(self.fill(call["when"]), side)
                if "before" in second:
                    external.shell(self.root, self.fill(second["before"]))
                other = subprocess.run([*program, *place, *(self.fill(word) for word in second["args"])], cwd=self.root,
                                       env=self.env(python), stdin=subprocess.DEVNULL, capture_output=True, timeout=views.LIMIT)
                said = "".join(f"{name} {line}\n" for name, data in (("stdout", other.stdout), ("stderr", other.stderr))
                               for line in views.resumed_text(data).splitlines())
                (self.root / "second").write_text(f"{said}exit {other.returncode}\n", "utf-8")
                if "after" in second:
                    external.shell(self.root, self.fill(second["after"]))
            answer, said = side.communicate(timeout=views.LIMIT)
        except subprocess.TimeoutExpired:
            side.kill()
            raise SystemExit(f"{self.run.get('note')}: {call['args']} did not end: {side.communicate()}") from None
        self.number()
        return side.returncode, answer or b"", said or b""


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(views.main, sys.argv[1:], Scene)
