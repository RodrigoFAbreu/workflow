"""Parity wrappers: workflow_protocol (port step 6, slice P7): record-external-result.

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import tempfile as _tempfile
import json
import shutil
import workflow_protocol as protocol
import argparse as _argparse
from wrappers._common import _g5c_fixed_temp, _gp2_setup, _protocol_error_view


# --- workflow_protocol (port step 6, slice P7): record-external-result ---------------------------
# `_record_evidence`, `record_external_result` and `op_record_external_result` against the real
# writers, after the case's `setup` steps (as `_gp2_setup`; the git fixtures' `origin`). Only
# `workflow_protocol._utc_now` is replaced (by the case's `now`); temp names are the fixed ones of 5c
# (`_g5c_fixed_temp`), drawn in a private temp root made for the call (as `_g5c_in_fixed_tmp`), so
# a concurrent run holding the same fixed name in the shared temp directory cannot move the counter
# that a pinned name (`.WORKFLOW_STATE.json-00000003.tmp`) shows. The answer is the returned dict's
# `json.dumps(indent=2)` text (its key order), a raised ProtocolError's JSON view (slice P2) or the
# exception frame.
def _p7_call(now, setup, call):
    saved_tempdir = _tempfile.tempdir
    root = _tempfile.mkdtemp(prefix="p7-tmp-")
    _g5c_fixed_temp(root)
    saved = protocol._utc_now
    try:
        _gp2_setup(setup)
        protocol._utc_now = lambda: now
        try:
            result = call()
        except protocol.ProtocolError as exc:
            return _protocol_error_view(exc)
        return json.dumps(result, indent=2)
    finally:
        protocol._utc_now = saved
        _tempfile.tempdir = saved_tempdir
        shutil.rmtree(root, ignore_errors=True)


def protocol__record_evidence(repo_root, work_item_id, kind, text, run_ref=None, *, now, setup=None):
    return _p7_call(now, setup, lambda: protocol._record_evidence(Path(repo_root), work_item_id, kind, text, run_ref))


def protocol_record_external_result(repo_root, work_item_id, kind, verdict_text, run_ref=None, *, now, setup=None):
    return _p7_call(now, setup, lambda: protocol.record_external_result(
        Path(repo_root), work_item_id, kind, verdict_text, run_ref))


def protocol_op_record_external_result(repo_root, work_item, kind, input, run_ref=None, *, now, setup=None):
    args = _argparse.Namespace(work_item=work_item, kind=kind, input=input, run_ref=run_ref)
    return _p7_call(now, setup, lambda: protocol.op_record_external_result(Path(repo_root), args))
