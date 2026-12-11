"""Parity wrappers: workflow_protocol (port step 6, slice P2).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_protocol as protocol
from wrappers._common import _exception_of, _protocol_call, _protocol_error_view


# --- workflow_protocol (port step 6, slice P2) -------------------------------
# A raised ProtocolError is answered as its JSON view, so its code and native are compared too.
# An exception argument is a JSON spec: null, {"class", "message"} (a Workflow or builtin
# class), {"called_process": {"returncode", "cmd"}}, {"protocol_error": {"code", "message",
# "native"}} or {"attach": <spec>, "attrs": {name: value}} (attributes set on it).
# Slice P3: a called_process spec may carry "stdout"/"stderr": a str (text mode) or
# {"bytes": <Latin-1 string>} (bytes mode); absent is None.

import builtins as _builtins  # noqa: E402
import datetime as _datetime  # noqa: E402
import subprocess as _subprocess  # noqa: E402
import types as _types  # noqa: E402

import workflow_forge as _forge  # noqa: E402
import workflow_gate_policy as _gate_policy  # noqa: E402


def protocol_protocol_error(code, message, native=None):
    return _protocol_error_view(protocol.ProtocolError(code, message, _exception_of(native)))


def protocol_native_of(exc):
    return protocol.native_of(_exception_of(exc))


def protocol_is_workflow_exception(exc):
    return protocol.is_workflow_exception(_exception_of(exc))


def protocol_code_for_workflow_exception(exc):
    return protocol.code_for_workflow_exception(_exception_of(exc))


def protocol_work_item_of(state, work_item_id):
    return _protocol_call(protocol.work_item_of, state, work_item_id)


def protocol_head_commit(repo_root):
    return protocol.head_commit(Path(repo_root))


def protocol_basis(repo_root, state, work_item_id):
    return protocol.basis(Path(repo_root), state, work_item_id)


def protocol_invalid_request(message):
    return _protocol_error_view(protocol._invalid_request(message))


def protocol_check_result_kind(kind):
    return _protocol_call(protocol._check_result_kind, kind)


def protocol_evidence_input(kind, text):
    return _protocol_call(protocol._evidence_input, kind, text)


def protocol_utc_now(epoch_seconds):
    """`_utc_now()` with the module's clock fixed at `epoch_seconds` (UTC)."""
    class _Fixed(_datetime.datetime):
        @classmethod
        def now(cls, tz=None):
            return _datetime.datetime.fromtimestamp(epoch_seconds, tz)

    saved = protocol.datetime
    protocol.datetime = _types.SimpleNamespace(datetime=_Fixed, timezone=_datetime.timezone)
    try:
        return protocol._utc_now()
    finally:
        protocol.datetime = saved
