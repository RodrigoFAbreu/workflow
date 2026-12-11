"""Parity wrappers: step 6, slice P5b-1: the apply-review-feedback binding (p5b1_*).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
import workflow_protocol as protocol
import argparse as _argparse
from wrappers._common import _p5b1_make_entries, _p5b1_remove_entries, _protocol_error_view


# --- step 6, slice P5b-1: the apply-review-feedback binding (p5b1_*) ------------------------------


def p5b1_assert_apply_plan_review_feedback(work_item, work_item_id, *, feedback_content, publication_status):
    return ws.assert_apply_plan_review_feedback(
        work_item, work_item_id, feedback_content=feedback_content, publication_status=publication_status)


def p5b1__apply_review_bundle_dir(repo_root, work_item_id, stage):
    return ws._apply_review_bundle_dir(Path(repo_root), work_item_id, stage).as_posix()


def p5b1_apply_review_feedback_binding_selection(repo_root, work_item, work_item_id, *, stage, feedback_content):
    return ws.apply_review_feedback_binding_selection(
        Path(repo_root), work_item, work_item_id, stage=stage, feedback_content=feedback_content)


def p5b1_assert_apply_review_feedback_binding(repo_root, work_item, work_item_id, *, stage, feedback_content,
                                              setup_entries=None):
    made = _p5b1_make_entries(setup_entries)
    try:
        return ws.assert_apply_review_feedback_binding(
            Path(repo_root), work_item, work_item_id, stage=stage, feedback_content=feedback_content)
    except Exception as exc:  # noqa: BLE001
        return {"raised": "%s: %s" % (type(exc).__name__, exc), "binding": getattr(exc, "binding", "@unset"),
                "bundle_id": getattr(exc, "bundle_id", "@unset")}
    finally:
        _p5b1_remove_entries(made)


def p5b1__content_bound_apply_review_feedback(repo_root, work_item, work_item_id, *, stage, feedback_content,
                                              setup_entries=None):
    made = _p5b1_make_entries(setup_entries)
    try:
        return ws._content_bound_apply_review_feedback(
            Path(repo_root), work_item, work_item_id, stage=stage, feedback_content=feedback_content)
    finally:
        _p5b1_remove_entries(made)


# Step 6, slice P6. The comparison uses the protocol-error view of slice P2.
def _p6_call(call):
    try:
        return call()
    except protocol.ProtocolError as exc:
        return _protocol_error_view(exc)


def p6_read_decision(path, *, setup_entries=None):
    made = _p5b1_make_entries(setup_entries)
    try:
        return _p6_call(lambda: protocol.read_decision(path))
    finally:
        _p5b1_remove_entries(made)


def p6_validate_decision(decision):
    return _p6_call(lambda: protocol.validate_decision(decision))


def p6_reconcile(repo_root, decision, *, work_item_id=None):
    return _p6_call(lambda: protocol.reconcile(Path(repo_root), decision, work_item_id=work_item_id))


def p6_op_reconcile(repo_root, path, *, work_item_id=None):
    args = _argparse.Namespace(decision=path, work_item=work_item_id)
    return _p6_call(lambda: protocol.op_reconcile(Path(repo_root), args))


def p6_classify(repo_root, decision, *, action_id, allowed, disposition, progress, reasons):
    """Probe the classifier when the available real rows cannot emit a gate."""
    decide = protocol.decide
    proof = protocol._same_phase_proof
    edge = protocol.EDGES[action_id]

    def next_with_disposition(*args, **kwargs):
        return dict(decide(*args, **kwargs), disposition=disposition)

    try:
        protocol.EDGES[action_id] = dict(edge, allowed_results=allowed)
        decision = dict(decision, action=dict(decision["action"], allowed_results=allowed))
        protocol.decide = next_with_disposition
        protocol._same_phase_proof = lambda *args: progress
        result = p6_reconcile(repo_root, decision)
        assert not reasons or result["invalid_reasons"] == reasons
        return {key: result[key] for key in ("class", "invalid_reasons")}
    finally:
        protocol.EDGES[action_id] = edge
        protocol.decide = decide
        protocol._same_phase_proof = proof
