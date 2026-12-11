"""Parity wrappers: slice 5m: the approval basis and the technical-approval transitions (ps11_*).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
import workflow_state as ws


# --- slice 5m: the approval basis and the technical-approval transitions (ps11_*) ----------------
import json as _ps11_json  # noqa: E402


def ps11_validate_user_confirmation(text, *, work_item_id, stage):
    return ws.validate_user_confirmation(text, work_item_id=work_item_id, stage=stage)


def ps11_resolve_approval_basis(**kwargs):
    return ws.resolve_approval_basis(**kwargs)


def ps11_resolve_policy_approval_basis(state, work_item_id, stage, evaluation):
    return ws.resolve_policy_approval_basis(state, work_item_id, stage, evaluation)


def ps11_record_technical_review_block_pin(state, work_item_id, *, bundle_id, review_content_id, now):
    new_state = ws.record_technical_review_block_pin(
        state, work_item_id, bundle_id=bundle_id, review_content_id=review_content_id, now=now)
    return {"same": new_state is state, "state": _ps11_json.dumps(new_state, indent=2)}


def ps11_apply_technical_approval(state, work_item_id, record, now):
    return _ps11_json.dumps(ws.apply_technical_approval(state, work_item_id, record, now), indent=2)


def ps11_mark_technical_approval_stale(state, work_item_id, now):
    return _ps11_json.dumps(ws.mark_technical_approval_stale(state, work_item_id, now), indent=2)
