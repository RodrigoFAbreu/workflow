"""Parity wrappers: review-round and manual-verdict helpers of workflow_state (port slice 3c-3).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state
from wrappers._common import _counter_uuid, _ps3_seam


# --- review-round and manual-verdict helpers of workflow_state (port slice 3c-3) -------------
# `repo_root` travels as `str`. The two review-content computations that no earlier step ported
# (`fingerprint.compute_review_content_id_plan_stage_for_work_item` and
# `approval_review_content_id`) and the gate policy (`gate_policy.effective_policy`,
# `gate_policy.gate_mode`, the Controller lane's module) are canned from a `seam` object:
# `plan_id`, `impl_id`, `effective`, `mode` are each the value the call answers or
# `{"raise": [class, message]}`; without `mode` the real `gate_mode` answers (ported in slice
# GP-1). An in-place writer answers the work item it changed.
import contextlib  # noqa: E402
import copy  # noqa: E402
import io  # noqa: E402


def ps3_count_review_round(work_item, stage, role):
    workflow_state._count_review_round(work_item, stage, role)
    return work_item


def ps3_write_consumed_plan_review_binding(work_item, review_content_id, plan_revision, now):
    workflow_state._write_consumed_plan_review_binding(
        work_item, review_content_id=review_content_id, plan_revision=plan_revision, now=now)
    return work_item


def ps3_join_advisories(advisories):
    return workflow_state._join_advisories(*advisories)


def ps3_review_stage_gate_context(repo_root, state, work_item_id, stage, seam):
    with _ps3_seam(seam):
        return workflow_state.review_stage_gate_context(Path(repo_root), state, work_item_id, stage)


def ps3_review_stage_audit(repo_root, state, work_item_id, stage, verdict_text, run_ref, seam):
    with _ps3_seam(seam):
        return workflow_state.review_stage_audit(
            Path(repo_root), state, work_item_id, stage, verdict_text, run_ref=run_ref)


def ps3_read_review_feedback(repo_root, work_item_id):
    return workflow_state.read_review_feedback(Path(repo_root), work_item_id)


def ps3_compute_fresh_plan_review_content_id(repo_root, work_item_id, seam):
    with _ps3_seam(seam):
        return workflow_state.compute_fresh_plan_review_content_id(Path(repo_root), work_item_id)


def ps3_verify_plan_review_bundle(repo_root, work_item_id, state, seam):
    with _ps3_seam(seam):
        return workflow_state.verify_plan_review_bundle(Path(repo_root), work_item_id, state=state)


def ps3_verify_implementation_review_bundle(repo_root, work_item_id, state, seam):
    with _ps3_seam(seam):
        return workflow_state.verify_implementation_review_bundle(Path(repo_root), work_item_id, state=state)


def ps3_plan_review_publication_status(repo_root, state, work_item_id, seam):
    """The dict, with the private `_error` exception as `[class, message]` (or `null`)."""
    with _ps3_seam(seam):
        status = workflow_state.plan_review_publication_status(Path(repo_root), state, work_item_id)
    if "_error" in status:
        exc = status["_error"]
        status["_error"] = None if exc is None else [type(exc).__name__, str(exc)]
    return status


def ps3_assert_plan_review_bundle_bound(repo_root, work_item_id, state, seam):
    with _ps3_seam(seam):
        return workflow_state.assert_plan_review_bundle_bound(Path(repo_root), work_item_id, state=state)


def ps3_two_stage_manual_verdict_guards(repo_root, state, work_item_id, stage, verdict_text, fields, seam):
    with _ps3_seam(seam):
        return workflow_state._two_stage_manual_verdict_guards(
            Path(repo_root), state, work_item_id, stage=stage, verdict_text=verdict_text, fields=fields)


def ps3_record_manual_stage_baseline(repo_root, work_item_id, new_state, stage, status, review_content_id,
                                     bundle_id, verdict_text, now):
    _counter_uuid()
    return workflow_state._record_manual_stage_baseline(
        Path(repo_root), work_item_id, new_state, stage=stage, status=status,
        review_content_id=review_content_id, bundle_id=bundle_id, verdict_text=verdict_text, now=now)
