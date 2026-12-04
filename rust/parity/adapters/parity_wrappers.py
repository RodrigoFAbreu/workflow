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


# --- workflow_state git transitions (port step 5a) ---------------------------
# `repo_root`-like arguments become `Path`; a set result becomes the sorted list;
# bytes travel as {"b64": ...}.

import base64  # noqa: E402
import os  # noqa: E402

import workflow_state as ws  # noqa: E402


def _bytes(value):
    return base64.b64decode(value["b64"])


def g5a_first_parent_commits_ordered(repo_root, head="HEAD"):
    return ws._first_parent_commits_ordered(Path(repo_root), head)


def g5a_checkpoint_commit_claims_complete(repo_root, commit, checkpoint_id, work_item_id):
    return ws._checkpoint_commit_claims_complete(Path(repo_root), commit, checkpoint_id, work_item_id)


def g5a_git_path_set(args, repo_root):
    return sorted(ws._git_path_set(args, Path(repo_root)))


def g5a_verify_committed_blob_sha256(repo_root, commit, rel_path, expected_sha256):
    return ws.verify_committed_blob_sha256(Path(repo_root), commit, rel_path, expected_sha256)


def g5a_rollback_plan_approval_write(repo_root, state_path, pre_write_bytes, *, commit_created):
    return ws.rollback_plan_approval_write(
        Path(repo_root), Path(state_path), _bytes(pre_write_bytes), commit_created=commit_created)


def g5a_verify_committed_plan_approval_state_blob(repo_root, commit, expected_sha256, **kwargs):
    return ws.verify_committed_plan_approval_state_blob(Path(repo_root), commit, expected_sha256, **kwargs)


def g5a_materialize_plan_approval_state(repo_root, commit, expected_sha256, **kwargs):
    return ws.materialize_plan_approval_state(Path(repo_root), commit, expected_sha256, **kwargs)


def g5a_git_identity(repo_root):
    return ws._git_identity(Path(repo_root))


def g5a_origination_reference_commits(repo_root, state_rel_path):
    return ws.origination_reference_commits(Path(repo_root), state_rel_path)


def g5a_worktree_git_dir(repo_root):
    return ws._worktree_git_dir(Path(repo_root))


def g5a_committed_checkpoint_status(repo_root, work_item_id, checkpoint_id, **kwargs):
    return ws.committed_checkpoint_status(Path(repo_root), work_item_id, checkpoint_id, **kwargs)


def g5a_registered_worktrees(repo_root):
    return ws.registered_worktrees(Path(repo_root))


def g5a_workflow_release_version_key(version):
    return ws.workflow_release_version_key(version)


def g5a_committed_blob(cwd, rev, rel_path):
    return ws._committed_blob(Path(cwd), rev, rel_path)


def g5a_rev_sha(cwd, rev):
    return ws._rev_sha(Path(cwd), rev)


def g5a_symbolic_head_branch(cwd):
    return ws._symbolic_head_branch(Path(cwd))


def g5a_find_probed_worktree(probe, root, git_dir):
    return ws._find_probed_worktree(probe, root, git_dir)


def g5a_dirty_paths(repo_root):
    return sorted(ws._dirty_paths(Path(repo_root)))


def g5a_changed_paths_between(repo_root, base, head):
    return sorted(ws._changed_paths_between(Path(repo_root), base, head))


def g5a_activation_event_description(repo_root, event):
    return ws._activation_event_description(Path(repo_root), tuple(event))


def g5a_ls_tree_at_commit(repo_root, commit, prefix):
    return ws._ls_tree_at_commit(Path(repo_root), commit, prefix)


def g5a_load_and_run_named_test(repo_root, test_id):
    return ws._load_and_run_named_test(Path(os.path.abspath(repo_root)), test_id)


def g5a_highest_missing_test_item(repo_root, commit, **kwargs):
    return ws._highest_missing_test_item(Path(repo_root), commit, **kwargs)


def g5a_git_show_json_at_commit(repo_root, commit, rel_path):
    return ws._git_show_json_at_commit(Path(repo_root), commit, rel_path)


def g5a_git_ls_tree_blobs(scratch_dir, commit):
    return ws._git_ls_tree_blobs(Path(scratch_dir), commit)


def g5a_run_named_test_in_scratch(scratch_dir, test_id):
    return ws._run_named_test_in_scratch(Path(os.path.abspath(scratch_dir)), test_id)


def g5a_materialize_census(scratch_dir, repo_root, census):
    return ws._materialize_census(Path(scratch_dir), Path(repo_root), census)


def g5a_run_verifier_driver(scratch_dir, driver_src, **kwargs):
    return ws._run_verifier_driver(Path(scratch_dir), driver_src, **kwargs)


def g5a_bundle_generation_record_chain_tip(repo_root, commit, value, candidates):
    return ws._bundle_generation_record_chain_tip(Path(repo_root), commit, value, candidates)


def g5a_work_item_field_diff(repo_root, commit, work_item_id):
    return sorted(ws._work_item_field_diff(Path(repo_root), commit, work_item_id), key=repr)


def g5a_forbidden_state_mutation(repo_root, commit, work_item_id):
    return ws._forbidden_state_mutation(Path(repo_root), commit, work_item_id)


def g5a_verify_legacy_branch_reconciliation(repo_root, **kwargs):
    return ws.verify_legacy_branch_reconciliation(Path(repo_root), **kwargs)


