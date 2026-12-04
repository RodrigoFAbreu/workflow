"""Python-side wrappers for function cases whose Workflow function takes a
type JSON cannot carry (a `Path`). Resolved by `py_call.py` through the
adapters directory; each wrapper only converts its arguments and calls the
real function, nothing else."""
from pathlib import Path

import workflow_state


def state_load(path):
    """`workflow_state._load_json(Path(path))`; `path` is relative to the case's cwd."""
    return workflow_state._load_json(Path(path))


# --- workflow_fingerprint (port step 2a) -------------------------------------
# Arguments or results JSON cannot carry: a `Path` result becomes `str`, a
# `bytes` argument travels as a Latin-1 string (one character per byte).

import tempfile  # noqa: E402

import workflow_fingerprint as fp  # noqa: E402


def _b(text):
    return text.encode("latin-1")


def fp_naming_work_item(work_item_id, declaration, raised):
    """Raise `raised` ({class, message, path, stage}) inside `naming_work_item`; answer what comes out."""
    cls = getattr(fp, raised["class"])
    try:
        with fp.naming_work_item(work_item_id, declaration):
            if raised["class"] == "UnclassifiedPathError":
                raise cls(raised["message"], raised.get("path"), raised.get("stage"))
            raise cls(raised["message"])
    except Exception as exc:  # noqa: BLE001
        return {
            "class": type(exc).__name__, "message": str(exc),
            "path": getattr(exc, "path", None), "stage": getattr(exc, "stage", None),
        }


def fp_artifacts_path_for_work_item(work_item_id):
    return str(fp.artifacts_path_for_work_item(work_item_id))


def fp_resolve_plan_review_inputs_dir(repo_root, work_item_id):
    return str(fp.resolve_plan_review_inputs_dir(Path(repo_root), work_item_id))


def fp_plan_stage_staging_paths(repo_root, work_item_id, token):
    return {k: str(v) for k, v in fp.plan_stage_staging_paths(repo_root, work_item_id, token).items()}


def fp_pin_dir_for_work_item(repo_root, work_item_id):
    return str(fp._pin_dir_for_work_item(Path(repo_root), work_item_id))


def fp_stage_baseline_root(repo_root, work_item_id):
    return str(fp._stage_baseline_root(repo_root, work_item_id))


def fp_stage_baseline_role_dir(repo_root, work_item_id, role):
    return str(fp._stage_baseline_role_dir(repo_root, work_item_id, role))


def fp_split_lines_preserve_trailing(content):
    lines, trailing = fp._split_lines_preserve_trailing(_b(content))
    return [[x.decode("latin-1") for x in lines], trailing]


def fp_join_lines_preserve_trailing(lines, had_trailing_nl):
    return fp._join_lines_preserve_trailing([_b(x) for x in lines], had_trailing_nl)


def fp_normalize_changed_files_header(content):
    return fp._normalize_changed_files_header(_b(content))


def fp_strip_manifest_self_reference(content):
    return fp._strip_manifest_self_reference(_b(content))


def fp_reject_foreign_bundle_id_field(rel, content):
    return fp._reject_foreign_bundle_id_field(rel, _b(content))


def fp_compute_bundle_id_files(files, manifest_content_override=None):
    """The real `compute_bundle_id` over a scratch directory holding `files`."""
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch) / "bundle"
        root.mkdir()
        for spec in files:
            path = root / spec["rel"]
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(_b(spec["content"]))
            path.chmod(0o755 if spec.get("executable") else 0o644)
        override = None if manifest_content_override is None else _b(manifest_content_override)
        digest, entries = fp.compute_bundle_id(root, manifest_content_override=override)
        return [digest, entries]


def _section(section):
    if isinstance(section, str):
        return section
    return {**section, "diff": _b(section["diff"])}


def fp_render_section(role, section):
    return b"".join(fp._render_section(role, _section(section))).decode("latin-1")


def fp_render_changes_since_review(work_item_id, stage, current_id, current_revision, sections):
    return fp._render_changes_since_review(
        work_item_id=work_item_id, stage=stage, current_id=current_id, current_revision=current_revision,
        sections=[(role, _section(body)) for role, body in sections],
    ).decode("latin-1")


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


# --- workflow_fingerprint file IO without git (port step 2b-i) ---------------
# `repo_root` and directories are strings relative to the case's working
# directory; a `Path` result becomes `str`.

import os  # noqa: E402
import types  # noqa: E402


def fp_literal_pathspec_env(extra):
    """Put `extra` in the environment, call it; answer the sorted keys and the values of `extra`."""
    os.environ.update(extra)
    env = fp.literal_pathspec_env()
    return {"keys": sorted(env), "extra": {k: env.get(k) for k in extra}}


def fp_validate_repo_relative_file(repo_root, field_name, value):
    return str(fp._validate_repo_relative_file(Path(repo_root), field_name, value))


def fp_resolve_bundle_dir(repo_root, work_item_id, stage=None):
    return str(fp.resolve_bundle_dir(Path(repo_root), work_item_id, stage=stage))


def fp_load_feedback_layout_work_items(repo_root):
    return fp._load_feedback_layout_work_items(Path(repo_root))


def fp_resolve_feedback_layout(repo_root, work_item_id):
    return fp.resolve_feedback_layout(Path(repo_root), work_item_id)


def fp_resolve_feedback_dir(repo_root, work_item_id):
    return str(fp.resolve_feedback_dir(Path(repo_root), work_item_id))


def fp_ensure_feedback_dir(repo_root, work_item_id):
    return str(fp.ensure_feedback_dir(Path(repo_root), work_item_id))


def fp_resolve_feedback_path_contract(repo_root, work_item_id):
    return fp.resolve_feedback_path_contract(Path(repo_root), work_item_id)


def fp_resolve_functional_review_consumed_marker_path(repo_root, work_item_id):
    return str(fp.resolve_functional_review_consumed_marker_path(Path(repo_root), work_item_id))


def fp_snapshot_directory_file_hashes(directory):
    return fp._snapshot_directory_file_hashes(Path(directory))


def fp_verify_relocation_file_set_complete(source_snapshot, dest_dir):
    return fp.verify_relocation_file_set_complete(source_snapshot, Path(dest_dir))


def fp_relocate_flat_bundle_to_scoped_layout(repo_root, work_item_id):
    return fp.relocate_flat_bundle_to_scoped_layout(Path(repo_root), work_item_id)


def fp_resolve_rejected_marker_path(repo_root, work_item_id):
    return str(fp.resolve_rejected_marker_path(Path(repo_root), work_item_id))


def fp_assert_bundle_not_rejected(repo_root, work_item_id):
    return fp.assert_bundle_not_rejected(Path(repo_root), work_item_id)


def fp_withdraw_bundle(repo_root, work_item_id, reason):
    """`uuid.uuid4().hex` is the counter 1, 2, ... as 32 hex digits (D-005); the Rust side is `SequenceIds`."""
    counter = iter(range(1, 1 << 30))
    fp.uuid = types.SimpleNamespace(
        uuid4=lambda: types.SimpleNamespace(hex="%032x" % next(counter))
    )
    return str(fp.withdraw_bundle(Path(repo_root), work_item_id, reason))


def fp_clear_rejected_marker_if_present(repo_root, work_item_id):
    return fp.clear_rejected_marker_if_present(Path(repo_root), work_item_id)


def fp_after_mkdir(dirs, func, args):
    """Create the (possibly empty) directories an input tree cannot hold, then run the named wrapper."""
    for d in dirs:
        os.makedirs(d, exist_ok=True)
    return globals()["fp_" + func.lstrip("_")](*args)
