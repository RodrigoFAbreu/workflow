"""Parity wrappers: validate_state and its closure (port slice 3b).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state


# --- validate_state and its closure (port slice 3b) -----------------------------------------
# `repo_root` travels as `str`; every wrapper only converts and calls the real function.


def ps_validate_state(state, registry=None, repo_root=None):
    return workflow_state.validate_state(
        state, registry=registry, repo_root=None if repo_root is None else Path(repo_root))
