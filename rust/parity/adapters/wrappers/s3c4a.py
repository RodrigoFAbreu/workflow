"""Parity wrappers: approval, registry, checkpoint and anchor helpers of workflow_state (port slice 3c-4a).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state
from wrappers._common import _ps3_seam


# --- approval, registry, checkpoint and anchor helpers of workflow_state (port slice 3c-4a) ---
# `repo_root` and `artifacts_path` travel as `str` and become a `Path`. The gate policy is canned
# from a `seam` object as in slice 3c-3 (`effective`, `mode`); `gate_policy.reviewer_family` is the
# real function. A function with a tuple result answers it as a JSON list.


def ps4_approval_review_content_id(repo_root, stage, base_commit, work_item_type, work_item_id,
                                   artifacts_path, head="HEAD"):
    return workflow_state.approval_review_content_id(
        Path(repo_root), stage=stage, base_commit=base_commit, work_item_type=work_item_type,
        work_item_id=work_item_id, head=head, artifacts_path=Path(artifacts_path))


def ps4_verify_post_approval_manifest_match(repo_root, work_item, stage, base_commit, commit,
                                            expected_review_content_id=None):
    return workflow_state.verify_post_approval_manifest_match(
        Path(repo_root), work_item, stage=stage, base_commit=base_commit, commit=commit,
        expected_review_content_id=expected_review_content_id)


def ps4_assert_committed_plan_approval_closure(repo_root, commit, review_content_manifest, removal_paths):
    return workflow_state.assert_committed_plan_approval_closure(
        Path(repo_root), commit, review_content_manifest=review_content_manifest,
        removal_paths=removal_paths)


def ps4_resolve_own_registry_completion_status(repo_root, work_item):
    return workflow_state.resolve_own_registry_completion_status(Path(repo_root), work_item)


def ps4_load_authoritative_registry_or_none(repo_root, work_item, require_plan_approval_coverage=True):
    return workflow_state._load_authoritative_registry_or_none(
        Path(repo_root), work_item, require_plan_approval_coverage=require_plan_approval_coverage)


def ps4_assert_registry_covered_by_current_plan_approval(repo_root, work_item, registry_path):
    return workflow_state._assert_registry_covered_by_current_plan_approval(
        Path(repo_root), work_item, registry_path)


def ps4_resume_implementation_state(state, repo_root, work_item_id, now, user_confirmation):
    return workflow_state.resume_implementation_state(
        state, Path(repo_root), work_item_id, now, user_confirmation)


def ps4_assert_ingest_reviewer_model_admissible(repo_root, state, work_item_id, stage, verdict,
                                                verdict_text, seam):
    with _ps3_seam(seam):
        return workflow_state.assert_ingest_reviewer_model_admissible(
            Path(repo_root), state, work_item_id, stage=stage, verdict=verdict, verdict_text=verdict_text)
