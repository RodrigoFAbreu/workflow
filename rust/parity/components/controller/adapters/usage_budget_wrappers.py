"""Expose usage budget calls through the Controller parity frames."""

import dataclasses
import fcntl
import json
import os
import time
from contextlib import nullcontext
from pathlib import Path
from unittest.mock import patch

from controller import runtime, usage


def constants():
    names = (
        "PROVIDERS", "WINDOWS", "WINDOW_SECONDS", "WINDOW_JITTER_SECONDS", "USAGE_FILE",
        "EVENTS_FILE", "RECORD_VERSION", "LEDGER_MAX_ENTRIES", "LEDGER_MAX_AGE_SECONDS",
        "SETTLED_MAX_AGE_SECONDS", "RUN_SPEND_MAX_AGE_SECONDS", "ABANDON_AFTER_SECONDS",
        "FORECAST_SAMPLE", "CODEX_TAIL_BYTES", "CODEX_FILES_SCANNED", "_CODEX_WINDOW_MINUTES",
        "_CLAUDE_WINDOW_KEYS", "GO", "OUTCOME_OK", "OUTCOME_NOT_STARTED", "RENEWED", "REVIVED",
        "UNKNOWN", "COMPLETE_CHARGED", "COMPLETE_NOT_STARTED", "COMPLETE_NOOP", "_NUMBER_LIMIT",
        "PERCENT_LIMIT",
    )
    out = {name: getattr(usage, name) for name in names}
    out["_CODEX_WINDOW_MINUTES"] = list(out["_CODEX_WINDOW_MINUTES"].items())
    return out


def limits(**kwargs):
    return dataclasses.asdict(usage.Limits(**kwargs))


def limits_from_values(*args, **kwargs):
    return dataclasses.asdict(usage.limits_from_values(*args, **kwargs))


def _by_window(readings):
    return list(usage._by_window(readings).items())


def _validate_record(record):
    usage._validate_record(record)
    return record


def validate_state(record):
    return _capture(usage._validate_record, (record,), {}), record


def _source(spec):
    kind, data = spec
    if kind == "text":
        return data
    if kind == "path":
        return Path(data)
    if kind == "bytearray":
        return bytearray.fromhex(data)
    if kind == "bytes":
        return bytes.fromhex(data)
    raise ValueError(f"unknown source kind: {kind}")


def _set_mtime(path, ns):
    os.utime(path, ns=(ns, ns))


def _claude_source(spec, observed_at=None, *, mtime_ns=None):
    source = _source(spec)
    if mtime_ns is not None:
        _set_mtime(source, mtime_ns)
    before = time.time()
    data, stamp, label = usage._claude_source(source, observed_at)
    if observed_at is None and not isinstance(source, Path):
        stamp = isinstance(stamp, float) and before <= stamp <= time.time()
    return data.hex(), stamp, label


def read_claude_stream_span(spec, *, observed_at=None):
    return usage.read_claude_stream_span(_source(spec), observed_at=observed_at)


def read_claude_stream(spec, *, observed_at=None):
    return usage.read_claude_stream(_source(spec), observed_at=observed_at)


def read_codex_home(home, *, max_files=usage.CODEX_FILES_SCANNED, mtimes=None, fifo=None, pad=None):
    for path, ns in (mtimes or {}).items():
        _set_mtime(path, ns)
    if fifo is not None:
        os.mkfifo(fifo)
    if pad is not None:
        path, prefix, suffix = pad
        Path(path).write_bytes(prefix.encode() + b"x" * (1 << 20) + suffix.encode())
    try:
        return usage.read_codex_home(home, max_files=max_files)
    finally:
        if fifo is not None:
            Path(fifo).unlink()
        if pad is not None:
            Path(pad[0]).unlink()


def codex_ties(home, paths, lines):
    """Assign the two samples by directory order and report source by that order."""
    paths = [Path(path) for path in paths]
    for path in paths:
        path.touch()
    try:
        with os.scandir(paths[0].parent) as entries:
            ordered = [Path(entry.path) for entry in entries if Path(entry.path) in paths]
        for path, line in zip(ordered, lines, strict=True):
            path.write_text(line, "utf-8")
            _set_mtime(path, 1_000_000_000)
        one = usage.read_codex_home(home, max_files=1)
        both = usage.read_codex_home(home, max_files=2)
        for ns, path in enumerate(ordered, 1):
            _set_mtime(path, 1_760_000_000_000_000_000 + ns)
        rounded_tie = usage.read_codex_home(home, max_files=1)
        for reading in [*one, *both, *rounded_tie]:
            reading["source"] = ordered.index(Path(reading["source"]))
        return one, both, rounded_tie
    finally:
        for path in paths:
            path.unlink()


