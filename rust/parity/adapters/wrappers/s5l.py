"""Parity wrappers: slice 5l: the legacy work items and the stage-key migration (ps10_*).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
import workflow_state as ws


# --- slice 5l: the legacy work items and the stage-key migration (ps10_*) --------------------------
import json as _ps10_json  # noqa: E402


def ps10_import_legacy_work_item(state, *, work_item_id, plan_path, registry_path, base_commit,
                                 reviewed_content_commit, approved_review_content_id, legacy_evidence,
                                 user_confirmation, now):
    return _ps10_json.dumps(ws.import_legacy_work_item(
        state, work_item_id=work_item_id, plan_path=plan_path, registry_path=registry_path,
        base_commit=base_commit, reviewed_content_commit=reviewed_content_commit,
        approved_review_content_id=approved_review_content_id, legacy_evidence=legacy_evidence,
        user_confirmation=user_confirmation, now=now), indent=2)


def ps10_retire_legacy_work_item(state, work_item_id, now, user_confirmation):
    return _ps10_json.dumps(ws.retire_legacy_work_item(state, work_item_id, now, user_confirmation), indent=2)


def ps10_migrate_plan_review_stage_keys(state):
    return _ps10_json.dumps(ws.migrate_plan_review_stage_keys(state), indent=2)