def g5a_discover_legacy_retirement_commit(repo_root, work_item_id, head="HEAD"):
    return ws.discover_legacy_retirement_commit(Path(repo_root), work_item_id, head)


def g5a_commit_top_level_diff(repo_root, commit):
    changed, before, after = ws._commit_top_level_diff(Path(repo_root), commit)
    return [sorted(changed, key=repr), before, after]


def g5a_assert_index_clean_apart_from_state(repo_root):
    return ws._assert_index_clean_apart_from_state(Path(repo_root))


def g5a_stage_state_for_commit(repo_root, scope):
    return ws._stage_state_for_commit(Path(repo_root), scope if isinstance(scope, str) else tuple(scope))


def g5a_head_sha(repo_root):
    return ws._head_sha(Path(repo_root))


def g5a_assert_staged_path_set_within(repo_root, expected_paths):
    return ws.assert_staged_path_set_within(Path(repo_root), expected_paths)


def g5a_assert_committed_path_set_matches(repo_root, commit, expected_paths):
    return ws.assert_committed_path_set_matches(Path(repo_root), commit, tuple(expected_paths))


# The index and HEAD after a git-mutating call (the harness snapshot leaves `.git` out):
# the call's own result, then `git ls-files -s` and `git rev-parse HEAD`.

import subprocess  # noqa: E402


def _after_state():
    def run(*argv):
        done = subprocess.run(["git", *argv], capture_output=True, text=True)
        return done.stdout
    return {"index": run("ls-files", "-s"), "head": run("rev-parse", "HEAD").strip()}


def g5a_stage_state_for_commit_probe(repo_root, scope):
    g5a_stage_state_for_commit(repo_root, scope)
    return _after_state()


def g5a_rollback_plan_approval_write_probe(repo_root, state_path, pre_write_bytes, *, commit_created):
    g5a_rollback_plan_approval_write(repo_root, state_path, pre_write_bytes, commit_created=commit_created)
    return _after_state()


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


# --- workflow_fingerprint manifest readers and bundle checks (port step 2b-iii) ---------------
# Paths are strings relative to the case's working directory; a `Path` result becomes `str`.


def fp_read_manifest_generation_metadata(manifest_path):
    return fp.read_manifest_generation_metadata(Path(manifest_path))


def fp_assert_stage_completeness(bundle_dir, stage, plan_revision=None, implementation_revision=None):
    return fp.assert_stage_completeness(
        Path(bundle_dir), stage,
        plan_revision=plan_revision, implementation_revision=implementation_revision,
    )


def fp_assert_test_results_consistent_with_plan_review_request(bundle_dir, plan_revision, generation_head):
    return fp.assert_test_results_consistent_with_plan_review_request(
        Path(bundle_dir), plan_revision, generation_head,
    )


def fp_compute_bundle_id(bundle_dir, manifest_content_override=None):
    """The override travels as a Latin-1 string (one character per byte); answers `[digest, entries]`."""
    over = None if manifest_content_override is None else manifest_content_override.encode("latin-1")
    digest, entries = fp.compute_bundle_id(Path(bundle_dir), manifest_content_override=over)
    return [digest, entries]


def fp_read_manifest_binding_fields(manifest_path):
    return fp._read_manifest_binding_fields(Path(manifest_path))


def fp_assert_manifest_binding_agrees(manifest_path, work_item_id, base_commit):
    return fp._assert_manifest_binding_agrees(
        Path(manifest_path), work_item_id=work_item_id, base_commit=base_commit,
    )


def fp_read_manifest_identifiers(manifest_path):
    return fp.read_manifest_identifiers(Path(manifest_path))


def fp_read_plan_stage_manifest_fields(manifest_path):
    return fp.read_plan_stage_manifest_fields(Path(manifest_path))


def fp_read_plan_stage_manifest_base_commit(manifest_path):
    return fp.read_plan_stage_manifest_base_commit(Path(manifest_path))


def fp_read_plan_stage_manifest_protected_paths(manifest_path):
    """A frozenset's order follows the hash seed (`DIV-HASH-SEED-ORDER`): answer it sorted."""
    result = fp.read_plan_stage_manifest_protected_paths(Path(manifest_path))
    return None if result is None else sorted(result)


def fp_compute_archived_bundle_id(archive_path, tmp_root):
    """Scratch directories go under `tmp_root` (created, removed again) and are named
    `tmp00000001`, `tmp00000002`, ... instead of random (D-005); the Rust side is `FixedRootTemp`."""
    import itertools
    import tempfile

    os.makedirs(tmp_root, exist_ok=True)
    counter = itertools.count(1)
    tempfile.tempdir = os.path.abspath(tmp_root)
    tempfile._get_candidate_names = lambda: ("%08d" % n for n in counter)
    try:
        return fp.compute_archived_bundle_id(Path(archive_path))
    finally:
        try:
            os.rmdir(tmp_root)
        except OSError:
            pass


def fp_assert_review_request_states_review_content_id(bundle_dir, review_content_id):
    return fp.assert_review_request_states_review_content_id(Path(bundle_dir), review_content_id)


def fp_after_mkfifo(fifos, func, args):
    """Create the named pipes an input tree cannot hold (git stores no FIFO), then run the named wrapper."""
    for f in fifos:
        os.makedirs(os.path.dirname(f) or ".", exist_ok=True)
        os.mkfifo(f)
    try:
        return globals()["fp_" + func.lstrip("_")](*args)
    finally:
        for f in fifos:  # the harness reads every file it snapshots: a pipe would block it
            os.unlink(f)
