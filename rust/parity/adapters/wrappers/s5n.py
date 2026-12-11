"""Parity wrappers: slice 5n: the local plan-review recording and the plan-review bundle binding (ps12_*).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
from wrappers._common import _ps3_seam


# --- slice 5n: the local plan-review recording and the plan-review bundle binding (ps12_*) -------
import json as _ps12_json  # noqa: E402


def _ps12_same(new_state, state):
    return {"same": new_state is state, "state": _ps12_json.dumps(new_state, indent=2)}


def ps12_validate_local_plan_review_preconditions(work_item):
    return ws.validate_local_plan_review_preconditions(work_item)


def ps12_record_local_plan_review(state, work_item_id, *, verdict, bundle_id, review_content_id, round, now,
                                  audit=None, verdict_text=None):
    return _ps12_same(ws.record_local_plan_review(
        state, work_item_id, verdict=verdict, bundle_id=bundle_id, review_content_id=review_content_id,
        round=round, now=now, audit=audit, verdict_text=verdict_text), state)


def ps12_transition_to_awaiting_local_plan_review(state, work_item_id, now):
    return ws.transition_to_awaiting_local_plan_review(state, work_item_id, now)


def ps12__plan_review_remedy_rerun(command, work_item_id):
    return ws._plan_review_remedy_rerun(command, work_item_id)


def ps12_assert_plan_review_entry_phase(work_item, work_item_id, *, command):
    return ws.assert_plan_review_entry_phase(work_item, work_item_id, command=command)


def ps12__plan_review_binding_for_write(work_item, work_item_id):
    return ws._plan_review_binding_for_write(work_item, work_item_id)


def ps12__assert_not_consumed(work_item, record, work_item_id, review_content_id, plan_revision):
    return ws._assert_not_consumed(work_item, record, work_item_id, review_content_id, plan_revision)


def ps12__plan_amendment_is_open(work_item):
    return ws._plan_amendment_is_open(work_item)


def ps12_ensure_plan_review_binding_marker(state, work_item_id, now):
    return _ps12_same(ws.ensure_plan_review_binding_marker(state, work_item_id, now), state)


def ps12_bind_plan_review_bundle(state, work_item_id, *, binding, now):
    return _ps12_same(ws.bind_plan_review_bundle(state, work_item_id, binding=binding, now=now), state)


def ps12_withdraw_plan_review(state, work_item_id, now):
    return _ps12_json.dumps(ws.withdraw_plan_review(state, work_item_id, now), indent=2)


def ps12_assert_plan_review_withdrawal_allowed(repo_root, work_item_id, *, explicit_id):
    return ws.assert_plan_review_withdrawal_allowed(Path(repo_root), work_item_id, explicit_id=explicit_id)


def ps12_validate_local_plan_review_preconditions_bound(repo_root, work_item, seam):
    with _ps3_seam(seam):
        return ws.validate_local_plan_review_preconditions_bound(Path(repo_root), work_item)
