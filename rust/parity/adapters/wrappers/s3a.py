"""Parity wrappers: the state reader of workflow_state (port slice 3a).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""


from pathlib import Path

import workflow_state


def state_load(path):
    """`workflow_state._load_json(Path(path))`; `path` is relative to the case's cwd."""
    return workflow_state._load_json(Path(path))
