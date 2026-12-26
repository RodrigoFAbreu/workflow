"""Adapt UTC datetimes and byte inputs for the telemetry parity cases."""

import builtins
import json
import os

from controller import telemetry

from usage_wrappers import _stream_data


def session_block(data):
    return telemetry.session_block(_stream_data(data))


def failed_block(exception_class, message):
    return telemetry.failed_block(getattr(builtins, exception_class)(message))


def _utc_text(time):
    if time is not None:
        return time.isoformat(timespec="seconds").replace("+00:00", "Z")
    return None


def parse_time(value):
    return _utc_text(telemetry.parse_time(value))


def parse_since(value):
    return _utc_text(telemetry.parse_since(value))


def mtime_time(path, fixture_mtime_ns=None):
    if fixture_mtime_ns is not None:
        os.utime(path, ns=(fixture_mtime_ns, fixture_mtime_ns))
    return telemetry.mtime_time(path)


def rows(records, *, work_item=None, run=None, since=None, target_repo=None):
    return telemetry.rows(
        records,
        work_item=work_item,
        run=run,
        since=telemetry.parse_since(since) if since is not None else None,
        target_repo=target_repo,
    )


def groups_json(data, by=None):
    return telemetry.groups(json.loads(data), by)


_ADAPTERS = {
    func.__name__: func
    for func in (session_block, failed_block, parse_time, parse_since, mtime_time, rows, groups_json)
}


def batch(calls):
    results = []
    for call in calls:
        module, name = call["op"].split(".")
        if module != "telemetry" or name.startswith("_"):
            raise ValueError(f"unknown telemetry operation {call['op']}")
        func = _ADAPTERS.get(name) or getattr(telemetry, name)
        try:
            result = func(*call["args"], **call["kwargs"])
        except Exception as exc:
            result = {"exception": type(exc).__name__, "message": str(exc)}
        if isinstance(result, bytes):
            result = {"bytes": result.hex()}
        results.append(result)
    return results
