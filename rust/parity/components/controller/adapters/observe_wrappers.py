"""Run observer presentation scripts without a follower or a worker process."""

import contextlib
import datetime
import itertools
import json
import os
import time
from pathlib import Path
from unittest.mock import patch

import worker_script
from controller import observe, worker, worker_stream


def _render(call, event):
    try:
        # The function frame itself needs UTF-8. Preserve lone surrogate evidence as escapes.
        return call(event).encode("utf-8", "backslashreplace").decode("utf-8")
    except Exception as exc:
        return {"exception": type(exc).__name__, "message": str(exc)}


def _present(event, step):
    if step.get("kind_only"):
        return event["kind"]
    return {
        "keys": list(event),
        "body": _render(observe._body, event),
        "text": _render(observe.render_text, event),
        "json": _render(observe.render_json, event),
    }


def _line(step):
    if "line" in step:
        return step["line"]
    if "depth" in step:
        depth = step["depth"]
        return '{"type":"deep","value":' + "[" * depth + "0" + "]" * depth + "}"
    return json.dumps(step.get("object"))


def _recorded_time(at):
    moment = observe._parse_at(at)
    if moment is None:
        return None
    delta = moment - datetime.datetime(1970, 1, 1, tzinfo=datetime.timezone.utc)
    return [delta.days * 86400 + delta.seconds, delta.microseconds]


def _tail(step):
    path = Path("observe.log")
    tail = observe.Tail(path)
    out = []
    for action in step["actions"]:
        op = action["op"]
        if op == "read":
            out.append(tail.read_lines())
        elif op == "flush":
            out.append(tail.flush())
        elif op == "iterate":
            out.append(list(itertools.islice(tail, action["count"])))
        elif op in ("write", "append"):
            data = bytes.fromhex(action["hex"]) if "hex" in action else action["text"].encode()
            with path.open("ab" if op == "append" else "wb") as stream:
                stream.write(data)
        elif op == "directory":
            path.mkdir()
        elif op == "remove_directory":
            path.rmdir()
        else:
            raise ValueError(f"unknown tail action {op}")
    path.unlink(missing_ok=True)
    return out


def _diagnosis(record):
    diagnosis = observe.stream_diagnosis(record)
    return [diagnosis, observe.diagnosis_lines(diagnosis)] if diagnosis is not None else None


def script(now, zone, steps):
    """Use a fixed clock and keep the tool map for a sequence of worker lines."""
    try:
        with patch.dict(os.environ, {"TZ": zone}):
            time.tzset()
            return _script(now, steps)
    finally:
        time.tzset()


def _script(now, steps):
    clock = datetime.datetime.fromtimestamp(now, datetime.timezone.utc)
    real_datetime = datetime.datetime

    class FixedClock(real_datetime):
        @classmethod
        def now(cls, tz=None):
            return clock.astimezone(tz) if tz is not None else clock.astimezone().replace(tzinfo=None)

    tools = {}
    out = []
    with patch.object(observe.datetime, "datetime", FixedClock), patch.object(worker, "_proc_root", lambda: Path("proc-fixture")), \
            worker_script.own_namespace("proc-fixture") if Path("proc-fixture").is_dir() else contextlib.nullcontext():
        for step in steps:
            op = step["op"]
            value = step.get("value")
            try:
                if op == "line":
                    result = [_present(event, step) for event in observe.normalise(step["source"], _line(step), tools)]
                elif op == "notice":
                    result = _present(observe.notice(value), step)
                elif op == "event":
                    result = _present(value, step)
                elif op == "tail":
                    result = _tail(step)
                elif op == "parse_at":
                    result = _recorded_time(value)
                elif op == "parse_worker_iso":
                    result = _recorded_time(worker_stream._iso(value))
                elif op == "waiting_text":
                    result = observe._waiting_text(step["pid"], value, attached=step["attached"], flushed_age=step["age"])
                elif op == "plural":
                    result = observe._plural(step["count"], value)
                elif op == "diagnosis":
                    result = _diagnosis(value)
                else:
                    func = {
                        "age_text": observe.age_text,
                        "seconds_text": observe._seconds_text,
                        "minutes": observe._minutes,
                        "live_not_owned": observe._live_not_owned,
                        "pids_text": observe._pids_text,
                    }[op]
                    result = func(value)
            except Exception as exc:
                result = {"exception": type(exc).__name__, "message": str(exc)}
            out.append(result)
    return out
