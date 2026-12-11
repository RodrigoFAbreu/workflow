"""Parity wrappers: slice 5q: the plan-revision publication (ps15_*).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
import workflow_state as ws
import json


# --- slice 5q: the plan-revision publication (ps15_*) ----------------------------------------------
def _ps15_same(new_state, state):
    import json
    return {"same": new_state is state, "state": json.dumps(new_state, indent=2)}


def ps15_publish_plan_revision(state, work_item_id, plan_revision, now, **kwargs):
    return _ps15_same(ws.publish_plan_revision(state, work_item_id, plan_revision, now, **kwargs), state)


def ps15__publish_plan_revision_two_stage(state, work_item_id, plan_revision, now, *, review_content_id):
    return _ps15_same(ws._publish_plan_revision_two_stage(
        state, work_item_id, plan_revision, now, review_content_id=review_content_id), state)
