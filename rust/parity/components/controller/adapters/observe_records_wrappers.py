"""Read observer records with a fixed clock and process tree."""

import datetime
import os
import time
from contextlib import ExitStack
from pathlib import Path
from unittest.mock import patch

from controller import lock, observe, worker


def _step(step, now):
    root = Path(step.get("root", "runtime"))
    record_id = step.get("id", "")
    repo = step.get("repo", "repo")
    value = step.get("value")
    op = step["op"]
    if op in ("run_record_path", "job_record_path"):
        return str(getattr(observe, op)(root, record_id))
    if op in ("read_run", "read_job"):
        result = getattr(observe, op)(root, record_id)
    elif op == "read_record":
        result = observe._read_record(root)
    elif op in ("select_active", "last_run"):
        result = getattr(observe, op)(root, repo)
    elif op == "recent_jobs":
        records = value if isinstance(value, list) else observe.list_jobs(root)
        if "limit" in step:
            return observe.recent_jobs(records, now=now, limit=step["limit"])
        return observe.recent_jobs(records, now=now)
    elif op == "job_summary":
        return observe.job_summary(value, now=now)
    elif op == "summary_line":
        return observe.job_summary_text(observe.job_summary(value, now=now))
    elif op in ("controller_owns_job", "job_live"):
        return getattr(observe, "_" + op)(root, value)
    elif op in ("resume_command", "stream_age"):
        return getattr(observe, op if op == "resume_command" else "_stream_age")(value, root)
    elif op in ("list_runs", "list_jobs", "active_runs", "active_jobs", "records"):
        return getattr(observe, "_records" if op == "records" else op)(root)
    else:
        return getattr(observe, "_" + op if op in ("is_terminal", "since") else op)(value)
    return result is not None if step.get("present_only") else result


def script(config, steps):
    """Run a sequence of read-only observations in its fixture directory."""
    epoch = config["epoch"]
    current = dict.fromkeys(worker.CONTEXT_FIELDS) | config.get("context", {})
    frozen = datetime.datetime.fromtimestamp(epoch, datetime.timezone.utc)

    class FixedClock(datetime.datetime):
        @classmethod
        def now(cls, tz=None):
            return frozen.astimezone(tz) if tz is not None else frozen.astimezone().replace(tzinfo=None)

    def proc_text(name):
        return (proc / name).read_text(encoding="utf-8")

    out = []
    try:
        with ExitStack() as stack:
            for root in config.get("own_namespace", []):
                link = Path(root) / "self"
                link.symlink_to(str(os.getpid()))
                stack.callback(link.unlink)
            for stamp in config.get("mtime_ns", []):
                os.utime(stamp["path"], ns=(stamp["nanos"], stamp["nanos"]))
            stack.enter_context(patch.dict(os.environ, {"TZ": "UTC0"}))
            time.tzset()
            stack.enter_context(patch.object(observe.datetime, "datetime", FixedClock))
            stack.enter_context(patch.object(observe.time, "time", lambda: epoch))
            stack.enter_context(patch.object(worker, "read_process_context", lambda: dict(current)))
            stack.enter_context(patch.object(worker, "_proc_root", lambda: proc))
            stack.enter_context(patch.object(lock, "_read_proc_text", proc_text))
            stack.enter_context(patch.object(lock, "read_pid_namespace", lambda: current["pid_namespace"]))
            for step in steps:
                proc = Path(step.get("proc", "proc-fixture"))
                try:
                    out.append(_step(step, config.get("now")))
                except Exception as exc:
                    out.append({"exception": type(exc).__name__, "message": str(exc)})
    finally:
        time.tzset()
    return out
