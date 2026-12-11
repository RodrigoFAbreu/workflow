"""Parity wrappers: workflow_protocol (port step 6, slice P4).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_protocol as protocol
import argparse as _argparse
from wrappers._common import _protocol_call


# --- workflow_protocol (port step 6, slice P4) -------------------------------
# `resolve-artifact`. The five resolvers answer `path.as_posix()` (or None); `_feedback_file(name)`
# is a closure, so its name travels as an argument. `repo_root` is `Path(repo_root)`; a raised
# ProtocolError is its JSON view, as in slice P2.


def _posix_or_none(path):
    return path.as_posix() if path is not None else None


def protocol_feedback_file(name, repo_root, work_item_id, work_item):
    return _posix_or_none(protocol._feedback_file(name)(Path(repo_root), work_item_id, work_item))


def protocol_review_bundle(repo_root, work_item_id, work_item):
    return _posix_or_none(protocol._review_bundle(Path(repo_root), work_item_id, work_item))


def protocol_plan_review_inputs(repo_root, work_item_id, work_item):
    return _posix_or_none(protocol._plan_review_inputs(Path(repo_root), work_item_id, work_item))


def protocol_plan_document(repo_root, work_item_id, work_item):
    return _posix_or_none(protocol._plan_document(Path(repo_root), work_item_id, work_item))


def protocol_functional_checklist(repo_root, work_item_id, work_item):
    return _posix_or_none(protocol._functional_checklist(Path(repo_root), work_item_id, work_item))


def protocol_op_resolve_artifact(repo_root, work_item, kind):
    return _protocol_call(
        protocol.op_resolve_artifact, Path(repo_root),
        _argparse.Namespace(work_item=work_item, kind=kind))


def protocol_artifact_kinds():
    return list(protocol.ARTIFACT_KINDS)
