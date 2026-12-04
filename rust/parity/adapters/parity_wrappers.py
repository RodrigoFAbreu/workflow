"""Python-side wrappers for function cases whose Workflow function takes a
type JSON cannot carry (a `Path`). Resolved by `py_call.py` through the
adapters directory; each wrapper only converts its arguments and calls the
real function, nothing else."""
from pathlib import Path

import workflow_state


def state_load(path):
    """`workflow_state._load_json(Path(path))`; `path` is relative to the case's cwd."""
    return workflow_state._load_json(Path(path))