def codex_vanishing(home, path, when):
    path = Path(path)
    original_stat = Path.stat

    def stat(self, **kwargs):
        if self == path:
            self.unlink()
        return original_stat(self, **kwargs)

    def open_session(name, *args):
        if name == path:
            name.unlink()
        return open(name, *args)

    if when == "stat":
        with patch.object(Path, "stat", stat):
            return usage.read_codex_home(home)
    with patch.object(usage, "open", open_session, create=True):
        return usage.read_codex_home(home)


def codex_lines(path, batches):
    """Run each sample against one synthetic rollout."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    results = []
    for lines in batches:
        path.write_text("".join(json.dumps(line) + "\n" for line in lines), "utf-8")
        results.append(_capture(usage.read_codex_home, (path.parents[4],), {}))
    path.unlink()
    return results


def _save(root, record):
    with patch.object(runtime.secrets, "token_hex", return_value="0123456789abcdef"):
        return usage._save(root, record)


def save_mode(root, record):
    _save(root, record)
    return (Path(root) / usage.USAGE_FILE).stat().st_mode & 0o777


def _capture(function, args, kwargs):
    try:
        return function(*args, **kwargs)
    except Exception as error:
        if isinstance(error, usage.UsageRecordError):
            return {"class": type(error).__name__, "code": error.code, "message": error.message,
                    "evidence": error.evidence}
        return {"exception": type(error).__name__, "message": str(error)}


def batch(calls):
    functions = {
        f.__name__: f for f in (constants, limits, limits_from_values, _by_window,
                                _validate_record, validate_state,
                                _claude_source, read_claude_stream_span, read_claude_stream,
                                read_codex_home, codex_ties, codex_vanishing, codex_lines,
                                _save, save_mode, event_constants, _epoch_of, _occurrence,
                                append_event, _emit, _tail_lines, record_reading, _outstanding_run_ids,
                                forecast, evaluate, tail_probe)
    }
    mutators = {f.__name__: f for f in (usage._merge_into, usage._roll_over, usage._touch_run,
                                       usage._charge_repository, usage._charge_run, usage._append_ledger,
                                       usage._maintain, usage._prune)}
    results = []
    for call in calls:
        module, name = call["op"].split(".")
        if module != "usage" or name == "batch":
            raise ValueError(f"unknown usage operation {call['op']}")
        if name in mutators:
            results.append(_change(mutators[name], *call["args"], **call["kwargs"]))
        else:
            function = functions.get(name) or getattr(usage, name)
            results.append(_capture(function, call["args"], call["kwargs"]))
    return results


def event_constants():
    names = "OCCURRENCE_TAIL_LINES", "OCCURRENCE_TAIL_BYTES", "NOTIFIED_EVENTS"
    return {name: getattr(usage, name) for name in names}


def _in_timezone(tz, call, *args):
    if tz is None:
        return call(*args)
    try:
        with patch.dict(os.environ, {"TZ": tz}):
            time.tzset()
            return call(*args)
    finally:
        time.tzset()


def _epoch_of(at, *, tz=None):
    return _in_timezone(tz, usage._epoch_of, at)


def _occurrence(runtime_root, line, now, *, tz=None):
    return _in_timezone(tz, usage._occurrence, Path(runtime_root), line, now)


def _capture_notifications(call, root, *args, **kwargs):
    path = Path(root) / usage.EVENTS_FILE
    calls = []

    def notify(line):
        try:
            written = path.read_bytes().decode("utf-8", "replace")
        except OSError:
            written = None
        calls.append((line, written))

    with patch.object(usage, "_notify", notify):
        result = call(root, *args, **kwargs)
    return result, calls


def append_event(runtime_root, event, *, now, **fields):
    return _capture_notifications(usage.append_event, runtime_root, event, now=now, **fields)


def _emit(runtime_root, events, now):
    return _capture_notifications(usage._emit, runtime_root, events, now)


def _tail_lines(path):
    return usage._tail_lines(Path(path))


def _change(function, *args, **kwargs):
    state = args[1] if function is usage._roll_over else args[0]
    return _capture(function, args, kwargs), state


def record_reading(runtime_root, readings):
    with patch.object(runtime.secrets, "token_hex", return_value="0123456789abcdef"):
        return usage.record_reading(runtime_root, readings)


def _outstanding_run_ids(record, provider):
    return sorted(usage._outstanding_run_ids(record, provider))


def forecast(record, provider, role, model, limits):
    return usage.forecast(record, provider, role, model, usage.Limits(**limits))


def evaluate(provider, readings, reservations, settings, *args, notes=None, **kwargs):
    def call():
        result = usage.evaluate(provider, readings, reservations, usage.Limits(**settings),
                                *args, notes=notes, **kwargs)
        return dataclasses.asdict(result) if isinstance(result, usage.Hold) else result

    return _capture(call, (), {}), notes


def tail_probe(path, prefix, padding, suffix, *, ascii_result=False):
    path = Path(path)
    path.write_bytes(bytes.fromhex(prefix) + b" " * padding + bytes.fromhex(suffix))
    try:
        lines = usage._tail_lines(path)
        return json.dumps(lines) if ascii_result else lines
    finally:
        path.unlink()


def calls(root, steps, *, capture_notifications=True):
    """Run a sequence and capture the outcome and exact file bytes after each call."""
    path = Path(root)
    original_token = runtime.secrets.token_hex

    def file_bytes(name):
        try:
            return (path / name).read_bytes().hex()
        except OSError:
            return None

    def locked():
        try:
            with (path / "usage.lock").open("rb") as handle:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
        except FileNotFoundError:
            pass
        return False

    results = []
    for step in steps:
        module, name = step["op"].split(".")
        if module != "usage" or name not in (
            "admit", "bind_job", "renew", "renewal_interval", "complete", "token_state",
            "settle_pending", "snapshot",
        ):
            raise ValueError(f"unknown usage call {step['op']}")
        args, kwargs = step["args"], step["kwargs"].copy()
        notifications, callbacks = [], []
        token = kwargs.pop("fixed_token", None)

        def fake_token(size):
            if size == 8:
                return "0123456789abcdef"
            return original_token(size) if token is None else token

        def notify(line):
            notifications.append({
                "line": line,
                "record": file_bytes(usage.USAGE_FILE),
                "history": file_bytes(usage.EVENTS_FILE),
                "locked": locked(),
            })

        def load_job(job_id):
            callbacks.append(["load_job", job_id, locked()])
            return jobs.get(job_id)

        def test_job(name, key, job):
            callbacks.append([name, job.get("id"), locked()])
            return bool(job.get(key))

        function = getattr(usage, name)
        if name != "renewal_interval":
            args = [root, *args]
        if name == "admit":
            kwargs["limits"] = usage.Limits(**kwargs.get("limits", {}))
            for key in ("role", "model", "repository", "run_id"):
                kwargs.setdefault(key, None)
        if name == "settle_pending":
            _, jobs = args
            args = [root, load_job, lambda job: test_job("never_launched", "never_launched", job)]
            kwargs["is_terminal"] = lambda job: test_job("is_terminal", "terminal", job)

        capture = patch.object(usage, "_notify", notify) if capture_notifications else nullcontext()
        with patch.object(runtime.secrets, "token_hex", fake_token), capture:
            result = _capture(function, args, kwargs)
        if dataclasses.is_dataclass(result):
            result = dataclasses.asdict(result)
        elif name == "settle_pending" and isinstance(result, list):
            result = [dataclasses.asdict(item) for item in result]
        results.append({
            "result": result,
            "record": file_bytes(usage.USAGE_FILE),
            "history": file_bytes(usage.EVENTS_FILE),
            "notify": notifications,
            "callbacks": callbacks,
        })
    return results


def notifications(root, steps, lines, installed=True):
    """Capture the usage events delivered by an installed notifier."""
    from controller import notify
    from notify_wrappers import _Fake

    path = Path(root)
    path.mkdir(parents=True, exist_ok=True)
    fake = _Fake([], "parity-key")
    notify.uninstall()
    notifier = notify.install(
        notify.NotifierConfig(events={"events": {
            event: {"enabled": True} for event in ("usage_released", "usage_reservation_expired")
        }}),
        runtime_root=path,
        credentials=notify.Credentials(url="https://example.invalid", key="parity-key"),
        opener=fake, clock=lambda: "2026-10-12T00:00:00Z",
    ) if installed else None

    def flush():
        if notifier is not None and not notifier.flush(5.0):
            raise RuntimeError("usage notifications did not flush")

    try:
        results = calls(root, steps, capture_notifications=False)
        flush()
        for line in lines:
            usage._notify(line)
            flush()
        sent = []
        for request in fake.requests:
            body = json.loads(request["body"])
            event = body["metadata"]["event_type"]
            repository = body["metadata"]["repository"]
            prefix = f"wc-{event}-{repository}-"
            key = request["headers"]["idempotency-key"]
            if not key.startswith(prefix):
                raise ValueError(f"usage notification key lost its identity: {key}")
            sent.append({"event_type": event, "repository": repository, "ident": key[len(prefix):],
                         "title": body["title"], "message": body["message"]})
        return {"steps": results, "sent": sent}
    finally:
        notify.uninstall()
