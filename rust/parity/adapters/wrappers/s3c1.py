"""Parity wrappers: pure state helpers of workflow_state (port slice 3c-1).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state


# --- pure state helpers of workflow_state (port slice 3c-1) --------------------
# A `Path` argument or result travels as `str`, `bytes` as a Latin-1 string, a `frozenset`
# result as a sorted list; every wrapper only converts and calls the real function.


def ps_build_verifier_driver(scratch_dir, entry_module, conformance_name, repo_root, commit, module_names):
    return workflow_state._build_verifier_driver(
        Path(scratch_dir), entry_module, conformance_name, Path(repo_root), commit, module_names)


def ps_close_plan_approval_owner_progress(repo_root, owner_token):
    return workflow_state._close_plan_approval_owner_progress(Path(repo_root), owner_token)


def ps_git_blob_sha1(data):
    return workflow_state._git_blob_sha1(data.encode("latin-1"))


def ps_parse_state_bytes(raw, where):
    return workflow_state._parse_state_bytes(raw.encode("latin-1"), where)


def ps_plain_command_state(repo_root, work_item_id):
    return workflow_state._plain_command_state(Path(repo_root), work_item_id)


def ps_require_state_revision_step(commit, before_item, after_item, error):
    return workflow_state._require_state_revision_step(
        commit, before_item, after_item, getattr(workflow_state, error))


def ps_validate_claim(path, data, work_item_id):
    return workflow_state._validate_claim(Path(path), data, work_item_id)


def ps_validate_witness(path, data, work_item_id):
    return workflow_state._validate_witness(Path(path), data, work_item_id)


def ps_legal_committed_phases(governing_workflow_version):
    return sorted(workflow_state.bundle_generation_recovered_role_legal_committed_phases(
        governing_workflow_version))


def _ps_path_args(repo_root, path):
    return (Path(repo_root),) if path is None else (Path(repo_root), Path(path))


def ps_close_plan_approval_journal(repo_root, path=None):
    return workflow_state.close_plan_approval_journal(*_ps_path_args(repo_root, path))


def ps_identity_document_lock_path(repo_root, path=None):
    return str(workflow_state.identity_document_lock_path(*_ps_path_args(repo_root, path)))


def ps_plan_approval_journal_path(repo_root, path=None):
    return str(workflow_state.plan_approval_journal_path(*_ps_path_args(repo_root, path)))


def ps_ledger_status_path_for_work_item(work_item_id):
    return str(workflow_state.ledger_status_path_for_work_item(work_item_id))


def ps_wf8c_evidence_path_for_work_item(work_item_id):
    return str(workflow_state.wf8c_evidence_path_for_work_item(work_item_id))
