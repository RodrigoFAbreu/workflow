#!/usr/bin/env python3
"""The cases of the usage accounts of `job` (`c21c-*`).

1. `call(NAME, GIVEN)` is the Python side of the Rust op `jobusage.call`; GIVEN is one object:
    never_launched    records
    reservation       records: the recorded length of each reservation, and the time between renewals
    hold              the fields of a `usage.Hold`, preflight_events
    start_block       runtime_root, tokens
    end_block         block, paths: the block, the first and the last readings for each stream
    end_fields        block, first, last
    settle            runtime_root, now, quiet
    dispatch          runtime_root, now, quiet, results
    account           runtime_root, now, record, end, first, completed
    mark              runtime_root, now, job_id, token, action, entry, completed
    tick              runtime_root, now, token, seconds: see `_tick`
   Every reading of the budget's time is one second after the last one, except in `tick`. With
   "completed", a record that is `COMPLETED` is accounted for too.

2. `job_usage_wrappers.py SCENE -- COMMAND [ARG ...]` runs a scene of `job_record_wrappers.py`, with
   two more actions: {"mtime": PATH, "at": SECONDS}, and {"deep": PATH, "value": RECORD, "levels": N}, which
   writes the record with N lists, one in the other, in its field "deep". Each call is a process of its own, so a call after
   one that failed is a new start after a stop. A file with the name that a write gives to its temporary
   file (`.NAME.0123456789abcdef.tmp`) makes just that write fail, so it stops the program there.
"""
import dataclasses
import json
import os
import sys
import time
from pathlib import Path

import contract_wrappers as base
import job_record_wrappers as records


def call(name, given):
    from controller import job, usage

    records._patched([])
    runtime = Path(given["runtime_root"]) if "runtime_root" in given else None
    if name == "never_launched":
        return records._each(given["records"], job.never_launched)
    if name == "reservation":
        def reservation(record):
            seconds = job._usage_reservation_seconds(record)
            interval, = records._each([seconds], lambda seconds: float(usage.renewal_interval(seconds)))
            return [seconds, interval]
        return records._each(given["records"], reservation)
    if name == "hold":
        events = given.pop("preflight_events")
        return dataclasses.asdict(job._as_usage_hold(usage.Hold(**given), events))
    if name == "start_block":
        return [job._usage_start_block(runtime, token) for token in given["tokens"]]
    if name == "end_block":
        return [job._usage_end_block(given["block"], path) for path in given["paths"]]
    if name == "end_fields":
        return job._usage_end_fields(given["block"], given["first"], given["last"])
    if name == "tick":
        return _tick(runtime, given)
    readings = iter(range(10 ** 6))
    job.usage_now = lambda: given["now"] + next(readings)
    statuses = job.TERMINAL_STATUSES | ({job.STATUS_COMPLETED} if given.get("completed") else set())
    if name == "settle":
        return [[item.token, item.job_id, item.action]
                for item in job._settle_usage(runtime, quiet=given.get("quiet", False))]
    if name == "dispatch":
        return job._usage_dispatch(runtime, given["results"], quiet=given.get("quiet", False))
    if name == "account":
        return job._usage_account(runtime, given["record"], end_readings=given.get("end"),
                                  stream_start=given.get("first"), statuses=statuses)
    if name == "mark":
        return job._mark_usage_done(runtime, given["job_id"], given["token"], action=given["action"],
                                    entry=given.get("entry"), statuses=statuses)
    raise ValueError(name)


def _tick(runtime, given):
    """Lets a ticker run for some renewals and stops it. The number of the renewals is left to chance,
    so the log of the events goes, and each different line of it is shown once."""
    from controller import job, usage

    count = 0

    def now():
        nonlocal count
        count += 1
        return given["now"]

    job.usage_now = now
    ticker = job._usage_ticker(runtime, given["token"], given["seconds"])
    ticker.start()
    end = time.monotonic() + 20
    while count < 6 and time.monotonic() < end:
        time.sleep(0.002)
    ticker.stop()
    stopped_at = count
    time.sleep(0.03)
    log = runtime / usage.EVENTS_FILE
    lines = log.read_text("utf-8").splitlines() if log.exists() else []
    log.unlink(missing_ok=True)
    return {"renewed": stopped_at >= 6, "stopped": stopped_at == count, "events": list(dict.fromkeys(lines))}


def _act(act):
    def run(scene, action):
        if isinstance(action, dict) and "mtime" in action:
            return os.utime(scene.path(action["mtime"]), (action["at"], action["at"]))
        if isinstance(action, dict) and "deep" in action:
            deep = []
            for _ in range(action["levels"] - 1):
                deep = [deep]
            text = json.dumps({**action["value"], "deep": deep}, indent=2, sort_keys=True) + "\n"
            action = {"write": action["deep"], "text": text}
        if isinstance(action, dict) and "write" in action:
            action = {"mode": "644", **action}  # not what the umask leaves
        return act(scene, action)
    return run


if __name__ == "__main__":
    import scene_setup

    base.act = _act(base.act)
    scene_setup.run(records.main, sys.argv[1:])
