"""Parity wrappers: workflow_protocol (port step 6, slice P3).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_protocol as protocol
from wrappers._common import _exception_of, _protocol_call


# --- workflow_protocol (port step 6, slice P3) -------------------------------
# The state read and `verify`. Every `repo_root` is `Path(repo_root)`; a raised ProtocolError is
# its JSON view, as in slice P2.

import argparse as _argparse  # noqa: E402


def protocol_read_state_and_config(repo_root):
    return _protocol_call(lambda root: list(protocol.read_state_and_config(root)), Path(repo_root))


def protocol_load_valid_state(repo_root):
    return _protocol_call(protocol.load_valid_state, Path(repo_root))


def protocol_default_version_check(repo_root, config, checks):
    return protocol._default_version_check(Path(repo_root), config, checks)


def protocol_refusal_detail(exc):
    return protocol._refusal_detail(_exception_of(exc))


def protocol_is_check_refusal(exc):
    return protocol._is_check_refusal(_exception_of(exc))


def protocol_checkpoint_start_descendant(repo_root, commit, checkpoint_id, starts):
    return protocol._checkpoint_start_descendant(Path(repo_root), commit, checkpoint_id, starts)


def protocol_prove_checkpoint_completions(work_item, repo_root, base_commit, only=None):
    return protocol.prove_checkpoint_completions(work_item, Path(repo_root), base_commit, only)


def protocol_op_verify(repo_root):
    return protocol.op_verify(Path(repo_root), _argparse.Namespace())
