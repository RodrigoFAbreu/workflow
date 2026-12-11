"""Parity wrappers: slice 5p: the policy evidence and approval records (ps14_*).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
from wrappers._common import _gp2_setup, _gp3_gate_status, _ps3_seam


# --- slice 5p: the policy evidence and approval records (ps14_*) --------------------------------
# A dict is answered as its `json.dumps(indent=2)` text (the key order Python built). The
# `local_review_audit` seam cans the effective policy as `ps3_review_stage_audit` does; `"@native"`
# runs `setup` and the real policy read. The two repository functions run `setup`, then the call
# with the gate-status functions canned from `gate_status` as `gp3_evaluate_gate` does.
import json as _ps14_json  # noqa: E402


def ps14_local_review_audit(repo_root, state, work_item_id, stage, *, feedback_text, feedback_path, seam=None,
                            setup=None):
    if seam == "@native":
        _gp2_setup(setup)
        return ws.local_review_audit(Path(repo_root), state, work_item_id, stage, feedback_text=feedback_text,
                                     feedback_path=feedback_path)
    with _ps3_seam(seam):
        return ws.local_review_audit(Path(repo_root), state, work_item_id, stage, feedback_text=feedback_text,
                                     feedback_path=feedback_path)


def ps14_policy_ledger_inputs(entry):
    return _ps14_json.dumps(ws._policy_ledger_inputs(entry), indent=2)


def ps14_build_policy_evidence(repo_root, state, evaluation, *, now):
    return _ps14_json.dumps(ws.build_policy_evidence(Path(repo_root), state, evaluation, now=now), indent=2)


def ps14_gate_satisfied_by_trailer(record):
    return ws.gate_satisfied_by_trailer(record)


def ps14_build_policy_approval_record(repo_root, state, work_item_id, stage, *, now, gate_status=None, setup=None):
    _gp2_setup(setup)
    with _gp3_gate_status(gate_status):
        return _ps14_json.dumps(ws.build_policy_approval_record(Path(repo_root), state, work_item_id, stage,
                                                                now=now), indent=2)


def ps14_assert_policy_still_satisfied(repo_root, state, work_item_id, stage, record, gate_status=None, setup=None):
    _gp2_setup(setup)
    with _gp3_gate_status(gate_status):
        return ws.assert_policy_still_satisfied(Path(repo_root), state, work_item_id, stage, record)


def ps14_create_remediation_child_work_item(state, config, *, parent_work_item_id, plan_path, registry_path,
                                            base_commit, now):
    new_state, child_id = ws.create_remediation_child_work_item(
        state, config, parent_work_item_id=parent_work_item_id, plan_path=plan_path,
        registry_path=registry_path, base_commit=base_commit, now=now)
    return {"child_id": child_id, "state": _ps14_json.dumps(new_state, indent=2)}


def ps14_mark_pr_key_applied(state, work_item_id, key, now):
    new_state = ws.mark_pr_key_applied(state, work_item_id, key, now)
    return {"same": new_state is state, "state": _ps14_json.dumps(new_state, indent=2)}
