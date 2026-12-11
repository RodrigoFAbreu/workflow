"""Parity wrappers: pure state helpers of workflow_state, step 5e's first-needed ones (port slice 3c-2).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state


# --- pure state helpers of workflow_state, step 5e's first-needed ones (port slice 3c-2) ----
# `repo_root` and paths are strings relative to the case's working directory; a `Path` result
# becomes `str`.


def ps_parse_reconciliation_table_working_tree(repo_root, plan_path=None):
    if plan_path is None:
        return workflow_state._parse_reconciliation_table_working_tree(Path(repo_root))
    return workflow_state._parse_reconciliation_table_working_tree(Path(repo_root), plan_path=plan_path)


def ps_path_marker(path):
    return workflow_state._path_marker(Path(path))


def ps_read_json_from_working_tree(repo_root, rel_path):
    return workflow_state._read_json_from_working_tree(Path(repo_root), rel_path)


def ps_reconciliation_evidence_by_item(repo_root, work_item_id):
    return workflow_state._reconciliation_evidence_by_item(Path(repo_root), work_item_id)


def ps_state_file_digest(repo_root):
    return workflow_state._state_file_digest(Path(repo_root))


def ps_unrecorded_local_amendment(repo_root, work_item_id, witness):
    return workflow_state._unrecorded_local_amendment(Path(repo_root), work_item_id, witness)


def ps_finding_dispositions_path(work_item_id):
    return str(workflow_state.finding_dispositions_path(work_item_id))


def ps_finding_dispositions_record_path(work_item_id):
    return str(workflow_state.finding_dispositions_record_path(work_item_id))


def ps_finding_dispositions_report(repo_root, state, work_item_id):
    return workflow_state.finding_dispositions_report(Path(repo_root), state, work_item_id)


def ps_read_finding_dispositions(repo_root, work_item_id):
    return workflow_state.read_finding_dispositions(Path(repo_root), work_item_id)


def ps_render_finding_dispositions(repo_root, state, work_item_id):
    return workflow_state.render_finding_dispositions(Path(repo_root), state, work_item_id)


def ps_write_finding_dispositions_record(repo_root, state, work_item_id):
    return [str(p) for p in workflow_state.write_finding_dispositions_record(Path(repo_root), state, work_item_id)]
