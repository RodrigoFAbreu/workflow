"""Parity wrappers: slice 5o: the implementation-review recording and the provenance recovery (ps13_*).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
import workflow_state as ws
import json


# --- slice 5o: the implementation-review recording and the provenance recovery (ps13_*) ----------
def ps13_record_bundle_generation(state, work_item_id, **kwargs):
    import json
    return json.dumps(ws.record_bundle_generation(state, work_item_id, **kwargs), indent=2)


def ps13_enter_applying_review_feedback(state, work_item_id, now):
    import json
    return json.dumps(ws.enter_applying_review_feedback(state, work_item_id, now), indent=2)


def ps13_validate_implementation_provenance_recovery_confirmation(text, *, work_item_id, superseded_commit):
    return ws.validate_implementation_provenance_recovery_confirmation(
        text, work_item_id=work_item_id, superseded_commit=superseded_commit)


def ps13_apply_implementation_provenance_recovery(state, work_item_id, now):
    import json
    return json.dumps(ws.apply_implementation_provenance_recovery(state, work_item_id, now), indent=2)


def ps13_validate_local_implementation_review_preconditions(work_item):
    return ws.validate_local_implementation_review_preconditions(work_item)


def ps13_record_local_implementation_review(state, work_item_id, **kwargs):
    import json
    new_state = ws.record_local_implementation_review(state, work_item_id, **kwargs)
    return {"same": new_state is state, "state": json.dumps(new_state, indent=2)}
