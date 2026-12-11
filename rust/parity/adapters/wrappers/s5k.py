"""Parity wrappers: slice 5k: the checkpoint transitions (ps9_*).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
from wrappers._common import _g5c_in_fixed_tmp


# --- slice 5k: the checkpoint transitions (ps9_*) ------------------------------------------------
import json as _ps9_json  # noqa: E402


def _ps9_held():
    return [list(h) for h in ws.held_primitives()]


def ps9__primitive_held(steps):
    """Runs `steps` against the process's held-set (`pure_state_ops9.rs` names the step kinds);
    answers `{log, raised, after}`."""
    log = []

    def run(steps):
        for step in steps:
            if "note" in step:
                ws._note_primitive_acquired(*step["note"])
            elif "drop" in step:
                ws._note_primitive_released(*step["drop"])
            elif "with" in step:
                with ws._primitive_held(*step["with"]):
                    run(step.get("body", []))
            elif "raise" in step:
                raise RuntimeError(step["raise"])
            elif "snap" in step:
                log.append(_ps9_held())

    try:
        run(steps)
        raised = None
    except RuntimeError as exc:
        raised = str(exc)
    return {"log": log, "raised": raised, "after": _ps9_held()}


def ps9_transition_checkpoint_in_progress(state, work_item_id, checkpoint_id, start_commit, now):
    return _ps9_json.dumps(
        ws.transition_checkpoint_in_progress(state, work_item_id, checkpoint_id, start_commit, now), indent=2)


def ps9_complete_checkpoint(state, work_item_id, checkpoint_id, registry, now, repo_root="."):
    return _g5c_in_fixed_tmp(lambda: _ps9_json.dumps(ws.complete_checkpoint(
        state, work_item_id, checkpoint_id, registry, now, repo_root=Path(repo_root)), indent=2))


def ps9_enter_self_reviewing_implementation(state, work_item_id, registry, now):
    try:
        new_state = ws.enter_self_reviewing_implementation(state, work_item_id, registry, now)
    except ws.IncompleteCheckpointsForSelfReviewError as exc:
        return {"raised": "%s: %s" % (type(exc).__name__, exc),
                "outstanding_checkpoint_id": exc.outstanding_checkpoint_id}
    return {"same": new_state is state, "state": _ps9_json.dumps(new_state, indent=2)}
