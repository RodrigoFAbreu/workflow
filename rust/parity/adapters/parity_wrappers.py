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
import stat  # noqa: E402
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
            try:  # unlink only a pipe: the function under test may have replaced it, or removed it
                if stat.S_ISFIFO(os.lstat(f).st_mode):
                    os.unlink(f)
            except FileNotFoundError:
                pass


# --- workflow_fingerprint plan-stage pin, staging and stage baselines (port step 2b-ii) -------
# Paths are strings relative to the case's working directory; a `Path` result becomes `str`.
# `metadata` is `{"plan_path", "plan_revision", "protected_paths"}`, the three fields the
# functions read of a `PlanStageMetadata`; the wrapper builds the named tuple.


def _plan_metadata(metadata):
    return fp.PlanStageMetadata(
        work_item_id="wi", work_item_type="milestone", plan_path=metadata["plan_path"],
        registry_path="registry.json", mapping_path="mapping.json", base_commit="0" * 40,
        plan_revision=metadata["plan_revision"], protected_paths=frozenset(metadata["protected_paths"]),
        excluded_paths={}, excluded_prefixes={},
    )


def _counter_uuid():
    """`uuid.uuid4().hex` is the counter 1, 2, ... as 32 hex digits (D-005); the Rust side is `SequenceIds`."""
    counter = iter(range(1, 1 << 30))
    fp.uuid = types.SimpleNamespace(uuid4=lambda: types.SimpleNamespace(hex="%032x" % next(counter)))


def fp_capture_plan_stage_pin(repo_root, work_item_id, metadata, pin_dir=None):
    return str(fp.capture_plan_stage_pin(
        Path(repo_root), work_item_id, _plan_metadata(metadata),
        pin_dir=None if pin_dir is None else Path(pin_dir),
    ))


def fp_derive_plan_stage_document(pin_dir, bundle_dir, metadata):
    return fp.derive_plan_stage_document(Path(pin_dir), Path(bundle_dir), _plan_metadata(metadata))


def fp_refresh_files_copy_from_pin(pin_dir, bundle_dir, metadata):
    return fp.refresh_files_copy_from_pin(Path(pin_dir), Path(bundle_dir), _plan_metadata(metadata))


def fp_assert_plan_stage_document_matches_pin(pin_dir, bundle_dir, metadata, archive_extracted_root):
    return fp.assert_plan_stage_document_matches_pin(
        Path(pin_dir), Path(bundle_dir), _plan_metadata(metadata), Path(archive_extracted_root),
    )


def fp_remove_leftover_plan_stage_staging(repo_root, work_item_id):
    return fp.remove_leftover_plan_stage_staging(Path(repo_root), work_item_id)


def fp_discard_plan_stage_staging(repo_root, work_item_id, token):
    return fp.discard_plan_stage_staging(Path(repo_root), work_item_id, token)


def fp_seed_plan_review_inputs(repo_root, work_item_id, bundle_dir):
    return fp.seed_plan_review_inputs(Path(repo_root), work_item_id, Path(bundle_dir))


def fp_promote_plan_stage_staging(repo_root, work_item_id, token):
    return fp._promote_plan_stage_staging(Path(repo_root), work_item_id, token)


def fp_remove_stage_baseline(repo_root, work_item_id, role, only_state_revision=None):
    return fp.remove_stage_baseline(
        Path(repo_root), work_item_id, role, only_state_revision=only_state_revision,
    )


def fp_read_stage_baseline_state_revision(role_dir):
    return fp._read_stage_baseline_state_revision(Path(role_dir))


def _py_classification(value):
    """`{"__pydict__": [[key, value], ...]}` becomes a `dict` with those keys (int, bool, None, str)."""
    if isinstance(value, list):
        return [_py_classification(v) for v in value]
    if isinstance(value, dict):
        if list(value) == ["__pydict__"]:
            return dict((k, _py_classification(v)) for k, v in value["__pydict__"])
        return {k: _py_classification(v) for k, v in value.items()}
    return value


def fp_record_stage_baseline(
    repo_root, work_item_id, stage, role, verdict, review_content_id, bundle_id, revision,
    reviewed_implementation_head, classification, verdict_text, now, state_revision,
):
    _counter_uuid()
    return fp.record_stage_baseline(
        Path(repo_root), work_item_id, stage=stage, role=role, verdict=verdict,
        review_content_id=review_content_id, bundle_id=bundle_id, revision=revision,
        reviewed_implementation_head=reviewed_implementation_head, classification=_py_classification(classification),
        verdict_text=verdict_text, now=now, state_revision=state_revision,
    )


def fp_previous_findings_text(repo_root, work_item_id, previous_id):
    return fp._previous_findings_text(Path(repo_root), work_item_id, previous_id)


def fp_pin_files(pin_dir):
    """The dict as `[[rel, str(entry)], ...]`, sorted: the walk order is the file system's listing
    order, which a recorded output must not depend on (a differential covers the order)."""
    return sorted([rel, str(entry)] for rel, entry in fp._pin_files(Path(pin_dir)).items())


# --- workflow_fingerprint git-reaching functions (port step 2c-alpha) --------------------
# `repo_root`-like arguments become `Path`. A `frozenset` is answered as a list sorted by the
# compact JSON text of its members (its order follows the hash seed), a mapping as the list of its
# `[key, value]` pairs in insertion order (a key may be an `int`, `bool` or `null`), a `NamedTuple`
# as an object. The harness's `repo` fixture cannot put a symlink, an executable file or a
# submodule into a commit tree, so `setup` lists `tree_commit` steps (the Rust op runs the same).

import itertools  # noqa: E402
import json as _json  # noqa: E402
import subprocess as _subprocess  # noqa: E402
from types import MappingProxyType as _Proxy  # noqa: E402


def _fg_git(repo_root, *args, env=None, stdin=None):
    done = _subprocess.run(["git", *args], cwd=repo_root, env=env, input=stdin, capture_output=True)
    if done.returncode != 0:
        raise RuntimeError("setup: git %s failed: %s" % (args, done.stderr.decode().strip()))
    return done.stdout.decode().strip()


def _fg_bytes(spec, key):
    """A step's text as bytes: `<key>_latin1` (one byte per character, for what UTF-8 cannot carry) or `<key>`."""
    if key + "_latin1" in spec:
        return spec[key + "_latin1"].encode("latin-1")
    return spec[key].encode()


def _fg_setup(repo_root, setup):
    """Steps run before the call, by the same rules in the Rust op. `tree_commit`: `from`'s tree plus
    `entries` ({path, mode, text|sha} or {path, remove}), committed on top of `from`, `ref` pointed at
    it (plumbing, a private index, fixed dates). `symlink`: a link at `path` (relative to the working
    directory) replacing whatever is there. `write`: a file at `path` whose text may name `{root}` (the
    worktree root) and `{head}` (the current HEAD). `git`: `git <args>` in the repository (a `config`, say).
    `chmod`: `os.chmod(path, mode)` with an octal text. `rm`: remove a file, link or directory tree. `mkdir`: `os.makedirs(path, exist_ok=True)`. `mkfifo`: `os.mkfifo(path)`. `write` and `symlink` take `text_latin1` /
    `target_latin1` (one byte per character) for bytes that are not UTF-8."""
    for step in setup or []:
        if "symlink" in step:
            spec = step["symlink"]
            os.makedirs(os.path.dirname(spec["path"]) or ".", exist_ok=True)
            if os.path.lexists(spec["path"]):
                os.unlink(spec["path"])
            os.symlink(_fg_bytes(spec, "target"), spec["path"])
            continue
        if "write" in step:
            spec = step["write"]
            text = _fg_bytes(spec, "text")
            if b"{root}" in text:
                text = text.replace(b"{root}", _fg_git(repo_root, "rev-parse", "--show-toplevel").encode())
            if b"{head}" in text:
                text = text.replace(b"{head}", _fg_git(repo_root, "rev-parse", "HEAD").encode())
            os.makedirs(os.path.dirname(spec["path"]) or ".", exist_ok=True)
            with open(spec["path"], "wb") as handle:
                handle.write(text)
            continue
        if "git" in step:
            _fg_git(repo_root, *step["git"])
            continue
        if "chmod" in step:
            os.chmod(step["chmod"]["path"], int(step["chmod"]["mode"], 8))
            continue
        if "rm" in step:
            if os.path.isdir(step["rm"]["path"]) and not os.path.islink(step["rm"]["path"]):
                shutil.rmtree(step["rm"]["path"])
            elif os.path.lexists(step["rm"]["path"]):
                os.unlink(step["rm"]["path"])
            continue
        if "mkdir" in step:
            os.makedirs(step["mkdir"]["path"], exist_ok=True)
            continue
        if "mkfifo" in step:
            os.makedirs(os.path.dirname(step["mkfifo"]["path"]) or ".", exist_ok=True)
            os.mkfifo(step["mkfifo"]["path"])
            continue
        spec = step["tree_commit"]
        index = os.path.join(repo_root, ".git", "parity-setup-index")
        env = dict(os.environ, GIT_INDEX_FILE=index)
        _fg_git(repo_root, "read-tree", spec["from"], env=env)
        for entry in spec["entries"]:
            if entry.get("remove") is True:
                _fg_git(repo_root, "update-index", "--force-remove", "--", entry["path"], env=env)
                continue
            if "sha" in entry:
                sha = entry["sha"]
            else:
                sha = _fg_git(repo_root, "hash-object", "-w", "--stdin", stdin=entry["text"].encode())
            _fg_git(repo_root, "update-index", "--add", "--cacheinfo",
                    "%s,%s,%s" % (entry["mode"], sha, entry["path"]), env=env)
        tree = _fg_git(repo_root, "write-tree", env=env)
        cenv = dict(os.environ, GIT_AUTHOR_DATE="@946684800 +0000", GIT_COMMITTER_DATE="@946684800 +0000")
        parent = _fg_git(repo_root, "rev-parse", spec["from"])
        commit = _fg_git(repo_root, "commit-tree", tree, "-p", parent, "-m", "tree commit", env=cenv)
        _fg_git(repo_root, "update-ref", spec["ref"], commit)
        try:
            os.unlink(index)
        except OSError:
            pass


def _fg_pairs(mapping):
    return [[key, value] for key, value in mapping.items()]


def _fg_canon(members):
    return sorted(members, key=lambda v: _json.dumps(v, sort_keys=True, ensure_ascii=False, separators=(",", ":")))


def fg_validate_plan_stage_metadata_path(repo_root, field_name, value, at_commit=None):
    return fp._validate_plan_stage_metadata_path(Path(repo_root), field_name, value, at_commit)


def fg_load_workflow_state_work_items(repo_root, at_commit=None, setup=None):
    _fg_setup(repo_root, setup)
    return list(fp._load_workflow_state_work_items(Path(repo_root), at_commit))


def fg_load_plan_revision(repo_root, registry_path, plan_path, at_commit=None, setup=None):
    _fg_setup(repo_root, setup)
    return fp.load_plan_revision(Path(repo_root), Path(registry_path), Path(plan_path), at_commit=at_commit)


def fg_load_plan_stage_classification(repo_root, artifacts_path, at_commit=None, setup=None):
    _fg_setup(repo_root, setup)
    protected, excluded_paths, excluded_prefixes = fp.load_plan_stage_classification(
        Path(repo_root), Path(artifacts_path), at_commit=at_commit)
    return {"protected": _fg_canon(protected), "excluded_paths": _fg_pairs(excluded_paths),
            "excluded_prefixes": _fg_pairs(excluded_prefixes)}


def fg_load_implementation_stage_classification(repo_root, artifacts_path, at_commit=None, setup=None):
    _fg_setup(repo_root, setup)
    got = fp.load_implementation_stage_classification(Path(repo_root), Path(artifacts_path), at_commit=at_commit)
    return dict(zip(("protected_paths", "protected_prefixes", "excluded_paths", "excluded_prefixes"),
                    (_fg_pairs(m) for m in got)))


def fg_resolve_plan_stage_metadata(repo_root, work_item_id, at_commit=None, setup=None):
    _fg_setup(repo_root, setup)
    m = fp.resolve_plan_stage_metadata(Path(repo_root), work_item_id, at_commit=at_commit)
    return {"work_item_id": m.work_item_id, "work_item_type": m.work_item_type, "plan_path": m.plan_path,
            "registry_path": m.registry_path, "mapping_path": m.mapping_path, "base_commit": m.base_commit,
            "plan_revision": m.plan_revision, "protected_paths": _fg_canon(m.protected_paths),
            "excluded_paths": _fg_pairs(m.excluded_paths), "excluded_prefixes": _fg_pairs(m.excluded_prefixes)}


def fg_resolve_plan_stage_approval_commit_paths(repo_root, work_item_id, state_path, setup=None):
    _fg_setup(repo_root, setup)
    p = fp.resolve_plan_stage_approval_commit_paths(Path(repo_root), work_item_id, Path(state_path))
    return {"paths": list(p.paths), "artifacts_declaration_path": p.artifacts_declaration_path,
            "artifacts_declaration_sha256": p.artifacts_declaration_sha256,
            "protected_paths": list(p.protected_paths), "removal_paths": list(p.removal_paths)}


def fg_plan_approval_removal_paths(repo_root, artifacts_rel, current_protected, setup=None):
    _fg_setup(repo_root, setup)
    return list(fp._plan_approval_removal_paths(Path(repo_root), artifacts_rel, frozenset(current_protected)))


def fg_changed_tracked_paths_between(repo_root, base_full, target, setup=None):
    _fg_setup(repo_root, setup)
    return sorted(fp._changed_tracked_paths_between(Path(repo_root), base_full, target))


def fg_assert_all_changed_paths_classified_commit(
        repo_root, base_full, commit, protected, excluded_paths, excluded_prefixes, setup=None):
    _fg_setup(repo_root, setup)
    return fp.assert_all_changed_paths_classified_commit(
        Path(repo_root), base_full, commit, frozenset(protected),
        _Proxy(dict(excluded_paths)), _Proxy(dict(excluded_prefixes)))


def fg_compute_review_content_manifest_plan_stage_commit(repo_root, commit, protected, setup=None):
    _fg_setup(repo_root, setup)
    return fp.compute_review_content_manifest_plan_stage_commit(Path(repo_root), commit, frozenset(protected))


def fg_compute_review_content_id_plan_stage_at_commit(
        repo_root, base, commit, work_item_type, work_item_id, plan_revision,
        protected, excluded_paths, excluded_prefixes, setup=None):
    _fg_setup(repo_root, setup)
    return fp.compute_review_content_id_plan_stage_at_commit(
        Path(repo_root), base, commit, work_item_type, work_item_id, plan_revision,
        frozenset(protected), _Proxy(dict(excluded_paths)), _Proxy(dict(excluded_prefixes)))


def fg_compute_review_content_id_plan_stage_at_commit_for_work_item(
        repo_root, work_item_id, commit, base=None, setup=None):
    _fg_setup(repo_root, setup)
    return fp.compute_review_content_id_plan_stage_at_commit_for_work_item(
        Path(repo_root), work_item_id, commit, base=base)


def fg_changed_tracked_paths(repo_root, base_full, setup=None):
    _fg_setup(repo_root, setup)
    return sorted(fp._changed_tracked_paths(Path(repo_root), base_full))


def fg_untracked_paths(repo_root, setup=None):
    _fg_setup(repo_root, setup)
    return sorted(fp._untracked_paths(Path(repo_root)))


def _fg_maps(*maps):
    """`MappingProxyType(dict(x))` of each, in order (what `load_implementation_stage_classification` builds)."""
    return [_Proxy(dict(m)) for m in maps]


def fg_implementation_stage_protected_changed_paths(
        repo_root, base_full, protected_paths, protected_prefixes, excluded_paths, excluded_prefixes, setup=None):
    _fg_setup(repo_root, setup)
    return fp._implementation_stage_protected_changed_paths(
        Path(repo_root), base_full,
        *_fg_maps(protected_paths, protected_prefixes, excluded_paths, excluded_prefixes))


def fg_compute_review_content_manifest_implementation_stage_commit(
        repo_root, base_full, commit, protected_paths, protected_prefixes, excluded_paths, excluded_prefixes,
        setup=None):
    _fg_setup(repo_root, setup)
    return fp.compute_review_content_manifest_implementation_stage_commit(
        Path(repo_root), base_full, commit,
        *_fg_maps(protected_paths, protected_prefixes, excluded_paths, excluded_prefixes))


def fg_compute_review_content_id_implementation_stage_at_commit(
        repo_root, base, commit, work_item_type, work_item_id,
        protected_paths, protected_prefixes, excluded_paths, excluded_prefixes, setup=None):
    _fg_setup(repo_root, setup)
    return fp.compute_review_content_id_implementation_stage_at_commit(
        Path(repo_root), base, commit, work_item_type, work_item_id,
        *_fg_maps(protected_paths, protected_prefixes, excluded_paths, excluded_prefixes))


def fg_compute_review_content_id_implementation_stage_at_commit_for_declaration(
        repo_root, artifacts_path, base, commit, work_item_type, work_item_id, setup=None):
    """`workflow_state.approval_review_content_id(stage="implementation")`: load, then compute."""
    _fg_setup(repo_root, setup)
    sets = fp.load_implementation_stage_classification(Path(repo_root), Path(artifacts_path))
    return fp.compute_review_content_id_implementation_stage_at_commit(
        Path(repo_root), base, commit, work_item_type, work_item_id, *sets)


def fg_snapshot_worktree(repo_root, rel_path, setup=None):
    _fg_setup(repo_root, setup)
    return fp._snapshot_worktree(Path(repo_root), rel_path)


def fg_hash_blob_bytes(repo_root, data_latin1, setup=None):
    _fg_setup(repo_root, setup)
    return fp._hash_blob_bytes(Path(repo_root), data_latin1.encode("latin-1"))


def fg_assert_all_changed_paths_classified_worktree(
        repo_root, base_full, protected, excluded_paths, excluded_prefixes, setup=None):
    _fg_setup(repo_root, setup)
    return fp.assert_all_changed_paths_classified_worktree(
        Path(repo_root), base_full, frozenset(protected),
        _Proxy(dict(excluded_paths)), _Proxy(dict(excluded_prefixes)))


def fg_compute_review_content_manifest_plan_stage_worktree(repo_root, protected, setup=None):
    _fg_setup(repo_root, setup)
    return fp.compute_review_content_manifest_plan_stage_worktree(Path(repo_root), frozenset(protected))


def fg_compute_review_content_id_plan_stage(
        repo_root, base, work_item_type, work_item_id, plan_revision,
        protected, excluded_paths, excluded_prefixes, setup=None):
    _fg_setup(repo_root, setup)
    return fp.compute_review_content_id_plan_stage(
        Path(repo_root), base, work_item_type, work_item_id, plan_revision,
        frozenset(protected), _Proxy(dict(excluded_paths)), _Proxy(dict(excluded_prefixes)))


def fg_compute_review_content_id_plan_stage_for_work_item(repo_root, work_item_id, base=None, setup=None):
    _fg_setup(repo_root, setup)
    return fp.compute_review_content_id_plan_stage_for_work_item(Path(repo_root), work_item_id, base=base)


def fg_compute_review_content_manifest_implementation_stage_worktree(
        repo_root, base_full, protected_paths, protected_prefixes, excluded_paths, excluded_prefixes, setup=None):
    _fg_setup(repo_root, setup)
    return fp.compute_review_content_manifest_implementation_stage_worktree(
        Path(repo_root), base_full,
        *_fg_maps(protected_paths, protected_prefixes, excluded_paths, excluded_prefixes))


def fg_compute_review_content_id_implementation_stage(
        repo_root, base, work_item_type, work_item_id,
        protected_paths, protected_prefixes, excluded_paths, excluded_prefixes, setup=None):
    _fg_setup(repo_root, setup)
    return fp.compute_review_content_id_implementation_stage(
        Path(repo_root), base, work_item_type, work_item_id,
        *_fg_maps(protected_paths, protected_prefixes, excluded_paths, excluded_prefixes))


def fg_render_manifest_md_implementation_stage(
        review_content_id, protected_paths, protected_prefixes, excluded_paths, excluded_prefixes, **fields):
    return fp.render_manifest_md_implementation_stage(
        review_content_id=review_content_id,
        **dict(zip(("protected_paths", "protected_prefixes", "excluded_paths", "excluded_prefixes"),
                   _fg_maps(protected_paths, protected_prefixes, excluded_paths, excluded_prefixes))),
        **fields)


def fg_set_difference(src, excluded):
    """The order CPython iterates `frozenset(src) - frozenset(excluded)` in."""
    return list(frozenset(src) - frozenset(excluded))


def fg_current_worktree_root_and_head(repo_root, setup=None):
    _fg_setup(repo_root, setup)
    return list(fp.current_worktree_root_and_head(Path(repo_root)))


def fg_assert_local_generation_matches(repo_root, manifest_path, require_metadata=False, setup=None):
    _fg_setup(repo_root, setup)
    return fp.assert_local_generation_matches(
        Path(repo_root), Path(manifest_path), require_metadata=require_metadata)


def fg_assert_functional_review_not_already_consumed(repo_root, work_item_id, setup=None):
    _fg_setup(repo_root, setup)
    return fp.assert_functional_review_not_already_consumed(Path(repo_root), work_item_id)


def fg_mark_functional_review_consumed(repo_root, work_item_id, setup=None):
    """The temp file is named by the counter 00000001, ... (D-005); the Rust side is `FixedRootTemp`."""
    import tempfile as _tf
    names = itertools.count(1)
    _tf._get_candidate_names = lambda: ("%08d" % next(names) for _ in itertools.count())
    _fg_setup(repo_root, setup)
    return fp.mark_functional_review_consumed(Path(repo_root), work_item_id)


# --- workflow_state git and IO transitions (port step 5b) ---------------------
# `repo_root`-like arguments become `Path`; a `Path` result becomes `str`; a set result the
# sorted list. The claim, guard and witness files live under `.git`, which the harness
# snapshot leaves out, so a case seeds them (and any worktree or held primitive) with the
# `setup` steps below, and a `probe` call also answers what is left there. A refusal that
# carries `.evidence` answers `{"raised", "evidence"}` so the evidence is compared too.

import hashlib  # noqa: E402
import itertools  # noqa: E402
import shutil  # noqa: E402
import tempfile as _tempfile  # noqa: E402


def _expand(text, repo_root):
    """`{claims}` is the claims directory, `{token:ID}` the sha256 of ID and `{lifecycle:ID}`
    the lifecycle lock path of work item ID."""
    claims = os.path.join(repo_root, ".git", ws.CLAIMS_RELDIR)
    top = os.path.realpath(os.getcwd())
    text = text.replace("{claims}", claims).replace("{top}", top).replace("{common}", top + "/.git")
    while "{token:" in text:
        start = text.index("{token:")
        end = text.index("}", start)
        text = text[:start] + hashlib.sha256(text[start + 7:end].encode()).hexdigest() + text[end + 1:]
    while "{lifecycle:" in text:
        start = text.index("{lifecycle:")
        end = text.index("}", start)
        text = text[:start] + str(ws.lifecycle_lock_path(Path(repo_root), text[start + 11:end])) + text[end + 1:]
    return text


def _subst(value, repo_root):
    """`_expand` over every string of a JSON value (a claim or an identity document)."""
    if isinstance(value, str):
        return _expand(value, repo_root)
    if isinstance(value, list):
        return [_subst(v, repo_root) for v in value]
    if isinstance(value, dict):
        return {k: _subst(v, repo_root) for k, v in value.items()}
    return value


def _setup(repo_root, steps):
    for step in steps or []:
        if "write" in step:
            path = _expand(step["write"], repo_root)
            os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
            data = _bytes(step) if "b64" in step else _expand(step["text"], repo_root).encode()
            with open(path, "wb") as handle:
                handle.write(data)
        elif "mkdir" in step:
            os.makedirs(_expand(step["mkdir"], repo_root), exist_ok=True)
        elif "symlink" in step:
            path = _expand(step["symlink"], repo_root)
            os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
            os.symlink(_expand(step["to"], repo_root), path)
        elif "remove" in step:
            os.remove(_expand(step["remove"], repo_root))
        elif "rmtree" in step:
            shutil.rmtree(_expand(step["rmtree"], repo_root))
        elif "chmod" in step:
            os.chmod(_expand(step["chmod"], repo_root), int(step["mode"], 8))
        elif "git" in step:
            subprocess.run(["git", *step["git"]], check=True, capture_output=True)
        elif "note_primitive" in step:
            ws._note_primitive_acquired(step["note_primitive"][0], _expand(step["note_primitive"][1], repo_root))
        elif "publish_guard" in step:
            ws._publish_guard(Path(repo_root), step["work_item_id"], _subst(step["publish_guard"], repo_root))
        elif "hold_flock" in step:
            _g5d_hold_flock(_expand(step["hold_flock"], repo_root))
        else:
            raise ValueError("unknown setup step %r" % (step,))


def _claims_listing(repo_root):
    claims = os.path.join(repo_root, ".git", ws.CLAIMS_RELDIR)
    out = {}
    if os.path.isdir(claims):
        for name in sorted(os.listdir(claims)):
            full = os.path.join(claims, name)
            if os.path.islink(full):
                out[name] = "-> " + os.readlink(full)
            elif os.path.isdir(full):
                out[name] = "<dir>"
            else:
                with open(full, "rb") as handle:
                    out[name] = handle.read().decode("latin-1")
    return out


def _evidence(call):
    try:
        return call()
    except Exception as exc:  # noqa: BLE001
        evidence = getattr(exc, "evidence", None)
        if evidence is None:
            raise
        return {"raised": "%s: %s" % (type(exc).__name__, exc), "evidence": evidence}


def _probing(repo_root, probe, result):
    if not probe:
        return result
    return {"result": result, "claims": _claims_listing(repo_root), "held": [list(h) for h in ws.held_primitives()]}


def g5b_assert_plan_approval_index_clean(repo_root):
    return ws.assert_plan_approval_index_clean(Path(repo_root))


def g5b_hash_dirty_paths(repo_root, setup=None):
    _setup(repo_root, setup)
    return ws._hash_dirty_paths(Path(repo_root))


def g5b_verify_dirty_resume_safety(repo_root, work_item_id, setup=None, **kwargs):
    _setup(repo_root, setup)
    if "path" in kwargs:
        kwargs["path"] = Path(kwargs["path"])
    return ws.verify_dirty_resume_safety(Path(repo_root), work_item_id, **kwargs)


def g5b_checkpoint_origination_provable(repo_root, work_item_id, checkpoint_id, **kwargs):
    return _evidence(lambda: ws.checkpoint_origination_provable(Path(repo_root), work_item_id, checkpoint_id, **kwargs))


def g5b_claims_dir(repo_root, setup=None):
    _setup(repo_root, setup)
    return str(ws.claims_dir(Path(repo_root)))


def g5b_claim_is_this_worktree(repo_root, claim, setup=None):
    _setup(repo_root, setup)
    return ws.claim_is_this_worktree(Path(repo_root), _subst(claim, repo_root))


def g5b_build_claim_record(repo_root, work_item_id, checkpoint_id, now, setup=None, **kwargs):
    _setup(repo_root, setup)
    return ws._build_claim_record(Path(repo_root), work_item_id, checkpoint_id, now, **kwargs)


def g5b_workflow_release_lags(version):
    return ws.workflow_release_lags(version)


def g5b_here_identity(repo_root, setup=None):
    _setup(repo_root, setup)
    return ws._here_identity(Path(repo_root))


def g5b_scan_identity_reference(repo_root, work_item_id, checkpoint_id=None, **kwargs):
    return _evidence(lambda: ws._scan_identity_reference(Path(repo_root), work_item_id, checkpoint_id, **kwargs))


def g5b_identity_gap_authorizations_dir(repo_root):
    return str(ws.identity_gap_authorizations_dir(Path(repo_root)))


def g5b_identity_gap_lock_path(repo_root):
    return str(ws.identity_gap_lock_path(Path(repo_root)))


def g5b_identity_gap_authorization_path(repo_root, gap_oid):
    return str(ws.identity_gap_authorization_path(Path(repo_root), gap_oid))


def g5b_any_protected_path_dirty(repo_root, protected_paths, protected_prefixes, excluded_paths, excluded_prefixes):
    return ws.any_protected_path_dirty(
        Path(repo_root), protected_paths, protected_prefixes, excluded_paths, excluded_prefixes)


def g5b_any_protected_path_changed_since(
        repo_root, base, head, protected_paths, protected_prefixes, excluded_paths, excluded_prefixes):
    return ws.any_protected_path_changed_since(
        Path(repo_root), base, head, protected_paths, protected_prefixes, excluded_paths, excluded_prefixes)


def g5b_find_latest_activation_event(repo_root, head="HEAD"):
    return ws.find_latest_activation_event(Path(repo_root), head)


def g5b_package_tracked_subtree(repo_root, commit, package_dir):
    return ws._package_tracked_subtree(Path(repo_root), commit, package_dir)


def g5b_commit_own_changed_paths(repo_root, commit):
    return sorted(ws._commit_own_changed_paths(Path(repo_root), commit))


def g5b_validate_technical_approval_commit(repo_root, commit, work_item_id):
    return ws.validate_technical_approval_commit(Path(repo_root), commit, work_item_id)


def g5b_generation_record_interval_first_parent_members(repo_root, older, newer):
    return ws._generation_record_interval_first_parent_members(Path(repo_root), older, newer)


def g5b_head_sha_or_none(repo_root):
    return ws._head_sha_or_none(None if repo_root is None else Path(repo_root))


def g5b_claim_path(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return str(ws.claim_path(Path(repo_root), work_item_id))


def g5b_guard_path(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return str(ws.guard_path(Path(repo_root), work_item_id))


def g5b_guard_mutation_lock_path(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return str(ws.guard_mutation_lock_path(Path(repo_root), work_item_id))


def g5b_lifecycle_lock_path(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return str(ws.lifecycle_lock_path(Path(repo_root), work_item_id))


def g5b_amendment_witness_path(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return str(ws.amendment_witness_path(Path(repo_root), work_item_id))


def g5b_probe_worktrees(repo_root, setup=None, versions_only=False):
    """`versions_only` answers `[version, lagging]` per worktree, so a case pinning a reader
    divergence prints no run-specific path."""
    _setup(repo_root, setup)
    probe = ws._probe_worktrees(Path(repo_root))
    if versions_only:
        return [[w["version"], w["lagging"]] for w in probe["worktrees"]]
    return probe


def g5b_working_tree_release_is_current(worktree_root):
    return ws._working_tree_release_is_current(worktree_root)


def g5b_ownership_escape_hint(repo_root, work_item_id, claim, setup=None):
    _setup(repo_root, setup)
    return ws._ownership_escape_hint(Path(repo_root), work_item_id, _subst(claim, repo_root))


def g5b_attach_ownership_evidence(repo_root, exc_spec, work_item_id, claim, setup=None):
    _setup(repo_root, setup)
    """`exc_spec` is `{class, message, evidence?, ownership_evidence?}`; answers what the call left on the exception."""
    cls = getattr(ws, exc_spec["class"])
    if "evidence" in exc_spec:
        exc = cls(exc_spec["message"], evidence=exc_spec["evidence"])
    else:
        exc = cls(exc_spec["message"])
    if "ownership_evidence" in exc_spec:
        exc.ownership_evidence = exc_spec["ownership_evidence"]
    try:
        ws._attach_ownership_evidence(Path(repo_root), exc, work_item_id, _subst(claim, repo_root))
    except Exception as raised:  # noqa: BLE001
        return {"raised": "%s: %s" % (type(raised).__name__, raised),
                "attached": getattr(exc, "ownership_evidence", None)}
    return {"attached": getattr(exc, "ownership_evidence", None)}


def g5b_is_activated(repo_root, head="HEAD", setup=None):
    _setup(repo_root, setup)
    return ws.is_activated(Path(repo_root), head)


def g5b_read_guard(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return ws.read_guard(Path(repo_root), work_item_id)


def g5b_publish_guard(repo_root, work_item_id, body, setup=None):
    """The staged name is the counter 00000001, ... (as the 3d cases fix it), so an
    `os.link` failure names the same temp file on both sides."""
    names = itertools.count(1)
    _tempfile._get_candidate_names = lambda: ("%08d" % next(names) for _ in itertools.count())
    _setup(repo_root, setup)
    ws._publish_guard(Path(repo_root), work_item_id, body)
    return _probing(repo_root, True, None)


def g5b_lifecycle_lock_held(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return ws.lifecycle_lock_held(Path(repo_root), work_item_id)


def g5b_read_amendment_witness_bytes(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return _evidence(lambda: ws.read_amendment_witness_bytes(Path(repo_root), work_item_id))


def g5b_release_guard_path_locked(repo_root, work_item_id, lease_id, setup=None):
    _setup(repo_root, setup)
    ws._release_guard_path_locked(Path(repo_root), work_item_id, lease_id)
    return _probing(repo_root, True, None)


def g5b_assert_lifecycle_lock_held(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return _evidence(lambda: ws.assert_lifecycle_lock_held(Path(repo_root), work_item_id))


def g5b_witness_sha256(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return _evidence(lambda: ws._witness_sha256(Path(repo_root), work_item_id))


def g5b_working_tree_diverges_from_commit(repo_root, commit, surface_census, setup=None, teardown=None):
    """`teardown` steps run after the call, so scratch files (`.pyc`, `__pycache__`) the case
    needs while the function runs never enter the recorded tree."""
    _setup(repo_root, setup)
    try:
        return ws._working_tree_diverges_from_commit(Path(repo_root), commit, surface_census)
    finally:
        _setup(repo_root, teardown)


# --- workflow_state git and IO transitions (port step 5c) ---------------------
# Same conventions as 5b (`setup` steps, `{claims}`/`{top}`/`{token:ID}` expansion, `Path`
# arguments). The scratch directories and the temp files of the functions that make them come
# from a private root whose names are the counter 00000001, ... (D-005), and the root's own
# path is shown as `<TMP>` in an error text, so a case compares byte for byte.

import json  # noqa: E402

_G5C_VERIFY_MODES = ("true", "false", "second")


def _g5c_fixed_temp(root=None):
    names = itertools.count(1)
    _tempfile._get_candidate_names = lambda: ("%08d" % next(names) for _ in itertools.count())
    if root is not None:
        _tempfile.tempdir = root


def _g5c_scrub(value, root):
    if isinstance(value, str):
        return value.replace(root, "<TMP>")
    if isinstance(value, list):
        return [_g5c_scrub(v, root) for v in value]
    if isinstance(value, dict):
        return {k: _g5c_scrub(v, root) for k, v in value.items()}
    return value


def _g5c_in_fixed_tmp(call):
    """`call()` with a private temp root; answers `{result|raised, tmp}` (what is left in the root)."""
    root = _tempfile.mkdtemp(prefix="g5c-tmp-")
    _g5c_fixed_temp(root)
    try:
        try:
            out = {"result": _g5c_scrub(call(), root)}
        except Exception as exc:  # noqa: BLE001
            out = {"raised": ("%s: %s" % (type(exc).__name__, exc)).replace(root, "<TMP>")}
        out["tmp"] = sorted(os.listdir(root))
        return out
    finally:
        shutil.rmtree(root, ignore_errors=True)


def _g5c_head_state(repo_root):
    """The index and `HEAD`, which the harness snapshot (no `.git`) leaves out."""
    def run(*args):
        return subprocess.run(["git", *args], cwd=repo_root, capture_output=True, text=True).stdout
    return {"index": run("ls-files", "-s"), "head": run("rev-parse", "HEAD").strip(),
            "message": run("log", "-1", "--format=%B")}


def g5c_discover_trailer_commits(repo_root, trailer_key, work_item_id, base_commit, head, error_class,
                                 verify=None, setup=None):
    """`verify`: None, `checkpoint`, `chain_tip`, or a spy (`true`, `false`, `second`: the second
    candidate only) that answers the arguments of every call too."""
    calls = []
    root = Path(repo_root)
    _setup(repo_root, setup)
    if verify is None:
        fn = None
    elif verify == "checkpoint":
        fn = lambda r, c, v, cands: ws._checkpoint_commit_claims_complete(r, c, v, work_item_id)  # noqa: E731
    elif verify == "chain_tip":
        fn = ws._bundle_generation_record_chain_tip
    else:
        def fn(r, commit, value, candidates):
            calls.append([commit, value, list(candidates)])
            return verify == "true" or (verify == "second" and commit == candidates[1])
    resolved = ws._discover_trailer_commits(
        root, trailer_key, work_item_id, base_commit, head,
        ambiguous_error_cls=getattr(ws, error_class), verify=fn)
    if verify in _G5C_VERIFY_MODES:
        return {"resolved": resolved, "calls": calls}
    return resolved


def g5c_discover_checkpoint_commits(repo_root, work_item_id, base_commit, head="HEAD"):
    return ws.discover_checkpoint_commits(Path(repo_root), work_item_id, base_commit, head)


def g5c_discover_approval_commits(repo_root, trailer_key, work_item_id, base_commit, head="HEAD"):
    return ws.discover_approval_commits(Path(repo_root), trailer_key, work_item_id, base_commit, head)


def g5c_discover_plan_approval_commit(repo_root, work_item_id, review_content_id, base_commit, head="HEAD"):
    return ws.discover_plan_approval_commit(Path(repo_root), work_item_id, review_content_id, base_commit, head)


def g5c_discover_technical_approval_commit(repo_root, work_item_id, review_content_id, base_commit, head="HEAD"):
    return ws.discover_technical_approval_commit(
        Path(repo_root), work_item_id, review_content_id, base_commit, head)


def g5c_discover_bundle_generation_record_commits(repo_root, work_item_id, base_commit, head="HEAD"):
    return ws.discover_bundle_generation_record_commits(Path(repo_root), work_item_id, base_commit, head)


def g5c_discover_functional_checklist_commits(repo_root, work_item_id, base_commit, head="HEAD"):
    return ws.discover_functional_checklist_commits(Path(repo_root), work_item_id, base_commit, head)


def g5c_verify_checkpoint_completions(repo_root, work_item, base_commit, head="HEAD"):
    return ws.verify_checkpoint_completions(work_item, Path(repo_root), base_commit, head)


def g5c_discover_state_writers(repo_root, commit):
    d = ws.discover_state_writers(Path(repo_root), commit)
    return {"surface_census": list(d.surface_census), "writers": list(d.writers),
            "publisher": d.publisher, "non_writers": list(d.non_writers)}


def g5c_discover_review_subject_declarations(repo_root, commit):
    return ws.discover_review_subject_declarations(Path(repo_root), commit)


def g5c_verify_wfo_state_serialization(repo_root, commit):
    return ws.verify_wfo_state_serialization(repo_root, commit)


def g5c_reconciliation_evidence_ids_at_commit(repo_root, commit, work_item_id):
    return [[k, v] for k, v in ws._reconciliation_evidence_ids_at_commit(Path(repo_root), commit, work_item_id).items()]


def g5c_committed_item_view(cwd, rev, work_item_id):
    return ws._committed_item_view(cwd, rev, work_item_id)


def g5c_validate_bundle_generation_record_commit(repo_root, commit, work_item_id):
    return ws.validate_bundle_generation_record_commit(Path(repo_root), commit, work_item_id)


def g5c_validate_legacy_retirement_commit(repo_root, commit, work_item_id):
    return ws.validate_legacy_retirement_commit(Path(repo_root), commit, work_item_id)


def g5c_validate_resume_implementation_commit(repo_root, commit, work_item_id):
    return ws.validate_resume_implementation_commit(Path(repo_root), commit, work_item_id)


def g5c_assert_generation_record_terminal_chain_continuity(repo_root, work_item_id, terminal_commit, last):
    return ws._assert_generation_record_terminal_chain_continuity(Path(repo_root), work_item_id, terminal_commit, last)


def g5c_commit_pending_applying_review_feedback_entry(repo_root, work_item_id, attribution=None, setup=None):
    _setup(repo_root, setup)
    sha = ws.commit_pending_applying_review_feedback_entry(
        Path(repo_root), work_item_id, attribution=tuple(attribution or ()))
    return {"result": sha, **_g5c_head_state(repo_root)}


def g5c_rollback_plan_approval_transaction(repo_root, owner_token, setup=None, state_path=None, path=None):
    _setup(repo_root, setup)
    kwargs = {}
    if state_path is not None:
        kwargs["state_path"] = Path(state_path)
    if path is not None:
        kwargs["path"] = Path(path)
    ws.rollback_plan_approval_transaction(Path(repo_root), owner_token=owner_token, **kwargs)
    runtime = os.path.join(repo_root, ".ai-review", "runtime")
    return {"runtime": sorted(os.listdir(runtime)) if os.path.isdir(runtime) else [],
            **_g5c_head_state(repo_root)}


def g5c_load_config(repo_root, config_path=None):
    if config_path is None:
        return ws.load_config(Path(repo_root))
    return ws.load_config(Path(repo_root), Path(config_path))


def g5c_scan_views(probe, work_item_id, setup=None):
    _setup(".", setup)
    return ws._scan_views(probe, work_item_id)


def g5c_reservation_liveness(repo_root, work_item_id, witness, probe, setup=None):
    _setup(repo_root, setup)
    return list(ws._reservation_liveness(Path(repo_root), work_item_id, _subst(witness, repo_root),
                                         _subst(probe, repo_root)))


def g5c_acceptance_cli_context(work_item_id, chdir=None):
    if chdir is not None:
        os.chdir(chdir)
    root, state = ws._acceptance_cli_context(work_item_id)
    return [os.path.relpath(str(root), os.path.realpath(os.getcwd())), state]


def g5c_verify_pinned_worktree_clean(scratch_dir, commit, setup=None):
    _setup(".", setup)
    return ws._verify_pinned_worktree_clean(Path(scratch_dir), commit)


def _g5c_listing(root):
    """Every file under `root` outside its `.git`, as `[relative path, sha256]`, and the HEAD."""
    out = []
    for dirpath, dirnames, filenames in os.walk(root):
        if dirpath == str(root):
            dirnames[:] = [d for d in dirnames if d != ".git"]
        for name in filenames:
            full = os.path.join(dirpath, name)
            with open(full, "rb") as handle:
                out.append([os.path.relpath(full, root), hashlib.sha256(handle.read()).hexdigest()])
    return sorted(out)


def g5c_materialize_pinned_worktree_at_commit(repo_root, commit, setup=None):
    _setup(repo_root, setup)

    def call():
        scratch = ws._materialize_pinned_worktree_at_commit(Path(repo_root), commit)
        try:
            head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=scratch, capture_output=True,
                                  text=True).stdout.strip()
            hooks = sorted(os.listdir(os.path.join(scratch, ".git", "hooks")))
            return {"scratch": str(scratch), "files": _g5c_listing(scratch), "head": head, "hooks": hooks}
        finally:
            shutil.rmtree(scratch, ignore_errors=True)

    return _g5c_in_fixed_tmp(call)


def g5c_execute_verifier_isolated(repo_root, commit, census, conformance_name, extra_env=None, setup=None):
    _setup(repo_root, setup)
    return _g5c_in_fixed_tmp(lambda: ws._execute_verifier_isolated(
        Path(repo_root), commit, census, conformance_name, extra_env=extra_env))


def g5c_replay_completion_obligation(repo_root, obligation_id, recorded, setup=None):
    _setup(repo_root, setup)
    return _g5c_in_fixed_tmp(lambda: ws.replay_completion_obligation(Path(repo_root), obligation_id, recorded))


def g5c_follow_import_name(repo_root, commit, source_root, dotted_name, pending, seen):
    pending = list(pending)
    ws._follow_import_name(Path(repo_root), commit, source_root, dotted_name, pending, set(seen))
    return pending


def _g5c_locked(lock, repo_root, body, extra=None):
    """Runs `lock` (a context manager) around the body a lock case names: reports the primitives
    held inside and after, and an error the body raises (`{"raise": text}`, a `RuntimeError`)
    leaves the lock released like any other exit."""
    inside, raised, held_inside = None, None, None
    try:
        with lock:
            inside = [list(h) for h in ws.held_primitives()]
            if extra is not None:
                held_inside = extra()
            if body and body.get("raise"):
                raise RuntimeError(body["raise"])
    except RuntimeError as exc:
        raised = str(exc)
    report = {"inside": inside, "after": [list(h) for h in ws.held_primitives()],
              "claims": _claims_listing(repo_root)}
    if raised is not None:
        report["raised"] = "RuntimeError: " + raised
    return report, held_inside


def g5c_guard_mutation_lock(repo_root, work_item_id, body=None, setup=None):
    _setup(repo_root, setup)
    report, _ = _g5c_locked(ws.guard_mutation_lock(Path(repo_root), work_item_id), repo_root, body)
    return report


def g5c_lifecycle_lock(repo_root, work_item_id, body=None, setup=None):
    _setup(repo_root, setup)
    report, held = _g5c_locked(ws.lifecycle_lock(Path(repo_root), work_item_id), repo_root, body,
                               extra=lambda: ws.lifecycle_lock_held(Path(repo_root), work_item_id))
    return {**report, "held_inside": held, "held_after": ws.lifecycle_lock_held(Path(repo_root), work_item_id)}


def g5c_identity_gap_lock(repo_root, body=None, setup=None):
    _setup(repo_root, setup)
    report, _ = _g5c_locked(ws.identity_gap_lock(Path(repo_root)), repo_root, body)
    common = os.path.join(repo_root, ".git", "ai-workflow")
    return {**report, "dir": sorted(os.listdir(common)) if os.path.isdir(common) else []}


def g5c_resolve_claim(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return ws.resolve_claim(Path(repo_root), work_item_id)


def g5c_observe_claim(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return list(ws.observe_claim(Path(repo_root), work_item_id))


def _g5c_identity_probe(repo_root):
    path = os.path.join(repo_root, ws.WORKTREE_IDENTITY_PATH)
    text = None
    if os.path.isfile(path):
        with open(path, "rb") as handle:
            text = handle.read().decode("latin-1")
    runtime = os.path.dirname(path)
    return {"file": text, "runtime": sorted(os.listdir(runtime)) if os.path.isdir(runtime) else [],
            "held": [list(h) for h in ws.held_primitives()]}


def g5c_write_worktree_identity(repo_root, work_item_id, now, path=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    kwargs = {} if path is None else {"path": Path(path)}
    doc = ws.write_worktree_identity(Path(repo_root), work_item_id, now=now, **kwargs)
    return {"result": doc, **_g5c_identity_probe(repo_root)}


def g5c_repair_worktree_identity(repo_root, work_item_id, now, path=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    kwargs = {} if path is None else {"path": Path(path)}
    doc = ws.repair_worktree_identity(Path(repo_root), work_item_id, now=now, **kwargs)
    return {"result": doc, **_g5c_identity_probe(repo_root)}


def g5c_establish_or_repair_identity(repo_root, work_item_id, now, evidence, operation, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    ws._establish_or_repair_identity(Path(repo_root), work_item_id, now=now,
                                     evidence=_subst(evidence, repo_root), operation=operation)
    return _g5c_identity_probe(repo_root)


def _g5c_gap_evidence(repo_root, work_item_id, checkpoint_id, spec):
    """`spec` is the evidence itself, or `{"from_scan": true, "patch": {key: value-or-null-to-delete}}`:
    the `.evidence` of the real undecidable scan, patched."""
    if not (isinstance(spec, dict) and spec.get("from_scan")):
        return spec
    try:
        ws._scan_identity_reference(Path(repo_root), work_item_id, checkpoint_id)
    except ws.IdentityReferenceUndecidableError as exc:
        evidence = json.loads(json.dumps(exc.evidence))
    else:
        raise AssertionError("the identity reference is not undecidable here")
    for key, value in (spec.get("patch") or {}).items():
        if value is None:
            evidence.pop(key, None)
        else:
            evidence[key] = value
    return evidence


def _g5c_gap_literal(spec, work_item_id, checkpoint_id, evidence):
    if isinstance(spec, dict) and "derive" in spec:
        wid = spec["derive"] if isinstance(spec["derive"], str) else work_item_id
        return ws.identity_reference_gap_authorization_literal(wid, checkpoint_id, evidence)
    return spec


def _g5c_gap_listing(repo_root):
    directory = os.path.join(repo_root, ".git", ws.IDENTITY_GAP_AUTHORIZATIONS_RELDIR)
    out = {}
    if os.path.isdir(directory):
        for name in sorted(os.listdir(directory)):
            with open(os.path.join(directory, name), "rb") as handle:
                out[name] = handle.read().decode("latin-1")
    return out


def g5c_authorize_identity_reference_gap(repo_root, work_item_id, checkpoint_id, now, user_authorization,
                                         evidence, setup=None, repeat=False):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    ev = _g5c_gap_evidence(repo_root, work_item_id, checkpoint_id, evidence)
    literal = _g5c_gap_literal(user_authorization, work_item_id, checkpoint_id, ev)
    record = ws.authorize_identity_reference_gap(
        Path(repo_root), work_item_id, checkpoint_id, now=now, user_authorization=literal, evidence=ev)
    if repeat:
        record = [record, ws.authorize_identity_reference_gap(
            Path(repo_root), work_item_id, checkpoint_id, now=now + "-again", user_authorization=literal,
            evidence=ev)]
    return {"result": record, "files": _g5c_gap_listing(repo_root),
            "held": [list(h) for h in ws.held_primitives()]}


def g5c_mark_identity_reference_gap_consumed(repo_root, gap_oid, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    ws.mark_identity_reference_gap_consumed(Path(repo_root), gap_oid)
    return {"files": _g5c_gap_listing(repo_root), "held": [list(h) for h in ws.held_primitives()]}


def g5c_identity_reference_admits(repo_root, work_item_id, checkpoint_id=None, state_rel_path=None,
                                  pre_authorize=None, setup=None):
    """`pre_authorize` ({now}) first authorizes the gap the scan finds, through the function under
    test's sibling, so the authorized-gap route can be reached."""
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    if pre_authorize is not None:
        ev = _g5c_gap_evidence(repo_root, work_item_id, checkpoint_id, {"from_scan": True})
        literal = _g5c_gap_literal({"derive": True}, work_item_id, checkpoint_id, ev)
        ws.authorize_identity_reference_gap(
            Path(repo_root), work_item_id, checkpoint_id, now=pre_authorize["now"],
            user_authorization=literal, evidence=ev)
    return _evidence(lambda: ws.identity_reference_admits(
        Path(repo_root), work_item_id, checkpoint_id, state_rel_path=state_rel_path))


# --- workflow_state git transitions (port step 5d) ----------------------------
# `publish_guard` and `hold_flock` are setup steps (see `_setup`): the first publishes a guard
# body so this process holds its lock, the second starts a child process holding an exclusive
# flock on a file until the wrapper exits.

import atexit as _atexit  # noqa: E402
import sys as _sys  # noqa: E402

_G5D_CHILDREN = []
_G5D_HOLD = ("import fcntl,sys,time\nf=open(sys.argv[1],'rb')\nfcntl.flock(f,fcntl.LOCK_EX)\n"
             "print('ready',flush=True)\ntime.sleep(120)")


def _g5d_reap():
    for child in _G5D_CHILDREN:
        child.kill()
        child.wait()


_atexit.register(_g5d_reap)


def _g5d_hold_flock(path):
    child = _subprocess.Popen([_sys.executable, "-I", "-c", _G5D_HOLD, path], stdin=_subprocess.DEVNULL,
                              stdout=_subprocess.PIPE, stderr=_subprocess.DEVNULL)
    child.stdout.readline()
    _G5D_CHILDREN.append(child)


def _g5d_mask(value, names):
    if isinstance(value, dict):
        return {k: ("<id>" if k in names and isinstance(v, str) else _g5d_mask(v, names)) for k, v in value.items()}
    if isinstance(value, list):
        return [_g5d_mask(v, names) for v in value]
    return value


def _g5d_request(request):
    return {"holder_owner_token": request.get("holder_owner_token"), "checkpoint_id": request.get("checkpoint_id"),
            "step": request["step"], "step_class": request["step_class"], "now": request["now"],
            "role": request.get("role") or "owner", "authorized_lease_id": request.get("authorized_lease_id")}


def g5d_discover_current_bundle_generation_record_commit(repo_root, work_item_id, base_commit, head,
                                                         implementation_revision):
    return ws.discover_current_bundle_generation_record_commit(
        Path(repo_root), work_item_id, base_commit, head, implementation_revision)


def g5d_classify_generation_record_interval(repo_root, work_item_id, implementation_revision,
                                            chronological_commits, classification):
    classes = tuple({k: "" for k in classification[name]} for name in (
        "protected_paths", "protected_prefixes", "excluded_paths", "excluded_prefixes"))
    return ws._classify_generation_record_interval(
        Path(repo_root), work_item_id, implementation_revision, chronological_commits, classes)


def g5d_other_revision_found_suffix(repo_root, work_item_id, base_commit, head, implementation_revision):
    return ws._other_revision_found_suffix(Path(repo_root), work_item_id, base_commit, head, implementation_revision)


def g5d_discover_current_functional_checklist_evidence(repo_root, work_item_id, base_commit, head,
                                                       implementation_revision):
    return ws.discover_current_functional_checklist_evidence(
        Path(repo_root), work_item_id, base_commit, head, implementation_revision)


def g5d_classify_plan_approval_outcome(repo_root, journal):
    return ws.classify_plan_approval_outcome(Path(repo_root), journal)


def g5d_claim_or_refuse(repo_root, work_item_id, record, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _probing(repo_root, True, ws._claim_or_refuse(Path(repo_root), work_item_id, _subst(record, repo_root)))


def g5d_classify_checkpoint_start(repo_root, work_item_id, checkpoint_id, state=None, setup=None):
    _setup(repo_root, setup)
    return list(ws._classify_checkpoint_start(Path(repo_root), work_item_id, checkpoint_id, state))


def g5d_observe_checkpoint_start_release(repo_root, work_item_id, checkpoint_id, setup=None):
    _setup(repo_root, setup)
    return ws.observe_checkpoint_start_release(Path(repo_root), work_item_id, checkpoint_id)


def g5d_current_owner_token(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return list(ws._current_owner_token(Path(repo_root), work_item_id))


def g5d_clear_malformed_guard(repo_root, work_item_id, user_authorization, setup=None):
    _setup(repo_root, setup)
    return _probing(repo_root, True, ws.clear_malformed_guard(
        Path(repo_root), work_item_id, user_authorization=user_authorization))


def g5d_guard_holder_is_running(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return ws.guard_holder_is_running(Path(repo_root), work_item_id)


def g5d_assert_claim_owner(repo_root, work_item_id, owner_token, setup=None):
    _setup(repo_root, setup)
    return ws.assert_claim_owner(Path(repo_root), work_item_id, owner_token)


def g5d_takeover_evidence(repo_root, work_item_id, mask=None, setup=None):
    _setup(repo_root, setup)
    return _g5d_mask(ws.takeover_evidence(Path(repo_root), work_item_id), set(mask or ()))


def g5d_read_amendment_witness(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return _evidence(lambda: ws.read_amendment_witness(Path(repo_root), work_item_id))


def g5d_write_registry_and_mapping(repo_root, registry_path, mapping_path, registry, mapping, setup=None):
    _setup(repo_root, setup)
    return ws.write_registry_and_mapping(Path(repo_root), Path(registry_path), Path(mapping_path), registry, mapping)


def g5d_acquire_guard_locked(repo_root, work_item_id, body, request, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    request = _g5d_request(request)

    def call():
        with ws.guard_mutation_lock(Path(repo_root), work_item_id):
            return ws._acquire_guard_locked(
                Path(repo_root), work_item_id, body=_subst(body, repo_root),
                holder_owner_token=request["holder_owner_token"], role=request["role"],
                authorized_lease_id=request["authorized_lease_id"])
    return _probing(repo_root, True, call())


def g5d_release_guard_path(repo_root, work_item_id, lease_id, setup=None):
    _setup(repo_root, setup)
    return _probing(repo_root, True, ws._release_guard_path(Path(repo_root), work_item_id, lease_id))


def _witness_frame(repo_root, call):
    """`_probing` of the call; a refusal or an error answers `{"raised", "claims"}` (and `"evidence"`
    when it has one): the claims directory lies under `.git`, so the listing is what shows that the
    temp file of a failed replace was removed (the Rust op builds the same frame)."""
    try:
        return _probing(repo_root, True, call())
    except Exception as exc:  # noqa: BLE001
        out = {"raised": "%s: %s" % (type(exc).__name__, exc), "claims": _claims_listing(repo_root)}
        evidence = getattr(exc, "evidence", None)
        if evidence is not None:
            out["evidence"] = evidence
        return out


def g5d_publish_amendment_witness(repo_root, work_item_id, witness, locked=True, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)

    def call():
        if locked:
            with ws.lifecycle_lock(Path(repo_root), work_item_id):
                return ws._publish_amendment_witness(Path(repo_root), work_item_id, _subst(witness, repo_root))
        return ws._publish_amendment_witness(Path(repo_root), work_item_id, _subst(witness, repo_root))
    return _witness_frame(repo_root, call)


def g5d_rollback_witness(repo_root, work_item_id, witness, locked=True, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)

    def call():
        if locked:
            with ws.lifecycle_lock(Path(repo_root), work_item_id):
                return ws._rollback_witness(Path(repo_root), work_item_id, _subst(witness, repo_root), {})
        return ws._rollback_witness(Path(repo_root), work_item_id, _subst(witness, repo_root), {})
    return _witness_frame(repo_root, call)


def g5d_acquire_guard(repo_root, work_item_id, request, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    request = _g5d_request(request)
    return _probing(repo_root, True, ws.acquire_guard(
        Path(repo_root), work_item_id, holder_owner_token=request["holder_owner_token"],
        checkpoint_id=request["checkpoint_id"], step=request["step"], step_class=request["step_class"],
        now=request["now"], role=request["role"], authorized_lease_id=request["authorized_lease_id"]))


def g5d_release_guard(repo_root, work_item_id, lease, setup=None):
    _setup(repo_root, setup)
    return _probing(repo_root, True, ws.release_guard(Path(repo_root), work_item_id, _subst(lease, repo_root)))


def g5d_owner_mutation(repo_root, work_item_id, owner_token, checkpoint_id, step, step_class, now,
                       body=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    inside, raised = None, None
    try:
        with ws.owner_mutation(Path(repo_root), work_item_id, owner_token, checkpoint_id=checkpoint_id,
                               step=step, step_class=step_class, now=now) as claim:
            inside = {"claim": claim, "held": [list(h) for h in ws.held_primitives()],
                      "claims": _claims_listing(repo_root)}
            if body and body.get("raise"):
                raise RuntimeError(body["raise"])
    except Exception as exc:  # noqa: BLE001
        raised = "%s: %s" % (type(exc).__name__, exc)
    report = {"inside": inside, "after": [list(h) for h in ws.held_primitives()],
              "claims": _claims_listing(repo_root)}
    if raised is not None:
        report["raised"] = raised
    return report


def g5d_release_checkpoint(repo_root, work_item_id, checkpoint_id, owner_token, now=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    kwargs = {} if now is None else {"now": now}
    return _probing(repo_root, True, ws.release_checkpoint(
        Path(repo_root), work_item_id, checkpoint_id, owner_token=owner_token, **kwargs))


# --- workflow_state git transitions (port step 5e) --------------------------------------------
# Every wrapper answers `{"result" | "raised", "claims", "held"}` (the claims directory and the held
# lock primitives afterwards, plus the `evidence` and `ownership_evidence` of a refusal), as the Rust
# ops do. `"@probe"`, `"@witness"`, `"@here"` and `"@evidence"` stand for the live `_probe_worktrees`,
# `read_amendment_witness`, this worktree's probed record and `takeover_evidence`; `evidence_set`
# and `evidence_del` edit that evidence and `"@literal:KIND"` is the literal derived from it.

import contextlib as _contextlib  # noqa: E402
import io as _io  # noqa: E402


def _g5e_frame(repo_root, call):
    out = {}
    try:
        out["result"] = call()
    except Exception as exc:  # noqa: BLE001
        out["raised"] = "%s: %s" % (type(exc).__name__, exc)
        evidence = getattr(exc, "evidence", None)
        if evidence is not None:
            out["evidence"] = evidence
        ownership = getattr(exc, "ownership_evidence", None)
        if ownership is not None:
            out["ownership_evidence"] = ownership
    out["claims"] = _claims_listing(repo_root)
    out["held"] = [list(h) for h in ws.held_primitives()]
    return out


def _g5e_probe(repo_root, probe):
    if probe == "@probe":
        return ws._probe_worktrees(Path(repo_root))
    return _subst(probe, repo_root)


def _g5e_witness(repo_root, work_item_id, witness):
    if witness == "@witness":
        return ws.read_amendment_witness(Path(repo_root), work_item_id)
    return _subst(witness, repo_root)


def _g5e_evidence(repo_root, work_item_id, evidence, evidence_set=None, evidence_del=None):
    if evidence is None:
        return None
    if evidence == "@evidence":
        value = ws.takeover_evidence(Path(repo_root), work_item_id)
    else:
        value = _subst(evidence, repo_root)
    for key, item in (evidence_set or {}).items():
        value[key] = _subst(item, repo_root)
    for key in evidence_del or []:
        value.pop(key, None)
    return value


def _g5e_literal(value, work_item_id, checkpoint_id, evidence):
    if isinstance(value, str) and value.startswith("@literal:"):
        kind = value[len("@literal:"):]
        if kind == "takeover":
            return ws.takeover_authorization_literal(work_item_id, evidence, checkpoint_id)
        if kind == "guard-release":
            return ws.guard_release_authorization_literal(evidence["guard"])
        if kind == "recovery":
            return ws.abandoned_guard_recovery_authorization_literal(work_item_id, evidence)
    return value


def g5e_parse_reconciliation_table(repo_root, commit, plan_path=None):
    kwargs = {} if plan_path is None else {"plan_path": plan_path}
    return {str(k): v for k, v in ws.parse_reconciliation_table(Path(repo_root), commit, **kwargs).items()}


def g5e_pre_flight_wfo_ledger_coverage(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return _g5c_in_fixed_tmp(lambda: ws._pre_flight_wfo_ledger_coverage(Path(repo_root), work_item_id))


def g5e_write_findings_record_cli(work_item_id, chdir=None, setup=None):
    if chdir is not None:
        os.chdir(chdir)
    _setup(".", setup)
    buffer = _io.StringIO()
    with _contextlib.redirect_stdout(buffer):
        code = ws._write_findings_record_cli(work_item_id)
    return {"code": code, "stdout": buffer.getvalue()}


def g5e_verify_checkpoint_reachability_conformance(repo_root, commit, work_item_id, setup=None):
    _setup(repo_root, setup)
    return ws.verify_checkpoint_reachability_conformance(repo_root, commit, work_item_id)


def g5e_verify_wfo_ledger_coverage(repo_root, commit, setup=None):
    _setup(repo_root, setup)
    return _g5c_in_fixed_tmp(lambda: ws.verify_wfo_ledger_coverage(repo_root, commit))


def g5e_resolving_commits_trailers(cwd, head, seq, work_item_id, setup=None):
    _setup(".", setup)
    return sorted(ws._resolving_commits_trailers(cwd, head, seq, work_item_id))


def g5e_open_witness_liveness(repo_root, work_item_id, witness, probe, setup=None):
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: list(ws._open_witness_liveness(
        Path(repo_root), work_item_id, _g5e_witness(repo_root, work_item_id, witness),
        _g5e_probe(repo_root, probe))))


def g5e_resolution_visible_anywhere(repo_root, work_item_id, witness, probe, setup=None):
    _setup(repo_root, setup)

    def call():
        found, unreadable = ws._resolution_visible_anywhere(
            Path(repo_root), work_item_id, _g5e_witness(repo_root, work_item_id, witness),
            _g5e_probe(repo_root, probe))
        return [[list(f) for f in found], unreadable]
    return _g5e_frame(repo_root, call)


def g5e_lagging_checks(repo_root, work_item_id, witness, probe, derivable=None, setup=None):
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws._lagging_checks(
        Path(repo_root), work_item_id, _g5e_witness(repo_root, work_item_id, witness),
        _g5e_probe(repo_root, probe), derivable=frozenset(tuple(x) for x in (derivable or []))))


def g5e_bootstrap_derivable_entries(repo_root, work_item_id, probe, here=None, setup=None):
    _setup(repo_root, setup)

    def call():
        live = _g5e_probe(repo_root, probe)
        if here == "@here":
            found = ws._find_probed_worktree(live, ws._git_identity(Path(repo_root))[2],
                                             ws._worktree_git_dir(Path(repo_root)))
        elif here is None:
            found = None
        else:
            found = _subst(here, repo_root)
        rows = [list(x) for x in ws._bootstrap_derivable_entries(live, found, work_item_id)]
        return sorted(rows, key=lambda r: json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")))
    return _g5e_frame(repo_root, call)


def _g5e_locked(repo_root, work_item_id, locked, call):
    if not locked:
        return call()
    with ws.lifecycle_lock(Path(repo_root), work_item_id):
        return call()


def g5e_bootstrap_amendment_witness(repo_root, work_item_id, probe, locked=True, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: _g5e_locked(
        repo_root, work_item_id, locked, lambda: ws._bootstrap_amendment_witness(
            Path(repo_root), work_item_id, _g5e_probe(repo_root, probe))))


def g5e_evaluate_lifecycle(repo_root, work_item_id, side, journal=None, locked=True, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: _g5e_locked(
        repo_root, work_item_id, locked, lambda: list(ws._evaluate_lifecycle(
            Path(repo_root), work_item_id, side,
            journal=None if journal is None else _subst(journal, repo_root)))))


def g5e_enforce_claim_lifecycle(repo_root, work_item_id, locked=True, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: _g5e_locked(
        repo_root, work_item_id, locked, lambda: ws._enforce_claim_lifecycle(Path(repo_root), work_item_id)))


def g5e_assert_amendment_resolution_held(repo_root, work_item_id, journal, setup=None):
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.assert_amendment_resolution_held(
        Path(repo_root), work_item_id, _subst(journal, repo_root)))


def g5e_reserve_amendment_resolution(repo_root, work_item_id, journal, now, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.reserve_amendment_resolution(
        Path(repo_root), work_item_id, _subst(journal, repo_root), now=now))


def g5e_advance_amendment_witness(repo_root, work_item_id, journal=None, commit=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.advance_amendment_witness(
        Path(repo_root), work_item_id, journal=None if journal is None else _subst(journal, repo_root),
        commit=commit))


def g5e_release_amendment_resolution(repo_root, work_item_id, journal_tokens, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.release_amendment_resolution(
        Path(repo_root), work_item_id, journal_tokens))


def _g5e_clear_auth(repo_root, work_item_id, value):
    if isinstance(value, str) and value.startswith("@clear-literal:"):
        digest = ws._witness_sha256(Path(repo_root), work_item_id)
        fn = (ws.amendment_witness_clear_literal if value.endswith("witness")
              else ws.amendment_resolution_clear_literal)
        return fn(work_item_id, digest)
    return _subst(value, repo_root)


def g5e_clear_witness(repo_root, work_item_id, user_authorization, expected_status, literal, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    literal_fn = (ws.amendment_witness_clear_literal if literal == "witness"
                  else ws.amendment_resolution_clear_literal)
    return _g5e_frame(repo_root, lambda: ws._clear_witness(
        Path(repo_root), work_item_id, user_authorization=_g5e_clear_auth(repo_root, work_item_id, user_authorization),
        expected_status=expected_status, literal_fn=literal_fn))


def g5e_clear_amendment_witness(repo_root, work_item_id, user_authorization, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.clear_amendment_witness(
        Path(repo_root), work_item_id, user_authorization=_g5e_clear_auth(repo_root, work_item_id, user_authorization)))


def g5e_clear_amendment_resolution(repo_root, work_item_id, user_authorization, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.clear_amendment_resolution(
        Path(repo_root), work_item_id, user_authorization=_g5e_clear_auth(repo_root, work_item_id, user_authorization)))


def g5e_claim_checkpoint(repo_root, work_item_id, checkpoint_id, now, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.claim_checkpoint(
        Path(repo_root), work_item_id, checkpoint_id, now=now))


def g5e_adopt_claim(repo_root, work_item_id, checkpoint_id, now, state_rel_path=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.adopt_claim(
        Path(repo_root), work_item_id, checkpoint_id, now=now, state_rel_path=state_rel_path))


def g5e_release_checkpoint_start(repo_root, work_item_id, checkpoint_id, now, confirmed_claim_ref=None,
                                 setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.release_checkpoint_start(
        Path(repo_root), work_item_id, checkpoint_id, now=now, confirmed_claim_ref=confirmed_claim_ref))


def g5e_release_checkpoint_start_confirmed(repo_root, work_item_id, checkpoint_id, user_confirmation, now,
                                           setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.release_checkpoint_start_confirmed(
        Path(repo_root), work_item_id, checkpoint_id, user_confirmation=user_confirmation, now=now))


def g5e_take_over_claim(repo_root, work_item_id, checkpoint_id, now, user_authorization=None, evidence=None,
                        guard_release_authorization=None, evidence_set=None, evidence_del=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)

    def call():
        live = _g5e_evidence(repo_root, work_item_id, evidence, evidence_set, evidence_del)
        return ws.take_over_claim(
            Path(repo_root), work_item_id, checkpoint_id, now=now,
            user_authorization=_g5e_literal(user_authorization, work_item_id, checkpoint_id, live),
            evidence=live,
            guard_release_authorization=_g5e_literal(guard_release_authorization, work_item_id,
                                                     checkpoint_id, live))
    return _g5e_frame(repo_root, call)


def g5e_take_over_claim_window(repo_root, work_item_id, checkpoint_id, now, evidence, observed_oid, guard,
                               evidence_set=None, evidence_del=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws._take_over_claim_window(
        Path(repo_root), work_item_id, checkpoint_id, now=now,
        evidence=_g5e_evidence(repo_root, work_item_id, evidence, evidence_set, evidence_del),
        observed_oid=_subst(observed_oid, repo_root), guard=_subst(guard, repo_root)))


def g5e_recover_abandoned_destructive_guard(repo_root, work_item_id, checkpoint_id, now, user_authorization=None,
                                            evidence=None, evidence_set=None, evidence_del=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)

    def call():
        live = _g5e_evidence(repo_root, work_item_id, evidence, evidence_set, evidence_del)
        return ws.recover_abandoned_destructive_guard(
            Path(repo_root), work_item_id, checkpoint_id, now=now,
            user_authorization=_g5e_literal(user_authorization, work_item_id, checkpoint_id, live),
            evidence=live)
    return _g5e_frame(repo_root, call)


def g5e_resolve_checkpoint_ownership(repo_root, work_item, work_item_id, selected_id, now, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: list(ws.resolve_checkpoint_ownership(
        Path(repo_root), _subst(work_item, repo_root), work_item_id, selected_id, now=now)))


# --- validate_state and its closure (port slice 3b) -----------------------------------------
# `repo_root` travels as `str`; every wrapper only converts and calls the real function.


def ps_validate_state(state, registry=None, repo_root=None):
    return workflow_state.validate_state(
        state, registry=registry, repo_root=None if repo_root is None else Path(repo_root))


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


def _seam_exception(spec):
    name, message = spec["raise"]
    cls = getattr(workflow_state, name, None) or getattr(fp, name, None) or getattr(workflow_state.gate_policy, name)
    return cls(message)


def _seam_call(seam, key):
    spec = (seam or {}).get(key)
    if spec is None:
        raise NotImplementedError("%s is not canned by this case" % key)
    if isinstance(spec, dict) and "raise" in spec:
        raise _seam_exception(spec)
    return spec


@contextlib.contextmanager
def _ps3_seam(seam):
    saved = (
        fp.compute_review_content_id_plan_stage_for_work_item,
        workflow_state.approval_review_content_id,
        workflow_state.gate_policy.effective_policy,
        workflow_state.gate_policy.gate_mode,
    )
    fp.compute_review_content_id_plan_stage_for_work_item = (
        lambda repo_root, work_item_id, **kw: (_seam_call(seam, "plan_id"), {}))
    workflow_state.approval_review_content_id = lambda *a, **kw: _seam_call(seam, "impl_id")
    workflow_state.gate_policy.effective_policy = lambda *a, **kw: _seam_call(seam, "effective")
    if (seam or {}).get("mode") is not None:  # else the real `gate_mode` answers (slice GP-1)
        workflow_state.gate_policy.gate_mode = lambda *a, **kw: _seam_call(seam, "mode")
    try:
        yield
    finally:
        (fp.compute_review_content_id_plan_stage_for_work_item,
         workflow_state.approval_review_content_id,
         workflow_state.gate_policy.effective_policy,
         workflow_state.gate_policy.gate_mode) = saved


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


# --- slice 3c-4b: the acceptance, finding, reopen and gate-policy adoption helpers -------------
_GP_SEAM_NAMES = ("reopen_candidate", "position_of")


def _ps6_exception(key, name, text):
    """The exception of a canned `{"raise": [class, text]}`: `str(exc)` is `text` (an
    `EvidenceRefusedError` takes its `code` from the text before the first ': ')."""
    # The modules of the Rust shim's class table (`errors::is_workflow_class`): workflow_state's own
    # namespace and the classes of workflow_fingerprint, workflow_gate_policy and workflow_forge.
    cls = None
    for module in (workflow_state, workflow_state.gate_policy, workflow_state.fingerprint,
                   workflow_state.gate_policy.forge):
        cls = getattr(module, name, None)
        if cls is not None:
            break
    if not (isinstance(cls, type) and issubclass(cls, BaseException)):
        return ValueError("seam %s: %s is not a workflow exception class" % (key, name))
    exc = cls.__new__(cls)
    Exception.__init__(exc, text)
    if name == "EvidenceRefusedError":
        exc.code = text.split(": ", 1)[0]
    return exc


def _ps6_answer(seam, key, args):
    """The canned answer of `key`. A spec is `{"ret": v}` (a missing `ret` is `None`),
    `{"raise": [class, text]}` or `{"ret_by_arg": {...}}`, with an optional `expect` pinning the
    positional arguments (without `repo_root`; a non-list `expect` never matches) and `ret_by_arg`
    mapping the compact sorted JSON of the arguments to the answer. A malformed spec is
    `ValueError: seam <key>: malformed spec`."""
    spec = (seam or {}).get(key)
    if spec is None:
        raise NotImplementedError("%s is not canned by this case" % key)
    if not isinstance(spec, dict):
        raise ValueError("seam %s: malformed spec" % key)
    if "raise" in spec and not (isinstance(spec["raise"], list) and len(spec["raise"]) == 2
                                and all(isinstance(x, str) for x in spec["raise"])):
        raise ValueError("seam %s: malformed spec" % key)
    if "ret_by_arg" in spec and not isinstance(spec["ret_by_arg"], dict):
        raise ValueError("seam %s: malformed spec" % key)
    if "expect" in spec:
        expect = spec["expect"]
        if not isinstance(expect, list) or json.loads(json.dumps(args)) != expect:
            raise NotImplementedError("%s: unexpected arguments" % key)
    if "ret_by_arg" in spec:
        text = json.dumps(args, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
        if text not in spec["ret_by_arg"]:
            raise NotImplementedError("%s: no answer for the arguments" % key)
        return copy.deepcopy(spec["ret_by_arg"][text])
    if "raise" in spec:
        raise _ps6_exception(key, *spec["raise"])
    return copy.deepcopy(spec.get("ret"))


#: The default of the `seam` argument: a case without one runs the real (native since GP-3)
#: `reopen_candidate` and `position_of`; an explicit `seam`, `null` included, is canned.
_PS6_NATIVE = object()


@contextlib.contextmanager
def _ps6_seam(seam):
    """Patches `workflow_gate_policy.reopen_candidate` and `position_of` with the case's canned
    answers (they test the reopen logic in isolation); with no `seam` argument nothing is patched
    and both run for real (native in the port since GP-3). Everything else (GP-1, GP-2) always
    runs for real on both sides."""
    if seam is _PS6_NATIVE:
        yield
        return
    gp = workflow_state.gate_policy
    saved = {n: getattr(gp, n) for n in _GP_SEAM_NAMES}

    def rooted(name):
        return lambda repo_root, *a, **kw: _ps6_answer(
            seam, name, list(a) + ([kw["identity_at_head"]] if "identity_at_head" in kw else []))

    for n in _GP_SEAM_NAMES:
        setattr(gp, n, rooted(n))
    try:
        yield
    finally:
        for n, v in saved.items():
            setattr(gp, n, v)


def ps6__acceptance_reachability_blocker(repo_root, work_item_id, work_item):
    return workflow_state._acceptance_reachability_blocker(Path(repo_root), work_item_id, work_item)


def ps6_assert_finding_dispositions_recorded(repo_root, state, work_item_id):
    return workflow_state.assert_finding_dispositions_recorded(Path(repo_root), state, work_item_id)


def ps6__finding_dispositions_cli(repo_root, work_item_id):
    buffer = io.StringIO()
    with contextlib.redirect_stdout(buffer):
        code = workflow_state._finding_dispositions_cli(Path(repo_root), work_item_id)
    return [code, buffer.getvalue()]


def ps6_build_acceptance_satisfaction(evaluation, now, workflow_release):
    import workflow_protocol
    saved = workflow_protocol.WORKFLOW_RELEASE
    workflow_protocol.WORKFLOW_RELEASE = workflow_release
    try:
        return workflow_state.build_acceptance_satisfaction(evaluation, now=now)
    finally:
        workflow_protocol.WORKFLOW_RELEASE = saved


def ps6_gate_policy_adoption_lowering(adoption_before, floor_before, policy):
    return workflow_state.gate_policy_adoption_lowering(adoption_before, floor_before, policy)


def ps6_assert_gate_policy_fields_unchanged_or_tightened(repo_root, commit):
    return workflow_state.assert_gate_policy_fields_unchanged_or_tightened(Path(repo_root), commit)


def ps6_record_gate_policy_adoption(state, policy, confirmation, now, lowered):
    return workflow_state.record_gate_policy_adoption(
        state, policy=policy, confirmation=confirmation, now=now, lowered=lowered)


def ps6_reopen_work_item(state, work_item_id, cause, fact, now, repo_root, seam=_PS6_NATIVE):
    with _ps6_seam(seam):
        return workflow_state.reopen_work_item(
            state, work_item_id, cause=cause, fact=fact, now=now, repo_root=Path(repo_root))


def ps6_reopen_for_stored_fact(repo_root, state, work_item_id, now, seam=_PS6_NATIVE):
    with _ps6_seam(seam):
        result = workflow_state.reopen_for_stored_fact(Path(repo_root), state, work_item_id, now=now)
    return list(result)


def _ps6_order(value):
    """The key order of every dict of `value`: a dict as `[[key, order(item)], ...]`."""
    if isinstance(value, dict):
        return [[k, _ps6_order(v)] for k, v in value.items()]
    if isinstance(value, list):
        return [_ps6_order(v) for v in value]
    return value


def ps6_key_order_of_record_gate_policy_adoption(state, policy, confirmation, now, lowered):
    return _ps6_order(ps6_record_gate_policy_adoption(state, policy, confirmation, now, lowered))


def ps6_key_order_of_reopen_work_item(state, work_item_id, cause, fact, now, repo_root, seam=_PS6_NATIVE):
    return _ps6_order(ps6_reopen_work_item(state, work_item_id, cause, fact, now, repo_root, seam))


# --- workflow_gate_policy (port slice GP-1) ---------------------------------------------------
# Most functions take decoded JSON and are called directly; these wrappers carry what JSON
# cannot: a `bytes` argument as a Latin-1 string, the `*parts` of `key_string`, and the
# evidence `_next_seq` changes in place (answered with the new value).
import workflow_gate_policy as gate_policy  # noqa: E402


def gp_parse_gp(raw):
    return list(gate_policy._parse_gp(raw.encode("latin-1")))


def gp_parse_policy_bytes(raw):
    return gate_policy._parse_policy_bytes(raw.encode("latin-1"))


def gp_key_string(parts):
    return gate_policy.key_string(*parts)


def gp_next_seq(evidence):
    seq = gate_policy._next_seq(evidence)
    return [evidence, seq]


# --- workflow_gate_policy, the git-history half (port slice GP-2) -----------------------------
# Every wrapper runs `setup` in the case's cwd first (`write` with `text` or `b64`, `symlink` with
# `to`, `mkdir`, `remove`, `git` argv), then the call. With `twice` the call is made twice in this
# one process and both outcomes come back as `[{"result" | "raised"}, ...]`: the second call reads
# the module caches the first one filled. Bytes travel as Latin-1 strings.


def _gp2_setup(steps):
    for step in steps or []:
        if "write" in step:
            path = step["write"]
            os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
            data = base64.b64decode(step["b64"]) if "b64" in step else step["text"].encode()
            with open(path, "wb") as handle:
                handle.write(data)
        elif "symlink" in step:
            os.makedirs(os.path.dirname(step["symlink"]) or ".", exist_ok=True)
            os.symlink(step["to"], step["symlink"])
        elif "mkdir" in step:
            os.makedirs(step["mkdir"], exist_ok=True)
        elif "remove" in step:
            os.remove(step["remove"])
        elif "git" in step:
            subprocess.run(["git", *step["git"]], check=True, capture_output=True)
        else:
            raise ValueError("unknown setup step %r" % (step,))


def _gp2_outcome(call, twice, between=None):
    """`call()`, or with `twice` both outcomes of two calls with the `between` steps run after the
    first (removing a git object there shows what the second call reads from the caches)."""
    if not twice:
        return call()
    out = []
    for n in range(2):
        if n:
            _gp2_setup(between)
        try:
            out.append({"result": call()})
        except Exception as exc:  # noqa: BLE001
            out.append({"raised": "%s: %s" % (type(exc).__name__, exc)})
    return out


def _gp2_blobs(repo_root):
    key = str(Path(repo_root))
    return {sha: body.decode("latin-1") for (root, sha), body in sorted(gate_policy._BLOB_CACHE.items())
            if root == key}


def gp2_git(repo_root, args, input=None, check=True, setup=None):
    _gp2_setup(setup)
    extra = {} if input is None else {"input": _b(input)}
    done = gate_policy._git(Path(repo_root), *args, check=check, **extra)
    return {"returncode": done.returncode, "stdout": done.stdout.decode("latin-1"),
            "stderr": done.stderr.decode("latin-1")}


def gp2_git_text(repo_root, args, setup=None):
    _gp2_setup(setup)
    return gate_policy._git_text(Path(repo_root), *args)


def gp2_head_commit(repo_root, setup=None, **rev):
    _gp2_setup(setup)
    return gate_policy.head_commit(Path(repo_root), **rev)


def gp2_blob_shas(repo_root, commits, path, setup=None):
    _gp2_setup(setup)
    return gate_policy._blob_shas(Path(repo_root), commits, Path(path))


def gp2_prefetch_blobs(repo_root, shas, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: [gate_policy._prefetch_blobs(Path(repo_root), shas), _gp2_blobs(repo_root)][1],
                        twice)


def gp2_blob(repo_root, sha, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: gate_policy._blob(Path(repo_root), sha).decode("latin-1"), twice, between)


def gp2_load_gp(repo_root, shas, chunk=None, setup=None):
    _gp2_setup(setup)
    extra = {} if chunk is None else {"chunk": chunk}
    gate_policy._load_gp(Path(repo_root), shas, **extra)
    key = str(Path(repo_root))
    return {"gp": {sha: list(v) for (root, sha), v in sorted(gate_policy._GP_CACHE.items()) if root == key},
            "blobs": sorted(_gp2_blobs(repo_root))}


def gp2_gp_fields(repo_root, blob_sha, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: list(gate_policy._gp_fields(Path(repo_root), blob_sha)), twice, between)


def gp2_history(repo_root, head=None, setup=None):
    _gp2_setup(setup)
    history = gate_policy._history(Path(repo_root), head)
    if history is None:
        return None
    return {"head": history.head, "commits": history.commits, "parents": history.parents,
            "state_blobs": history._state_blobs, "policy_blobs": history._policy_blobs,
            "blobs": sorted(_gp2_blobs(repo_root))}


def gp2_history_call(repo_root, call, args=(), head=None, twice=False, setup=None, between=None):
    """`call` on the history of `head`: a `_History` method or a module function taking it."""
    _gp2_setup(setup)
    root = Path(repo_root)
    history = gate_policy._history(root, head)

    def run():
        if call in ("gp", "first_parent_gp"):
            return list(getattr(history, call)(*args))
        if call in ("other_parents", "policy_blob"):
            return getattr(history, call)(*args)
        if call == "_adoption_digests_held":
            return sorted(gate_policy._adoption_digests_held(history, *args))
        if call in ("_introduces_adoption", "_check_adoption_change", "_merge_bases",
                    "_check_floor_change", "_range_for_floor"):
            return getattr(gate_policy, call)(history, *args)
        if call == "_committed_gp":
            return list(gate_policy._committed_gp(history))
        if call == "observed_file_versions":
            return gate_policy.observed_file_versions(root, history, include_working=args[0])
        if call == "_virtual_floor":
            floor, observed = gate_policy._virtual_floor(root, args[0], history, args[1],
                                                         include_working=args[2])
            return [floor, observed]
        raise ValueError("unknown call %r" % (call,))

    return _gp2_outcome(run, twice, between)


def gp2_commit_trailer(repo_root, commit, key, setup=None):
    _gp2_setup(setup)
    return gate_policy._commit_trailer(Path(repo_root), commit, key)


def gp2_adoption_merge_cause(repo_root, head=None, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: gate_policy.adoption_merge_cause(Path(repo_root), head), twice, between)


def gp2_verify_gate_policy_provenance(repo_root, head=None, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: gate_policy.verify_gate_policy_provenance(Path(repo_root), head), twice, between)


def gp2_assert_gate_policy_fields_unchanged_or_tightened(repo_root, commit, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(
        lambda: gate_policy.assert_gate_policy_fields_unchanged_or_tightened(Path(repo_root), commit), twice, between)


def gp2_gate_lowering_event(repo_root, state=None, head=None, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: gate_policy.gate_lowering_event(Path(repo_root), state, head), twice, between)


def gp2_read_policy_file(repo_root, setup=None):
    _gp2_setup(setup)
    return gate_policy.read_policy_file(Path(repo_root))


def gp2_working_file_differs_from_head(repo_root, setup=None):
    _gp2_setup(setup)
    return gate_policy.working_file_differs_from_head(Path(repo_root))


def gp2_effective_policy(repo_root, state=None, ignore_file=False, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(
        lambda: gate_policy.effective_policy(Path(repo_root), state, ignore_file=ignore_file), twice, between)


def gp2_record_gate_policy_floor(repo_root, state, now, twice=False, setup=None, between=None):
    _gp2_setup(setup)

    def run():
        result = gate_policy.record_gate_policy_floor(Path(repo_root), state, now)
        return {"same": result is state, "state": result}

    return _gp2_outcome(run, twice, between)


def gp2_verify_check(repo_root, state=None, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: list(gate_policy.verify_check(Path(repo_root), state)), twice, between)


def gp2_clear_caches(repo_root, setup=None):
    """The three cache sizes after an `effective_policy`, after `clear_caches()`, and after a
    second `effective_policy`."""
    _gp2_setup(setup)

    def sizes():
        return [len(gate_policy._BLOB_CACHE), len(gate_policy._GP_CACHE), len(gate_policy._HISTORY_CACHE)]

    first = gate_policy.effective_policy(Path(repo_root))
    filled = sizes()
    gate_policy.clear_caches()
    cleared = sizes()
    second = gate_policy.effective_policy(Path(repo_root))
    return {"filled": filled, "cleared": cleared, "again": sizes(), "same": first == second}


# --- workflow_gate_policy, the evidence half (port slice GP-3) --------------------------------
# Every wrapper runs `setup` (GP-2's steps) in the case's cwd, then the call with `Path(repo_root)`.
# A `(new_state, result)` answer is a list. `evaluate_gate` and
# `assert_acceptance_evidence_current` answer the two `workflow_state` gate-status functions the port
# does not have yet (slices 5f/5g) from `gate_status` ({"<function>": <status>}); a function the case
# does not can raises `NotImplementedError`, so the real one never runs.


@contextlib.contextmanager
def _gp3_gate_status(gate_status):
    """Cans the two gate wrappers from `gate_status`; `"@native"` runs the real ones (slice 5f)."""
    if gate_status == "@native":
        yield
        return
    names = ("plan_approval_gate_status", "technical_approval_gate_status")
    saved = {n: getattr(workflow_state, n) for n in names}

    def canned(name):
        def answer(repo_root, state, work_item_id):
            if gate_status is None or name not in gate_status:
                raise NotImplementedError("%s is not canned by this case" % name)
            return copy.deepcopy(gate_status[name])
        return answer

    for n in names:
        setattr(workflow_state, n, canned(n))
    try:
        yield
    finally:
        for n, v in saved.items():
            setattr(workflow_state, n, v)


def gp3_identity_at(repo_root, work_item_id, work_item, head, setup=None):
    _gp2_setup(setup)
    return gate_policy.identity_at(Path(repo_root), work_item_id, work_item, head)


def gp3_anchor_of(repo_root, work_item_id, work_item, setup=None):
    _gp2_setup(setup)
    return gate_policy.anchor_of(Path(repo_root), work_item_id, work_item)


def gp3_is_ancestor(repo_root, ancestor, descendant, setup=None):
    _gp2_setup(setup)
    return gate_policy.is_ancestor(Path(repo_root), ancestor, descendant)


def gp3_position_of(repo_root, work_item_id, work_item, head, identity_at_head=None, anchor=None, setup=None):
    _gp2_setup(setup)
    return gate_policy.position_of(Path(repo_root), work_item_id, work_item, head,
                                   identity_at_head=identity_at_head, anchor=anchor)


def gp3_current_at_anchor(repo_root, work_item_id, work_item, head, identity_at_head=None, anchor=None,
                          setup=None):
    _gp2_setup(setup)
    return gate_policy.current_at_anchor(Path(repo_root), work_item_id, work_item, head,
                                         identity_at_head=identity_at_head, anchor=anchor)


def gp3_require_head(repo_root, head, prefix, setup=None):
    _gp2_setup(setup)
    return gate_policy._require_head(Path(repo_root), head, prefix)


def gp3_ingest_functional_evidence(repo_root, state, work_item_id, record, now, setup=None):
    _gp2_setup(setup)
    return list(gate_policy.ingest_functional_evidence(Path(repo_root), state, work_item_id, record, now=now))


def gp3_functional_record_current(repo_root, work_item_id, work_item, record, anchor=None, setup=None):
    _gp2_setup(setup)
    return gate_policy.functional_record_current(Path(repo_root), work_item_id, work_item, record, anchor=anchor)


def gp3_ingest_pr_facts(repo_root, state, work_item_id, payload, now, repository=None, setup=None):
    _gp2_setup(setup)
    return list(gate_policy.ingest_pr_facts(Path(repo_root), state, work_item_id, payload, now=now,
                                            repository=repository))


def gp3_store_workflow_pr_fact(repo_root, state, work_item_id, query, now, run_ref=None, setup=None):
    _gp2_setup(setup)
    return list(gate_policy.store_workflow_pr_fact(Path(repo_root), state, work_item_id, query, now=now,
                                                   run_ref=run_ref))


def gp3_actionable_pr_keys(repo_root, state, work_item_id, policy, setup=None):
    _gp2_setup(setup)
    return gate_policy.actionable_pr_keys(Path(repo_root), state, work_item_id, policy)


def gp3_reopen_candidate(repo_root, state, work_item_id, policy, setup=None):
    _gp2_setup(setup)
    return gate_policy.reopen_candidate(Path(repo_root), state, work_item_id, policy)


def gp3_apply_invalidation(repo_root, state, work_item_id, fact, previous=None, setup=None):
    _gp2_setup(setup)
    result = gate_policy.apply_invalidation(Path(repo_root), state, work_item_id, fact, previous=previous)
    return {k: list(v) if isinstance(v, tuple) else v for k, v in result.items()}


def gp3_evaluate_gate(repo_root, state, work_item_id, gate_id, gate_status=None, setup=None):
    _gp2_setup(setup)
    with _gp3_gate_status(gate_status):
        return gate_policy.evaluate_gate(Path(repo_root), state, work_item_id, gate_id)


def gp3_assert_acceptance_evidence_current(repo_root, state, work_item_id, gate_status=None, setup=None):
    _gp2_setup(setup)
    with _gp3_gate_status(gate_status):
        return gate_policy.assert_acceptance_evidence_current(Path(repo_root), state, work_item_id)


def gp3_pr_approved_requirements(repo_root, state, work_item_id, setup=None):
    _gp2_setup(setup)
    return gate_policy.pr_approved_requirements(Path(repo_root), state, work_item_id)


# --- workflow_forge (slice FG) ------------------------------------------------
# Every `forge_*` wrapper answers {"result": ...} or {"raised": "Class: message"}. The optional
# `setup` steps run first in the working directory: the GP-2 steps (`write`, `symlink`,
# `mkdir`, `remove`, `git`) plus `chmod` (path, `mode` an int) and `gitlink` (a directory that
# gets a `git` symlink to the git found on the inherited PATH). Then `env` sets `PATH` (a list
# of entries joined with ":") and `TMPDIR` (a string; null removes it) in the process
# environment, and the `tempfile` cache is cleared (the Rust `gettempdir()` caches nothing).
# `{HOME}` and `{CWD}` in a step, an `env` value or a path argument are the run's HOME and
# working directory. The functions that run
# git or gh need an explicit PATH (the no-network guard, `test_forge_guard.py`). In the answer,
# the real paths of the `parity` argument (the harness's `{PARITY}`), HOME and the working
# directory read `<PARITY>`, `<HOME>` and `<CWD>`.

import workflow_forge as forge  # noqa: E402

_FG_NEEDS_PATH = {"git", "origin_repository", "worktree_roots", "resolve_gh", "default_run",
                  "query_forge_pr_facts"}


def _fg_expand(value, home):
    if isinstance(value, str):
        return value.replace("{HOME}", home).replace("{CWD}", os.getcwd())
    if isinstance(value, list):
        return [_fg_expand(v, home) for v in value]
    if isinstance(value, dict):
        return {k: _fg_expand(v, home) for k, v in value.items()}
    return value


def _fg_prepare(op, setup, env):
    home = os.environ["HOME"]
    git = shutil.which("git")
    for step in _fg_expand(setup or [], home):
        if "chmod" in step:
            os.chmod(step["chmod"], step["mode"])
        elif "gitlink" in step:
            os.makedirs(step["gitlink"], exist_ok=True)
            os.symlink(git, os.path.join(step["gitlink"], "git"))
        else:
            _gp2_setup([step])
    env = env or {}
    if op in _FG_NEEDS_PATH and not isinstance(env.get("PATH"), list):
        raise SystemExit("forge_%s needs an explicit env PATH list" % op)
    for name in ("PATH", "TMPDIR"):
        if name in env:
            value = _fg_expand(env[name], home)
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = ":".join(value) if isinstance(value, list) else value
    tempfile.tempdir = None


def _fg_rel(value, pairs):
    if isinstance(value, str):
        for real, token in pairs:
            value = value.replace(real, token)
        return value
    if isinstance(value, list):
        return [_fg_rel(v, pairs) for v in value]
    if isinstance(value, dict):
        return {k: _fg_rel(v, pairs) for k, v in value.items()}
    return value


def _fg_call(op, call, setup=None, env=None, parity=None, extra=None):
    pairs = [(os.path.realpath(os.environ["HOME"]), "<HOME>"), (os.path.realpath(os.getcwd()), "<CWD>")]
    if parity:
        pairs.append((os.path.realpath(parity), "<PARITY>"))
    pairs.sort(key=lambda p: -len(p[0]))
    _fg_prepare(op, setup, env)
    home = os.environ["HOME"]
    try:
        out = {"result": call(lambda v: _fg_expand(v, home))}
    except Exception as exc:  # noqa: BLE001
        out = {"raised": "%s: %s" % (type(exc).__name__, exc)}
    if extra is not None:
        out.update(extra())
    return _fg_rel(out, pairs)


_FG_FIRST = forge._FIRST_INSTANT


def _fg_instant(moment):
    """A datetime as microseconds since 0001-01-01T00:00Z (its UTC instant), or None."""
    if moment is None:
        return None
    d = moment - _FG_FIRST
    return (d.days * 86400 + d.seconds) * 1000000 + d.microseconds


def forge_gh_argv(repository, queried_commit, *gh_path, parity=None):
    return _fg_call("gh_argv", lambda x: forge.gh_argv(repository, queried_commit, *gh_path), parity=parity)


def forge_git(repo_root, args, setup=None, env=None, parity=None):
    return _fg_call("git", lambda x: forge._git(Path(x(repo_root)), *x(args)), setup, env, parity)


def forge_origin_repository(repo_root, setup=None, env=None, parity=None):
    return _fg_call("origin_repository", lambda x: forge.origin_repository(Path(x(repo_root))), setup, env, parity)


def forge_under(path, parent):
    return _fg_call("under", lambda x: forge._under(Path(path), Path(parent)))


def forge_world_writable(path, setup=None, parity=None):
    return _fg_call("world_writable", lambda x: forge._world_writable(Path(x(path))), setup, None, parity)


def forge_temp_roots(setup=None, env=None, parity=None):
    """`_temp_roots()` iterates a set of str (hash order, DIV-HASH-SEED-ORDER): answered sorted,
    after the paths are written with their tokens (so the order does not depend on where the run is)."""
    out = _fg_call("temp_roots", lambda x: [str(p) for p in forge._temp_roots()], setup, env, parity)
    if "result" in out:
        out["result"] = sorted(out["result"])
    return out


def forge_worktree_roots(repo_root, setup=None, env=None, parity=None):
    return _fg_call("worktree_roots", lambda x: [str(p) for p in forge._worktree_roots(Path(x(repo_root)))],
                    setup, env, parity)


def forge_resolve_gh(repo_root, setup=None, env=None, parity=None):
    return _fg_call("resolve_gh", lambda x: forge.resolve_gh(Path(x(repo_root))), setup, env, parity)


def forge_default_run(argv, timeout, setup=None, env=None, parity=None):
    return _fg_call("default_run", lambda x: forge._default_run(x(argv), timeout), setup, env, parity)


def forge_check_state(entry):
    return _fg_call("check_state", lambda x: forge._check_state(entry))


def forge_check_time(value):
    return _fg_call("check_time", lambda x: _fg_instant(forge._check_time(value)))


def forge_check_identity(entry):
    return _fg_call("check_identity", lambda x: list(forge._check_identity(entry)))


def forge_standing_state(group):
    return _fg_call("standing_state", lambda x: forge._standing_state(group))


def forge_checks(rollup):
    return _fg_call("checks", lambda x: forge._checks(rollup))


def forge_derive(record, owner_type=None):
    return _fg_call("derive", lambda x: forge._derive(record, owner_type))


def forge_parse_forge_raw(raw, repository, queried_commit, owner_type=None):
    return _fg_call("parse_forge_raw", lambda x: forge.parse_forge_raw(raw, repository, queried_commit, owner_type))


def forge_owner_argv(repository, *gh_path):
    return _fg_call("owner_argv", lambda x: forge.owner_argv(repository, *gh_path))


def forge_parse_owner_raw(raw):
    return _fg_call("parse_owner_raw", lambda x: forge.parse_owner_raw(raw))


def forge_query_forge_pr_facts(repo_root, queried_commit, run=None, resolve=None, setup=None, env=None,
                               parity=None):
    """`run`: null for `_default_run`, or {"stdout": str} for a canned run that also reports the argv
    and timeout it was given. The first call answers `stdout`; a later one (the owner-type query)
    raises `ForgeUnavailableError(owner_fails)` when that is given, else answers `owner_stdout`
    when given, else `stdout`. `resolve`: null for `resolve_gh`, or the {path, sha256} to answer."""
    seen = []

    def canned(argv, timeout):
        first = not seen
        seen.append({"argv": list(argv), "timeout": timeout})
        if first:
            return run["stdout"]
        if "owner_fails" in run:
            raise forge.ForgeUnavailableError(run["owner_fails"])
        return run.get("owner_stdout", run["stdout"])

    def call(x):
        kwargs = {}
        if run is not None:
            kwargs["run"] = canned
        if resolve is not None:
            kwargs["resolve"] = lambda root: x(resolve)
        return forge.query_forge_pr_facts(Path(x(repo_root)), queried_commit, **kwargs)

    extra = (lambda: {"runs": seen}) if run is not None else None
    return _fg_call("query_forge_pr_facts", call, setup, env, parity, extra)


# --- workflow_protocol (port step 6, slice P1) -------------------------------
# `Row.covers` and `Row.remedy_commands_for` are methods of a catalogue row, which JSON cannot
# carry: the row travels by its id and is looked up as `ROWS_BY_ID[row_id]`.

import workflow_protocol as protocol  # noqa: E402


def protocol_row_covers(row_id, phase, version):
    return protocol.ROWS_BY_ID[row_id].covers(phase, version)


def protocol_remedy_commands_for(row_id, phase, version):
    return protocol.ROWS_BY_ID[row_id].remedy_commands_for(phase, version)


# --- workflow_state step 5f ---------------------------------------------------
# Every `g5f_*` wrapper runs the optional `setup` steps (`_setup`), then answers
# {"result": ...} or {"raised": "Class: message"} plus the exception's `evidence` and `errors`;
# with `observe` the index (`git ls-files -s`) and HEAD afterwards. Temp names are the fixed
# ones of 5c. The forge transitions take a canned `run` (as `forge_query_forge_pr_facts`) and a
# canned `resolve` ({path, sha256}); both are required, so no case can reach a real `gh`. With
# `PARITY_KEY_ORDER` set (a case `env`), the result is answered as its
# `json.dumps(indent=2)` text, so the case pins the dicts' key order.

def _g5f_git_text(repo_root, *args):
    done = _subprocess.run(["git", *args], cwd=repo_root, capture_output=True)
    return done.stdout.decode("utf-8", "replace") if done.returncode == 0 else None


def _g5f_frame(repo_root, call, setup=None, observe=False, extra=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    out = {}
    try:
        out["result"] = call()
    except Exception as exc:  # noqa: BLE001
        out["raised"] = "%s: %s" % (type(exc).__name__, exc)
        evidence = getattr(exc, "evidence", None)
        if evidence is not None:
            out["evidence"] = evidence
        errors = getattr(exc, "errors", None)
        if isinstance(errors, list):
            out["errors"] = errors
    if os.environ.get("PARITY_KEY_ORDER"):
        for key in ("result", "evidence"):
            if key in out:
                out[key] = json.dumps(out[key], indent=2)
    if observe:
        out["index"] = _g5f_git_text(repo_root, "ls-files", "-s")
        head = _g5f_git_text(repo_root, "rev-parse", "--verify", "-q", "HEAD")
        out["head"] = head.strip() if head else None
    if extra is not None:
        out.update(extra())
    return out


def _g5f_plan(plan):
    if plan is None:
        return None
    return {k: list(v) if isinstance(v, tuple) else v for k, v in plan._asdict().items()}


def _g5f_state_path(state_path):
    return {} if state_path is None else {"state_path": Path(state_path)}


def g5f_load_pre_amendment_snapshot(repo_root, work_item_id, plan_path, registry_path, entry, setup=None):
    return _g5f_frame(repo_root, lambda: list(ws.load_pre_amendment_snapshot(
        Path(repo_root), work_item_id, plan_path, registry_path, entry)), setup)


def g5f_prove_plan_approval_index_closure(repo_root, journal, setup=None):
    return _g5f_frame(repo_root, lambda: ws.prove_plan_approval_index_closure(Path(repo_root), journal),
                      setup, observe=True)


def g5f_stage_plan_approval_commit_paths(repo_root, paths, setup=None):
    return _g5f_frame(repo_root, lambda: ws.stage_plan_approval_commit_paths(Path(repo_root), tuple(paths)),
                      setup, observe=True)


def g5f_plan_approval_member_bytes(repo_root, path, setup=None):
    def call():
        got = ws._plan_approval_member_bytes(Path(repo_root) / path)
        return None if got is None else got.decode("latin-1")
    return _g5f_frame(repo_root, call, setup)


def g5f_assert_plan_approval_members_fresh(repo_root, work_item_id, plan, setup=None):
    def call():
        if plan == "@live":
            p = fp.resolve_plan_stage_approval_commit_paths(Path(repo_root), work_item_id, ws.DEFAULT_STATE_PATH)
        else:
            p = fp.PlanApprovalCommitPlan(**{k: tuple(v) if isinstance(v, list) else v for k, v in plan.items()})
        return ws.assert_plan_approval_members_fresh(Path(repo_root), work_item_id, p)
    return _g5f_frame(repo_root, call, setup)


def g5f_resolve_fresh_plan_approval_members(repo_root, work_item_id, state_path=None, setup=None):
    return _g5f_frame(repo_root, lambda: _g5f_plan(ws.resolve_fresh_plan_approval_members(
        Path(repo_root), work_item_id, **_g5f_state_path(state_path))), setup)


def g5f_assert_plan_approval_member_set_unchanged(repo_root, journal, state_path=None, setup=None):
    return _g5f_frame(repo_root, lambda: _g5f_plan(ws.assert_plan_approval_member_set_unchanged(
        Path(repo_root), journal, **_g5f_state_path(state_path))), setup)


def g5f_stage_plan_approval_members(repo_root, journal, mode, resolution_held=None, setup=None):
    return _g5f_frame(repo_root, lambda: ws.stage_plan_approval_members(
        Path(repo_root), journal, mode=mode, resolution_held=resolution_held), setup, observe=True)


def g5f_implementing_entry_status(repo_root, work_item, base_commit, head="HEAD", setup=None):
    return _g5f_frame(repo_root, lambda: ws.implementing_entry_status(
        Path(repo_root), work_item, base_commit, head), setup)


def g5f_implementing_entry_reachable(repo_root, work_item, base_commit, head="HEAD", setup=None):
    return _g5f_frame(repo_root, lambda: ws.implementing_entry_reachable(
        Path(repo_root), work_item, base_commit, head), setup)


def g5f_verify_implementation_provenance_interval(repo_root, work_item, base_commit, head="HEAD", setup=None):
    return _g5f_frame(repo_root, lambda: ws.verify_implementation_provenance_interval(
        Path(repo_root), work_item, base_commit, head), setup)


def g5f_implementation_provenance_interval_reachable(repo_root, work_item, base_commit, head="HEAD",
                                                     setup=None):
    return _g5f_frame(repo_root, lambda: ws.implementation_provenance_interval_reachable(
        Path(repo_root), work_item, base_commit, head), setup)


def g5f_resolve_bundle_generation_outcome(repo_root, work_item, base_commit, head, setup=None):
    return _g5f_frame(repo_root, lambda: list(ws.resolve_bundle_generation_outcome(
        Path(repo_root), work_item, base_commit=base_commit, head=head)), setup)


def g5f_verify_implementation_provenance_recovery(repo_root, work_item, base_commit, head="HEAD", setup=None):
    return _g5f_frame(repo_root, lambda: ws.verify_implementation_provenance_recovery(
        Path(repo_root), work_item, base_commit=base_commit, head=head), setup)


def g5f_promote_legacy_work_item(state, repo_root, work_item_id, required_active_milestone_substring,
                                 artifacts_path, now, setup=None):
    return _g5f_frame(repo_root, lambda: ws.promote_legacy_work_item(
        state, Path(repo_root), work_item_id=work_item_id,
        required_active_milestone_substring=required_active_milestone_substring,
        artifacts_path=Path(artifacts_path), now=now), setup)


def g5f_ingest_feedback_only_verdict(repo_root, work_item_id, stage, verdict_text, parsed, setup=None):
    return _g5f_frame(repo_root, lambda: ws._ingest_feedback_only_verdict(
        Path(repo_root), work_item_id, stage=stage, verdict_text=verdict_text, parsed=parsed), setup)


def g5f_validate_gate_policy_adoption_commit(repo_root, commit, setup=None):
    return _g5f_frame(repo_root, lambda: ws.validate_gate_policy_adoption_commit(Path(repo_root), commit), setup)


def g5f_validate_gate_policy_floor_commit(repo_root, commit, setup=None):
    return _g5f_frame(repo_root, lambda: ws.validate_gate_policy_floor_commit(Path(repo_root), commit), setup)


def g5f_commit_gate_policy_floor(repo_root, now, setup=None):
    return _g5f_frame(repo_root, lambda: ws.commit_gate_policy_floor(Path(repo_root), now=now), setup,
                      observe=True)


def g5f_commit_pending_gate_policy_floor(repo_root, setup=None):
    return _g5f_frame(repo_root, lambda: ws.commit_pending_gate_policy_floor(Path(repo_root)), setup,
                      observe=True)


def g5f_gate_policy_adoption_preview(repo_root, setup=None):
    return _g5f_frame(repo_root, lambda: ws.gate_policy_adoption_preview(Path(repo_root)), setup)


def _g5f_forge(run, resolve):
    if run is None or resolve is None:
        raise ValueError("a g5f forge case cans both run and resolve")
    seen = []

    def canned(argv, timeout):
        first = not seen
        seen.append({"argv": list(argv), "timeout": timeout})
        if first:
            if "fails" in run:
                raise forge.ForgeUnavailableError(run["fails"])
            return run["stdout"]
        if "owner_fails" in run:
            raise forge.ForgeUnavailableError(run["owner_fails"])
        return run.get("owner_stdout", run["stdout"])

    return {"run": canned, "resolve": lambda root: dict(resolve)}, (lambda: {"runs": seen})


def g5f_query_and_store_pr_fact(repo_root, work_item_id, now, run_ref=None, run=None, resolve=None, setup=None):
    kwargs, extra = _g5f_forge(run, resolve)
    return _g5f_frame(repo_root, lambda: ws.query_and_store_pr_fact(
        Path(repo_root), work_item_id, now=now, run_ref=run_ref, **kwargs), setup, extra=extra)


def g5f_assert_human_acceptance_pr_approved(repo_root, work_item_id, now, run_ref=None, run=None, resolve=None,
                                            setup=None):
    kwargs, extra = _g5f_forge(run, resolve)
    return _g5f_frame(repo_root, lambda: ws.assert_human_acceptance_pr_approved(
        Path(repo_root), work_item_id, now=now, run_ref=run_ref, **kwargs), setup, extra=extra)


def g5f_begin_pr_review(repo_root, work_item_id, now, run_ref=None, run=None, resolve=None, setup=None):
    kwargs, extra = _g5f_forge(run, resolve)
    return _g5f_frame(repo_root, lambda: ws.begin_pr_review(
        Path(repo_root), work_item_id, now=now, run_ref=run_ref, **kwargs), setup, extra=extra)


G5F_CLOCK = "2026-02-03T04:05:06Z"


def g5f_commit_gate_policy_floor_cli(work_item_id, now=None, setup=None):
    """`now` null: the Workflow reads its clock, `_utc_now_stamp`, fixed at `G5F_CLOCK` here (the
    Rust side runs a `FixedClock` at the same instant)."""
    import contextlib
    import io

    def call():
        buffer = io.StringIO()
        saved = ws._utc_now_stamp
        ws._utc_now_stamp = lambda: G5F_CLOCK
        try:
            with contextlib.redirect_stdout(buffer):
                kwargs = {} if now is None else {"now": lambda: now}
                code = ws._commit_gate_policy_floor_cli(work_item_id, **kwargs)
        finally:
            ws._utc_now_stamp = saved
        return {"code": code, "stdout": buffer.getvalue()}
    return _g5f_frame(".", call, setup, observe=True)


def g5f_plan_approval_gate_status(repo_root, state, work_item_id, setup=None):
    return _g5f_frame(repo_root, lambda: ws.plan_approval_gate_status(Path(repo_root), state, work_item_id), setup)


def g5f_technical_approval_gate_status(repo_root, state, work_item_id, setup=None):
    return _g5f_frame(repo_root, lambda: ws.technical_approval_gate_status(Path(repo_root), state, work_item_id),
                      setup)


def g5f_plan_approval_gate_reachable(latest_round_status, governing_workflow_version, plan_review_stages,
                                     current_review_content_id):
    return _g5f_frame(".", lambda: ws.plan_approval_gate_reachable(
        latest_round_status=latest_round_status, governing_workflow_version=governing_workflow_version,
        plan_review_stages=plan_review_stages, current_review_content_id=current_review_content_id))


# --- step 5g, part 1: the verifier closure and the completion obligations -------
# The closure's parse prints its SyntaxWarnings through the default showwarning (stderr, the
# source line read from disk by linecache); no wrapper filters warnings.


def _g5g_verdict(verdict):
    return {k: list(v) if isinstance(v, tuple) else v for k, v in verdict._asdict().items()}


def _g5g_verdicts(verdicts):
    return [[oid, _g5g_verdict(v)] for oid, v in verdicts.items()]


def _g5g_tmp(repo_root, setup, call):
    """`_g5c_in_fixed_tmp` after the setup steps; an exception with a `code` attribute is answered
    as the result `{raised, code}`; with `PARITY_KEY_ORDER` the result is its
    `json.dumps(indent=2)` text."""
    _setup(repo_root, setup)

    def ordered():
        try:
            out = call()
        except Exception as exc:  # noqa: BLE001
            code = getattr(exc, "code", None)
            if code is None:
                raise
            out = {"raised": "%s: %s" % (type(exc).__name__, exc), "code": code}
        return json.dumps(out, indent=2) if os.environ.get("PARITY_KEY_ORDER") else out
    return _g5c_in_fixed_tmp(ordered)


def g5g_static_import_closure(repo_root, commit, entry_path, source_root, setup=None):
    return _g5f_frame(repo_root, lambda: ws._static_import_closure(
        Path(repo_root), commit, entry_path, source_root), setup)


def g5g_resolve_one_obligation(repo_root, work_item, obligation_id, commit, setup=None):
    return _g5g_tmp(repo_root, setup, lambda: _g5g_verdict(ws._resolve_one_obligation(
        Path(repo_root), work_item, obligation_id, commit)))


def g5g_resolve_completion_obligations(repo_root, work_item, expected_commit=None, setup=None):
    return _g5g_tmp(repo_root, setup, lambda: _g5g_verdicts(ws.resolve_completion_obligations(
        Path(repo_root), work_item, expected_commit=expected_commit)))


def g5g_completion_obligations_satisfied(repo_root, work_item, setup=None):
    return _g5g_tmp(repo_root, setup, lambda: list(ws.completion_obligations_satisfied(
        Path(repo_root), work_item)))


def g5g_work_item_completion_status(repo_root, work_item, setup=None):
    return _g5g_tmp(repo_root, setup, lambda: list(ws.work_item_completion_status(
        Path(repo_root), work_item)))


def g5g_complete_work_item(state, work_item_id, now, repo_root=".", setup=None):
    return _g5g_tmp(repo_root, setup, lambda: ws.complete_work_item(
        state, work_item_id, now, repo_root=Path(repo_root)))


# --- workflow-pyast (D-017): ast.parse as _static_import_closure calls it ------
# `ast.parse(text, filename=path)` under the warnings filter "always" with the
# warnings recorded (the closure's process prints every SyntaxWarning: the
# filter's registry is NULL, so each parse warns again). Every failure is
# answered as data, `{class, str, lineno}`: a SyntaxError or subclass (the
# closure turns it into its refusal with `str(exc)`) and any other exception
# (MemoryError at the depth limit, ValueError, UnicodeDecodeError, which pass
# through the closure's `except SyntaxError`; lineno is null for them).
# `.text` and `.offset` are not answered: CPython reads them from the file at
# `filename` when one exists, and nothing the closure does uses them.

import ast as _ast  # noqa: E402
import warnings as _warnings  # noqa: E402


def _pyast_tree(source, filename):
    with _warnings.catch_warnings(record=True) as caught:
        _warnings.simplefilter("always")
        try:
            tree, error = _ast.parse(source, filename=filename), None
        except Exception as exc:  # noqa: BLE001 - every failure is answered
            tree = None
            lineno = exc.lineno if isinstance(exc, SyntaxError) else None
            error = {"class": type(exc).__name__, "str": str(exc), "lineno": lineno}
    warnings_ = [[w.category.__name__, w.filename, w.lineno, str(w.message)] for w in caught]
    return tree, error, warnings_


def _pyast_closure_payload(node):
    """What `_static_import_closure` reads of a node, or None."""
    if isinstance(node, _ast.Import):
        return ["Import", [a.name for a in node.names]]
    if isinstance(node, _ast.ImportFrom):
        return ["ImportFrom", node.module, node.level]
    if isinstance(node, _ast.Call):
        func = node.func
        if isinstance(func, _ast.Attribute):
            return ["Call", "Attribute", func.attr]
        if isinstance(func, _ast.Name):
            return ["Call", "Name", func.id]
        return ["Call", type(func).__name__, None]
    return None


def pyast_parse(source, filename):
    """{ok, error: {class, str, lineno} | null, warnings: [[category, filename, lineno, message]],
    walk: [class names in ast.walk order], payloads: [closure payloads in walk order]}."""
    tree, error, warnings_ = _pyast_tree(source, filename)
    walk, payloads = [], []
    if tree is not None:
        for node in _ast.walk(tree):
            walk.append(type(node).__name__)
            payload = _pyast_closure_payload(node)
            if payload is not None:
                payloads.append(payload)
    return {"ok": tree is not None, "error": error, "warnings": warnings_, "walk": walk, "payloads": payloads}


def _pyast_detail(node):
    if isinstance(node, _ast.Name):
        return node.id
    if isinstance(node, _ast.Attribute):
        return node.attr
    if isinstance(node, _ast.alias):
        return [node.name, node.asname]
    if isinstance(node, _ast.ImportFrom):
        return [node.module, node.level]
    if isinstance(node, (_ast.FunctionDef, _ast.AsyncFunctionDef, _ast.ClassDef)):
        return node.name
    if isinstance(node, (_ast.arg, _ast.keyword)):
        return node.arg
    if isinstance(node, _ast.Constant):
        return type(node.value).__name__
    return None


def pyast_walk(source, filename):
    """[[class, detail]] for every node `ast.walk(ast.parse(source, filename))` visits;
    the parse's exception (SyntaxError included) propagates."""
    with _warnings.catch_warnings():
        _warnings.simplefilter("ignore")
        tree = _ast.parse(source, filename=filename)
    return [[type(n).__name__, _pyast_detail(n)] for n in _ast.walk(tree)]


# --- workflow_protocol (port step 6, slice P2) -------------------------------
# A raised ProtocolError is answered as its JSON view, so its code and native are compared too.
# An exception argument is a JSON spec: null, {"class", "message"} (a Workflow or builtin
# class), {"called_process": {"returncode", "cmd"}}, {"protocol_error": {"code", "message",
# "native"}} or {"attach": <spec>, "attrs": {name: value}} (attributes set on it).
# Slice P3: a called_process spec may carry "stdout"/"stderr": a str (text mode) or
# {"bytes": <Latin-1 string>} (bytes mode); absent is None.

import builtins as _builtins  # noqa: E402
import datetime as _datetime  # noqa: E402
import subprocess as _subprocess  # noqa: E402
import types as _types  # noqa: E402

import workflow_forge as _forge  # noqa: E402
import workflow_gate_policy as _gate_policy  # noqa: E402


def _protocol_error_view(exc):
    return {"ProtocolError": {"code": exc.code, "message": exc.message,
                              "native": protocol.native_of(exc.native), "str": str(exc)}}


def _protocol_call(func, *args):
    try:
        return func(*args)
    except protocol.ProtocolError as exc:
        return _protocol_error_view(exc)


# Builtin classes the two wrappers cannot build alike (str() of a KeyError is the repr of its
# argument, the Unicode errors' and the SyntaxError family's str() read attributes __new__ leaves
# unset, BaseExceptionGroup needs two arguments, the subprocess/json classes are not in the
# modules searched below): refused on both sides with the same LookupError (protocol_ops.rs).
_SPEC_REFUSED_CLASSES = frozenset({
    "KeyError", "UnicodeDecodeError", "UnicodeEncodeError", "UnicodeTranslateError",
    "SyntaxError", "IndentationError", "TabError", "_IncompleteInputError",
    "BaseExceptionGroup", "SubprocessError", "CalledProcessError", "TimeoutExpired",
    "JSONDecodeError",
})


def _captured_of(spec):
    """A `CalledProcessError`'s `stdout`/`stderr` (slice P3): `None`, a `str` (text mode) or
    `{"bytes": <Latin-1 string>}` (bytes mode)."""
    if isinstance(spec, dict):
        return spec["bytes"].encode("latin-1")
    return spec


def _exception_of(spec):
    if spec is None:
        return None
    if "protocol_error" in spec:
        p = spec["protocol_error"]
        return protocol.ProtocolError(p["code"], p["message"], _exception_of(p.get("native")))
    if "called_process" in spec:
        cp = spec["called_process"]
        return _subprocess.CalledProcessError(cp["returncode"], cp["cmd"], output=_captured_of(cp.get("stdout")),
                                              stderr=_captured_of(cp.get("stderr")))
    if "attach" in spec:
        exc = _exception_of(spec["attach"])
        if isinstance(exc, _subprocess.CalledProcessError):
            # setattr would replace what the spec built; Rust keeps the attribute aside (Carried).
            refused = ("returncode", "cmd", "output", "stdout", "stderr")
            for name in spec["attrs"]:
                if name in refused:
                    raise LookupError("attribute " + name + " of a called_process is outside the "
                                      "exception-spec domain of the parity wrappers")
        for name, value in spec["attrs"].items():
            setattr(exc, name, value)
        return exc
    if spec["class"] in _SPEC_REFUSED_CLASSES:
        raise LookupError("exception class " + spec["class"]
                          + " is outside the exception-spec domain of the parity wrappers")
    for module in (ws, fp, _gate_policy, _forge, _builtins):
        cls = getattr(module, spec["class"], None)
        if isinstance(cls, type) and issubclass(cls, BaseException):
            exc = cls.__new__(cls)
            exc.args = (spec["message"],)
            return exc
    raise LookupError("unknown exception class " + spec["class"])


def protocol_protocol_error(code, message, native=None):
    return _protocol_error_view(protocol.ProtocolError(code, message, _exception_of(native)))


def protocol_native_of(exc):
    return protocol.native_of(_exception_of(exc))


def protocol_is_workflow_exception(exc):
    return protocol.is_workflow_exception(_exception_of(exc))


def protocol_code_for_workflow_exception(exc):
    return protocol.code_for_workflow_exception(_exception_of(exc))


def protocol_work_item_of(state, work_item_id):
    return _protocol_call(protocol.work_item_of, state, work_item_id)


def protocol_head_commit(repo_root):
    return protocol.head_commit(Path(repo_root))


def protocol_basis(repo_root, state, work_item_id):
    return protocol.basis(Path(repo_root), state, work_item_id)


def protocol_invalid_request(message):
    return _protocol_error_view(protocol._invalid_request(message))


def protocol_check_result_kind(kind):
    return _protocol_call(protocol._check_result_kind, kind)


def protocol_evidence_input(kind, text):
    return _protocol_call(protocol._evidence_input, kind, text)


def protocol_utc_now(epoch_seconds):
    """`_utc_now()` with the module's clock fixed at `epoch_seconds` (UTC)."""
    class _Fixed(_datetime.datetime):
        @classmethod
        def now(cls, tz=None):
            return _datetime.datetime.fromtimestamp(epoch_seconds, tz)

    saved = protocol.datetime
    protocol.datetime = _types.SimpleNamespace(datetime=_Fixed, timezone=_datetime.timezone)
    try:
        return protocol._utc_now()
    finally:
        protocol.datetime = saved


# --- workflow_protocol (port step 6, slice P3) -------------------------------
# The state read and `verify`. Every `repo_root` is `Path(repo_root)`; a raised ProtocolError is
# its JSON view, as in slice P2.

import argparse as _argparse  # noqa: E402


def protocol_read_state_and_config(repo_root):
    return _protocol_call(lambda root: list(protocol.read_state_and_config(root)), Path(repo_root))


def protocol_load_valid_state(repo_root):
    return _protocol_call(protocol.load_valid_state, Path(repo_root))


def protocol_default_version_check(repo_root, config, checks):
    return protocol._default_version_check(Path(repo_root), config, checks)


def protocol_refusal_detail(exc):
    return protocol._refusal_detail(_exception_of(exc))


def protocol_is_check_refusal(exc):
    return protocol._is_check_refusal(_exception_of(exc))


def protocol_checkpoint_start_descendant(repo_root, commit, checkpoint_id, starts):
    return protocol._checkpoint_start_descendant(Path(repo_root), commit, checkpoint_id, starts)


def protocol_prove_checkpoint_completions(work_item, repo_root, base_commit, only=None):
    return protocol.prove_checkpoint_completions(work_item, Path(repo_root), base_commit, only)


def protocol_op_verify(repo_root):
    return protocol.op_verify(Path(repo_root), _argparse.Namespace())


# --- workflow_state step 5g, part 2 ------------------------------------------------------------
# The plan-approval commit verification and journal, the routing, the amendment request, the
# resumption and the gate-policy adoption (`git5g2-*` cases), answered as `_g5f_frame` frames.
# The journal's owner token is `secrets.token_hex(16)` drawn from a counter (the shim's
# `SequenceIds`: `000...01`, `000...02`, ...). `locked` (default true) holds the lifecycle lock
# around `request_plan_amendment`, as its one caller does.

class _G5g2Tokens:
    def __init__(self):
        self.count = 0

    def token_hex(self, nbytes=None):
        self.count += 1
        return "%032x" % self.count


def g5g2_verify_plan_approval_commit(repo_root, journal, commit, state_path=None, setup=None):
    return _g5f_frame(repo_root, lambda: ws.verify_plan_approval_commit(
        Path(repo_root), journal, commit, **_g5f_state_path(state_path)), setup)


def g5g2_open_plan_approval_journal(repo_root, kwargs, setup=None):
    def call():
        kw = dict(kwargs)
        for key in ("applicable_paths", "removal_paths"):
            if key in kw:
                kw[key] = tuple(kw[key])
        if "path" in kw:
            kw["path"] = Path(kw["path"])
        saved = ws.secrets
        ws.secrets = _G5g2Tokens()
        try:
            return ws.open_plan_approval_journal(Path(repo_root), **kw)
        finally:
            ws.secrets = saved
    return _g5f_frame(repo_root, call, setup)


def g5g2_route_work_item(state, config, kwargs, repo_root=None, setup=None):
    extra = {} if repo_root is None else {"repo_root": Path(repo_root)}
    return _g5f_frame(repo_root or ".", lambda: ws.route_work_item(state, config, **kwargs, **extra),
                      setup)


def g5g2_request_plan_amendment(repo_root, state, work_item_id, reason, now, locked=True, setup=None):
    return _g5f_frame(repo_root, lambda: _g5e_locked(
        repo_root, work_item_id, locked, lambda: ws.request_plan_amendment(
            state, work_item_id, reason, repo_root=Path(repo_root), now=now)), setup)


def _g5g2_witness(repo_root, work_item_id):
    path = ws.amendment_witness_path(Path(repo_root), work_item_id)
    return {"witness": path.read_text() if path.exists() else None}


def g5g2_request_plan_amendment_transaction(repo_root, work_item_id, reason, now, setup=None):
    return _g5f_frame(repo_root, lambda: ws.request_plan_amendment_transaction(
        Path(repo_root), work_item_id, reason, now=now), setup,
        extra=lambda: _g5g2_witness(repo_root, work_item_id))


def g5g2_resume_implementation(repo_root, work_item_id, now, user_confirmation, setup=None):
    return _g5f_frame(repo_root, lambda: ws.resume_implementation(
        Path(repo_root), work_item_id, now, user_confirmation), setup)


def g5g2_adopt_gate_policy(repo_root, confirmation, now, setup=None):
    return _g5f_frame(repo_root, lambda: ws.adopt_gate_policy(
        Path(repo_root), confirmation=confirmation, now=now), setup, observe=True)


# --- workflow_state step 5h ------------------------------------------------------------------
# The plan-approval guard helpers, the takeover evidence and the takeover (`git5h-*` cases),
# answered as `_g5f_frame` frames plus this process's held primitives (`held`) and holder locks
# (`ours`). `publish` lists guard bodies published (and held) by this process before the call;
# lease ids and the rotated owner token are `secrets.token_hex(16)` drawn from a counter (the
# shim's `SequenceIds`). Every constant stays inside the functions (append-only section).

def _g5h_state():
    return {"held": [list(h) for h in ws.held_primitives()], "ours": sorted(ws._guard_holder_locks)}


def _g5h_frame(repo_root, call, setup=None, publish=None):
    def run():
        for body in publish or []:
            ws._publish_plan_approval_guard(Path(repo_root), _subst(body, repo_root), ws.PLAN_APPROVAL_GUARD_PATH)
        return call()
    return _g5f_frame(repo_root, run, setup, extra=_g5h_state)


def _g5h_paths(journal_path=None, guard_path=None):
    out = {}
    if journal_path is not None:
        out["journal_path"] = Path(journal_path)
    if guard_path is not None:
        out["guard_path"] = Path(guard_path)
    return out


def _g5h_tokens(call):
    saved = ws.secrets
    ws.secrets = _G5g2Tokens()
    try:
        return call()
    finally:
        ws.secrets = saved


def g5h_plan_approval_guard_path(repo_root, path=None):
    kw = {} if path is None else {"path": Path(path)}
    return str(ws.plan_approval_guard_path(Path(repo_root), **kw))


def g5h_release_plan_approval_guard_locked(repo_root, lease_id, path=None, setup=None, publish=None):
    return _g5h_frame(repo_root, lambda: ws._release_plan_approval_guard_locked(
        Path(repo_root), lease_id, ws.PLAN_APPROVAL_GUARD_PATH if path is None else Path(path)),
        setup, publish)


def g5h_forget_inherited_guard_locks(repo_root, publish=None, forget=True, probe="other-lease", setup=None):
    def call():
        if forget:
            ws._forget_inherited_guard_locks()
        guard = ws.plan_approval_guard_path(Path(repo_root))
        return ws._guard_held_by_another_process(guard, probe, ws.PlanApprovalGuardUnavailableError)
    return _g5h_frame(repo_root, call, setup, publish)


def g5h_plan_approval_takeover_authorization_literal(evidence):
    return ws.plan_approval_takeover_authorization_literal(evidence)


def g5h_plan_approval_guard_release_authorization_literal(guard):
    return ws.plan_approval_guard_release_authorization_literal(guard)


def g5h_classify_plan_approval_materialize_target(repo_root, work_item_id, pre_state, post_state,
                                                  state_path=None, setup=None):
    _setup(repo_root, setup)
    kw = {} if state_path is None else {"state_path": Path(state_path)}
    return ws.classify_plan_approval_materialize_target(Path(repo_root), work_item_id, pre_state, post_state, **kw)


def g5h_plan_approval_state_matches_pre_transaction(repo_root, expected, state_path=None, setup=None):
    _setup(repo_root, setup)
    kw = {} if state_path is None else {"state_path": Path(state_path)}
    return ws.plan_approval_state_matches_pre_transaction(Path(repo_root), expected, **kw)


def g5h_classify_post_commit_verification_failure(classes):
    """`[class name, answer]` for an instance of each named class (`cls.__new__(cls)`: the
    classification is `isinstance` alone, so no constructor runs)."""
    import builtins as _builtins
    import json as _json_mod
    import subprocess as _subprocess_mod
    out = []
    for name in classes:
        cls = None
        for space in (ws, ws.fingerprint, gate_policy, forge, _subprocess_mod, _json_mod, _builtins):
            cls = getattr(space, name, None)
            if isinstance(cls, type) and issubclass(cls, BaseException):
                break
            cls = None
        if cls is None:
            raise ValueError("unknown exception class %r" % (name,))
        out.append([name, ws.classify_post_commit_verification_failure(cls.__new__(cls))])
    return out


def g5h_acquire_plan_approval_guard_locked(repo_root, holder_owner_token, step, role="owner",
                                           authorized_lease_id=None, now="2026-01-02T03:04:05Z",
                                           guard_path=None, journal_path=None, setup=None, publish=None):
    def call():
        # `acquire_plan_approval_guard`'s order: classify the step, then mint the lease.
        step_class = ws.plan_approval_step_class(step)
        body = {"lease_id": ws.secrets.token_hex(16), "holder_owner_token": holder_owner_token,
                "stage": "plan", "step": step, "step_class": step_class, "acquired_at": now}
        paths = {"guard_path": ws.PLAN_APPROVAL_GUARD_PATH, "journal_path": ws.PLAN_APPROVAL_JOURNAL_PATH}
        paths.update(_g5h_paths(journal_path, guard_path))
        return ws._acquire_plan_approval_guard_locked(
            Path(repo_root), body=body, holder_owner_token=holder_owner_token, role=role,
            authorized_lease_id=authorized_lease_id, **paths)
    return _g5h_frame(repo_root, lambda: _g5h_tokens(call), setup, publish)


def g5h_plan_approval_takeover_evidence(repo_root, journal_path=None, guard_path=None, setup=None, publish=None):
    paths = {}
    if journal_path is not None:
        paths["journal_path"] = Path(journal_path)
    if guard_path is not None:
        paths["guard_path"] = Path(guard_path)
    return _g5h_frame(repo_root, lambda: ws.plan_approval_takeover_evidence(Path(repo_root), **paths),
                      setup, publish)


def g5h_take_over_plan_approval_transaction(repo_root, work_item_id, now, user_authorization,
                                            evidence=None, evidence_set=None, evidence_del=None,
                                            guard_release_authorization=None, journal_path=None,
                                            guard_path=None, setup=None, publish=None):
    """`evidence`: `None` (the function gathers it), `"@evidence"` (gathered here first, then
    edited by `evidence_set` / `evidence_del`) or a literal value. `"@literal"` as either
    authorization is the literal derived from that evidence (gathered here when `None`)."""
    paths = {}
    if journal_path is not None:
        paths["journal_path"] = Path(journal_path)
    if guard_path is not None:
        paths["guard_path"] = Path(guard_path)
    evidence_paths = {"journal_path": paths.get("journal_path", ws.PLAN_APPROVAL_JOURNAL_PATH),
                      "guard_path": paths.get("guard_path", ws.PLAN_APPROVAL_GUARD_PATH)}

    def call():
        if evidence == "@evidence":
            value = ws.plan_approval_takeover_evidence(Path(repo_root), **evidence_paths)
        else:
            value = _subst(evidence, repo_root)
        if value is not None:
            for key, item in (evidence_set or {}).items():
                value[key] = _subst(item, repo_root)
            for key in evidence_del or []:
                value.pop(key, None)
        seen = value
        if seen is None and "@literal" in (user_authorization, guard_release_authorization):
            seen = ws.plan_approval_takeover_evidence(Path(repo_root), **evidence_paths)
        user = user_authorization
        if user == "@literal":
            user = ws.plan_approval_takeover_authorization_literal(seen)
        release = guard_release_authorization
        if release == "@literal":
            release = ws.plan_approval_guard_release_authorization_literal(seen["guard"])
        return _g5h_tokens(lambda: ws.take_over_plan_approval_transaction(
            Path(repo_root), work_item_id=work_item_id, now=now, user_authorization=user,
            evidence=value, guard_release_authorization=release, **paths))
    return _g5h_frame(repo_root, call, setup, publish)


# --- workflow_state step 5g, part 3 ----------------------------------------------------------
# The acceptance gate report and act, the manual verdict ingest and the two acceptance commands
# (`git5g3-*` cases), answered as `_g5f_frame` frames. The acceptance act takes `_g5f_forge`'s
# canned `run` and `resolve` (both required: no case reaches a real `gh`) and adds the recorded
# `runs`. The ingest's content ids are canned by `seam` (`plan_id`, `impl_id`, as `_ps3_seam`
# cans them) when the case gives one, else computed; the baseline's `uuid4().hex` is a counter.
# The commands answer `{"code", "stdout"}` with `_utc_now_stamp` fixed at 2026-03-04T05:06:07Z.
# Every constant stays inside the functions (append-only section).

def g5g3_acceptance_gate_report(repo_root, state, work_item_id, setup=None):
    return _g5f_frame(repo_root, lambda: ws.acceptance_gate_report(Path(repo_root), state, work_item_id), setup)


def g5g3_apply_acceptance_satisfaction(state, work_item_id, now, repo_root=".", setup=None):
    return _g5f_frame(repo_root, lambda: ws.apply_acceptance_satisfaction(
        state, work_item_id, now, repo_root=Path(repo_root)), setup)


def g5g3_satisfy_acceptance_gate(repo_root, work_item_id, now, run_ref=None, run=None, resolve=None, setup=None):
    kwargs, extra = _g5f_forge(run, resolve)
    return _g5f_frame(repo_root, lambda: ws.satisfy_acceptance_gate(
        Path(repo_root), work_item_id, now=now, run_ref=run_ref, **kwargs), setup, extra=extra)


def g5g3_ingest_manual_review_verdict(repo_root, work_item_id, stage, verdict_text, now, two_stage_only=False,
                                      run_ref=None, seam=None, setup=None, direct=False):
    """`direct`: call `_ingest_two_stage_manual_verdict` itself, with the parsed verdict."""
    def call():
        _counter_uuid()
        saved = (fp.compute_review_content_id_plan_stage_for_work_item, ws.approval_review_content_id)
        if seam is not None:
            fp.compute_review_content_id_plan_stage_for_work_item = (
                lambda repo_root, work_item_id, **kw: (_seam_call(seam, "plan_id"), {}))
            ws.approval_review_content_id = lambda *a, **kw: _seam_call(seam, "impl_id")
        try:
            if direct:
                return ws._ingest_two_stage_manual_verdict(
                    Path(repo_root), work_item_id, stage=stage, verdict_text=verdict_text,
                    parsed=ws.parse_manual_verdict(verdict_text), now=now, two_stage_only=two_stage_only,
                    run_ref=run_ref)
            return ws.ingest_manual_review_verdict(
                Path(repo_root), work_item_id, stage=stage, verdict_text=verdict_text, now=now,
                two_stage_only=two_stage_only, run_ref=run_ref)
        finally:
            fp.compute_review_content_id_plan_stage_for_work_item, ws.approval_review_content_id = saved
    return _g5f_frame(repo_root, call, setup)


def g5g3_ingest_two_stage_manual_verdict(repo_root, work_item_id, stage, verdict_text, now, two_stage_only=False,
                                         run_ref=None, seam=None, setup=None):
    return g5g3_ingest_manual_review_verdict(repo_root, work_item_id, stage, verdict_text, now,
                                             two_stage_only=two_stage_only, run_ref=run_ref, seam=seam,
                                             setup=setup, direct=True)


def _g5g3_command(call):
    import contextlib
    import io

    buffer = io.StringIO()
    saved = ws._utc_now_stamp
    ws._utc_now_stamp = lambda: "2026-03-04T05:06:07Z"
    try:
        with contextlib.redirect_stdout(buffer):
            code = call()
    finally:
        ws._utc_now_stamp = saved
    return {"code": code, "stdout": buffer.getvalue()}


def g5g3_acceptance_gate_cli(work_item_id, setup=None):
    return _g5f_frame(".", lambda: _g5g3_command(lambda: ws._acceptance_gate_cli(work_item_id)), setup)


def g5g3_satisfy_acceptance_cli(work_item_id, now=None, run=None, resolve=None, setup=None):
    kwargs, extra = _g5f_forge(run, resolve)
    seams = {} if now is None else {"now": lambda: now}
    return _g5f_frame(".", lambda: _g5g3_command(
        lambda: ws._satisfy_acceptance_cli(work_item_id, **seams, **kwargs)), setup, extra=extra)

# --- slice 5i: the marker and narrative parser, the sweeps and the early plan checks ------------
# A `MarkdownUnit` and a sweep finding are objects, not JSON: the wrappers answer them as dicts
# (a unit with its children nested), and the unit functions take the document text and a `which`
# (`"doc"` for `document_level_unit`, else the index into `parse_markdown_units`).
def _ps7_unit_view(unit):
    return {
        "level": unit.level, "heading": unit.heading, "own_text": unit.own_text,
        "full_text": unit.full_text, "start_line": unit.start_line,
        "children": [_ps7_unit_view(child) for child in unit.children],
    }


def _ps7_unit(text, which):
    if which == "doc":
        return workflow_state.document_level_unit(text)
    return workflow_state.parse_markdown_units(text)[which]


def ps7_parse_markdown_units(text):
    return [_ps7_unit_view(unit) for unit in workflow_state.parse_markdown_units(text)]


def ps7_document_level_unit(text):
    return _ps7_unit_view(workflow_state.document_level_unit(text))


def ps7_unit_state(text, which):
    return list(workflow_state.unit_state(_ps7_unit(text, which)))


def ps7_find_named_top_level_units(text, names):
    found = workflow_state.find_named_top_level_units(workflow_state.parse_markdown_units(text), names)
    return {name: None if unit is None else _ps7_unit_view(unit) for name, unit in found.items()}


def ps7_key_order_of_find_named_top_level_units(text, names):
    return list(workflow_state.find_named_top_level_units(workflow_state.parse_markdown_units(text), names))


def ps7_check_narrative_content(text, which):
    return workflow_state.check_narrative_content(_ps7_unit(text, which))


def _ps7_governing_view(finding):
    return {"path": finding.path, "offset": finding.offset, "line": finding.line,
            "form": finding.form, "snippet": finding.snippet}


def _ps7_claim_view(finding):
    return {"path": finding.path, "offset": finding.offset, "line": finding.line, "snippet": finding.snippet}


def ps7_find_governing_version_occurrences(path, text, **kwargs):
    found = workflow_state.find_governing_version_occurrences(path, text, **kwargs)
    return [_ps7_governing_view(finding) for finding in found]


def ps7_sweep_governing_version_enumeration(paths_and_texts):
    return [_ps7_governing_view(f) for f in workflow_state.sweep_governing_version_enumeration(paths_and_texts)]


def ps7_find_applying_review_feedback_version_claims(path, text):
    return [_ps7_claim_view(f) for f in workflow_state.find_applying_review_feedback_version_claims(path, text)]


def ps7_sweep_applying_review_feedback_version_claims(paths_and_texts):
    return [_ps7_claim_view(f) for f in workflow_state.sweep_applying_review_feedback_version_claims(paths_and_texts)]


def ps7_key_order_of_plan_named_paths(plan_text):
    return list(workflow_state.plan_named_paths(plan_text))


def _ps7_paths(kwargs):
    kwargs = dict(kwargs)
    if kwargs.get("pin_dir") is not None:
        kwargs["pin_dir"] = Path(kwargs["pin_dir"])
    return kwargs


def ps7__plan_early_check_work_item(repo_root, work_item_id, **kwargs):
    return workflow_state._plan_early_check_work_item(
        Path(repo_root), work_item_id, kwargs.get("state"),
        allow_bound_regeneration=kwargs.get("allow_bound_regeneration", False))


def ps7_assert_plan_checkpoint_anchors(repo_root, work_item_id, **kwargs):
    return workflow_state.assert_plan_checkpoint_anchors(Path(repo_root), work_item_id, **_ps7_paths(kwargs))


def ps7_assert_plan_governing_version_sweep(repo_root, work_item_id, **kwargs):
    return workflow_state.assert_plan_governing_version_sweep(Path(repo_root), work_item_id, **_ps7_paths(kwargs))


def ps7_assert_plan_artifact_declaration_coverage(repo_root, work_item_id, **kwargs):
    return workflow_state.assert_plan_artifact_declaration_coverage(
        Path(repo_root), work_item_id, **_ps7_paths(kwargs))

# --- slice 5j: the config transforms, the registry generators and the artifact-declaration template --
# `ps8_ordered_*` answer `json.dumps(result, indent=2)` (a `str`): the plain frame sorts the keys, this
# one shows the order Python built them in. `block_import` makes `import workflow_backlog` fail with
# the `ImportError` of a module that `sys.modules` maps to `None`.
def _ps8_ordered(value):
    import json as _json
    return _json.dumps(value, indent=2)


def _ps8_run(block_import, call):
    import sys as _sys
    if not block_import:
        return call()
    absent = object()
    saved = _sys.modules.get("workflow_backlog", absent)
    _sys.modules["workflow_backlog"] = None
    try:
        return call()
    finally:
        if saved is absent:
            del _sys.modules["workflow_backlog"]
        else:
            _sys.modules["workflow_backlog"] = saved


def ps8_ordered_build_activated_config(config, target_version="2.1"):
    return _ps8_ordered(workflow_state.build_activated_config(config, target_version))


def ps8_ordered_build_rolled_back_config(config, target_version="2.1"):
    return _ps8_ordered(workflow_state.build_rolled_back_config(config, target_version))


def ps8_ordered_generate_registry(work_item_id, plan_revision, checkpoints):
    return _ps8_ordered(workflow_state.generate_registry(work_item_id, plan_revision, checkpoints))


def ps8_ordered_generate_mapping(work_item_id, requirements, *, registry):
    return _ps8_ordered(workflow_state.generate_mapping(work_item_id, requirements, registry=registry))


def ps8_ordered__implementation_stage_default(work_item_type, own_artifacts_path, plan_path,
                                               registry_path, mapping_path):
    return _ps8_ordered(workflow_state._implementation_stage_default(
        work_item_type, own_artifacts_path, plan_path, registry_path, mapping_path))


def ps8__classify_declared_backlog(declarations, repo_root, block_import=False):
    return _ps8_run(block_import, lambda: workflow_state._classify_declared_backlog(declarations, repo_root))


def ps8_ordered__classify_declared_backlog(declarations, repo_root, block_import=False):
    return _ps8_ordered(ps8__classify_declared_backlog(declarations, repo_root, block_import))


def ps8_generate_artifacts_declarations(work_item_id, plan_path, registry_path, mapping_path,
                                        *, work_item_type, repo_root=None, block_import=False):
    return _ps8_run(block_import, lambda: workflow_state.generate_artifacts_declarations(
        work_item_id, plan_path, registry_path, mapping_path,
        work_item_type=work_item_type, repo_root=repo_root))


def ps8_ordered_generate_artifacts_declarations(work_item_id, plan_path, registry_path, mapping_path,
                                                *, work_item_type, repo_root=None, block_import=False):
    return _ps8_ordered(ps8_generate_artifacts_declarations(
        work_item_id, plan_path, registry_path, mapping_path,
        work_item_type=work_item_type, repo_root=repo_root, block_import=block_import))


# --- slice 5k: the checkpoint transitions (ps9_*) ------------------------------------------------
import json as _ps9_json  # noqa: E402


def _ps9_held():
    return [list(h) for h in ws.held_primitives()]


def ps9__primitive_held(steps):
    """Runs `steps` against the process's held-set (`pure_state_ops9.rs` names the step kinds);
    answers `{log, raised, after}`."""
    log = []

    def run(steps):
        for step in steps:
            if "note" in step:
                ws._note_primitive_acquired(*step["note"])
            elif "drop" in step:
                ws._note_primitive_released(*step["drop"])
            elif "with" in step:
                with ws._primitive_held(*step["with"]):
                    run(step.get("body", []))
            elif "raise" in step:
                raise RuntimeError(step["raise"])
            elif "snap" in step:
                log.append(_ps9_held())

    try:
        run(steps)
        raised = None
    except RuntimeError as exc:
        raised = str(exc)
    return {"log": log, "raised": raised, "after": _ps9_held()}


def ps9_transition_checkpoint_in_progress(state, work_item_id, checkpoint_id, start_commit, now):
    return _ps9_json.dumps(
        ws.transition_checkpoint_in_progress(state, work_item_id, checkpoint_id, start_commit, now), indent=2)


def ps9_complete_checkpoint(state, work_item_id, checkpoint_id, registry, now, repo_root="."):
    return _g5c_in_fixed_tmp(lambda: _ps9_json.dumps(ws.complete_checkpoint(
        state, work_item_id, checkpoint_id, registry, now, repo_root=Path(repo_root)), indent=2))


def ps9_enter_self_reviewing_implementation(state, work_item_id, registry, now):
    try:
        new_state = ws.enter_self_reviewing_implementation(state, work_item_id, registry, now)
    except ws.IncompleteCheckpointsForSelfReviewError as exc:
        return {"raised": "%s: %s" % (type(exc).__name__, exc),
                "outstanding_checkpoint_id": exc.outstanding_checkpoint_id}
    return {"same": new_state is state, "state": _ps9_json.dumps(new_state, indent=2)}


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


# --- workflow_protocol (port step 6, slice P4) -------------------------------
# `resolve-artifact`. The five resolvers answer `path.as_posix()` (or None); `_feedback_file(name)`
# is a closure, so its name travels as an argument. `repo_root` is `Path(repo_root)`; a raised
# ProtocolError is its JSON view, as in slice P2.


def _posix_or_none(path):
    return path.as_posix() if path is not None else None


def protocol_feedback_file(name, repo_root, work_item_id, work_item):
    return _posix_or_none(protocol._feedback_file(name)(Path(repo_root), work_item_id, work_item))


def protocol_review_bundle(repo_root, work_item_id, work_item):
    return _posix_or_none(protocol._review_bundle(Path(repo_root), work_item_id, work_item))


def protocol_plan_review_inputs(repo_root, work_item_id, work_item):
    return _posix_or_none(protocol._plan_review_inputs(Path(repo_root), work_item_id, work_item))


def protocol_plan_document(repo_root, work_item_id, work_item):
    return _posix_or_none(protocol._plan_document(Path(repo_root), work_item_id, work_item))


def protocol_functional_checklist(repo_root, work_item_id, work_item):
    return _posix_or_none(protocol._functional_checklist(Path(repo_root), work_item_id, work_item))


def protocol_op_resolve_artifact(repo_root, work_item, kind):
    return _protocol_call(
        protocol.op_resolve_artifact, Path(repo_root),
        _argparse.Namespace(work_item=work_item, kind=kind))


def protocol_artifact_kinds():
    return list(protocol.ARTIFACT_KINDS)


# --- slice 5n: the local plan-review recording and the plan-review bundle binding (ps12_*) -------
import json as _ps12_json  # noqa: E402


def _ps12_same(new_state, state):
    return {"same": new_state is state, "state": _ps12_json.dumps(new_state, indent=2)}


def ps12_validate_local_plan_review_preconditions(work_item):
    return ws.validate_local_plan_review_preconditions(work_item)


def ps12_record_local_plan_review(state, work_item_id, *, verdict, bundle_id, review_content_id, round, now,
                                  audit=None, verdict_text=None):
    return _ps12_same(ws.record_local_plan_review(
        state, work_item_id, verdict=verdict, bundle_id=bundle_id, review_content_id=review_content_id,
        round=round, now=now, audit=audit, verdict_text=verdict_text), state)


def ps12_transition_to_awaiting_local_plan_review(state, work_item_id, now):
    return ws.transition_to_awaiting_local_plan_review(state, work_item_id, now)


def ps12__plan_review_remedy_rerun(command, work_item_id):
    return ws._plan_review_remedy_rerun(command, work_item_id)


def ps12_assert_plan_review_entry_phase(work_item, work_item_id, *, command):
    return ws.assert_plan_review_entry_phase(work_item, work_item_id, command=command)


def ps12__plan_review_binding_for_write(work_item, work_item_id):
    return ws._plan_review_binding_for_write(work_item, work_item_id)


def ps12__assert_not_consumed(work_item, record, work_item_id, review_content_id, plan_revision):
    return ws._assert_not_consumed(work_item, record, work_item_id, review_content_id, plan_revision)


def ps12__plan_amendment_is_open(work_item):
    return ws._plan_amendment_is_open(work_item)


def ps12_ensure_plan_review_binding_marker(state, work_item_id, now):
    return _ps12_same(ws.ensure_plan_review_binding_marker(state, work_item_id, now), state)


def ps12_bind_plan_review_bundle(state, work_item_id, *, binding, now):
    return _ps12_same(ws.bind_plan_review_bundle(state, work_item_id, binding=binding, now=now), state)


def ps12_withdraw_plan_review(state, work_item_id, now):
    return _ps12_json.dumps(ws.withdraw_plan_review(state, work_item_id, now), indent=2)


def ps12_assert_plan_review_withdrawal_allowed(repo_root, work_item_id, *, explicit_id):
    return ws.assert_plan_review_withdrawal_allowed(Path(repo_root), work_item_id, explicit_id=explicit_id)


def ps12_validate_local_plan_review_preconditions_bound(repo_root, work_item, seam):
    with _ps3_seam(seam):
        return ws.validate_local_plan_review_preconditions_bound(Path(repo_root), work_item)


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


# --- slice 5p: the policy evidence and approval records (ps14_*) --------------------------------
# A dict is answered as its `json.dumps(indent=2)` text (the key order Python built). The
# `local_review_audit` seam cans the effective policy as `ps3_review_stage_audit` does; `"@native"`
# runs `setup` and the real policy read. The two repository functions run `setup`, then the call
# with the gate-status functions canned from `gate_status` as `gp3_evaluate_gate` does.
import json as _ps14_json  # noqa: E402


def ps14_local_review_audit(repo_root, state, work_item_id, stage, *, feedback_text, feedback_path, seam=None,
                            setup=None):
    if seam == "@native":
        _gp2_setup(setup)
        return ws.local_review_audit(Path(repo_root), state, work_item_id, stage, feedback_text=feedback_text,
                                     feedback_path=feedback_path)
    with _ps3_seam(seam):
        return ws.local_review_audit(Path(repo_root), state, work_item_id, stage, feedback_text=feedback_text,
                                     feedback_path=feedback_path)


def ps14_policy_ledger_inputs(entry):
    return _ps14_json.dumps(ws._policy_ledger_inputs(entry), indent=2)


def ps14_build_policy_evidence(repo_root, state, evaluation, *, now):
    return _ps14_json.dumps(ws.build_policy_evidence(Path(repo_root), state, evaluation, now=now), indent=2)


def ps14_gate_satisfied_by_trailer(record):
    return ws.gate_satisfied_by_trailer(record)


def ps14_build_policy_approval_record(repo_root, state, work_item_id, stage, *, now, gate_status=None, setup=None):
    _gp2_setup(setup)
    with _gp3_gate_status(gate_status):
        return _ps14_json.dumps(ws.build_policy_approval_record(Path(repo_root), state, work_item_id, stage,
                                                                now=now), indent=2)


def ps14_assert_policy_still_satisfied(repo_root, state, work_item_id, stage, record, gate_status=None, setup=None):
    _gp2_setup(setup)
    with _gp3_gate_status(gate_status):
        return ws.assert_policy_still_satisfied(Path(repo_root), state, work_item_id, stage, record)


def ps14_create_remediation_child_work_item(state, config, *, parent_work_item_id, plan_path, registry_path,
                                            base_commit, now):
    new_state, child_id = ws.create_remediation_child_work_item(
        state, config, parent_work_item_id=parent_work_item_id, plan_path=plan_path,
        registry_path=registry_path, base_commit=base_commit, now=now)
    return {"child_id": child_id, "state": _ps14_json.dumps(new_state, indent=2)}


def ps14_mark_pr_key_applied(state, work_item_id, key, now):
    new_state = ws.mark_pr_key_applied(state, work_item_id, key, now)
    return {"same": new_state is state, "state": _ps14_json.dumps(new_state, indent=2)}

# --- slice 5q: the plan-revision publication (ps15_*) ----------------------------------------------
def _ps15_same(new_state, state):
    import json
    return {"same": new_state is state, "state": json.dumps(new_state, indent=2)}


def ps15_publish_plan_revision(state, work_item_id, plan_revision, now, **kwargs):
    return _ps15_same(ws.publish_plan_revision(state, work_item_id, plan_revision, now, **kwargs), state)


def ps15__publish_plan_revision_two_stage(state, work_item_id, plan_revision, now, *, review_content_id):
    return _ps15_same(ws._publish_plan_revision_two_stage(
        state, work_item_id, plan_revision, now, review_content_id=review_content_id), state)

# --- step 6, slice R1: the gate-evidence recorders (ps17_*) ------------------------------------------
# Both wrappers run the `setup` steps (as `_gp2_setup`), then the call, then each further call of
# `then` (its own `setup` steps first; the work item id, the record or payload, `now` and
# `repository` default to the first call's), and answer one outcome per call: `{"result":
# json.dumps(returned dict, indent=2)}` (the key order Python built) or `{"raised": "Class:
# message"}`. Temp names are the fixed ones of 5c, as in every `g5f_*` wrapper.
def _ps17_outcome(call):
    import json
    try:
        return {"result": json.dumps(call(), indent=2)}
    except Exception as exc:  # noqa: BLE001
        return {"raised": "%s: %s" % (type(exc).__name__, exc)}


def _ps17_calls(repo_root, setup, then, first, key, run):
    _g5c_fixed_temp()
    _gp2_setup(setup)
    out = []
    for step in [{}] + list(then or []):
        _gp2_setup(step.get("setup"))
        args = {**first, **{k: v for k, v in step.items() if k != "setup"}}
        out.append(_ps17_outcome(lambda: run(Path(repo_root), args["work_item_id"], args[key], args)))
    return out


def ps17_record_functional_evidence(repo_root, work_item_id, record, *, now, setup=None, then=None):
    first = {"work_item_id": work_item_id, "record": record, "now": now}
    return _ps17_calls(repo_root, setup, then, first, "record", lambda root, wid, rec, a: ws.record_functional_evidence(
        root, wid, rec, now=a["now"]))


def ps17_record_pr_fact(repo_root, work_item_id, payload, *, now, repository=None, setup=None, then=None):
    first = {"work_item_id": work_item_id, "payload": payload, "now": now, "repository": repository}
    return _ps17_calls(repo_root, setup, then, first, "payload", lambda root, wid, pay, a: ws.record_pr_fact(
        root, wid, pay, now=a["now"], repository=a["repository"]))


# --- step 6, slice R1, its wrappers again (psr1_*): the temp names in a private temp root ---------
# `ps17_*` drew the pinned temp names (`_g5c_fixed_temp()`) in the shared temp directory, where a
# concurrent run holding the same fixed name moves the counter. These draw them as P7's `_p7_call`
# does: `_g5c_fixed_temp(root)` in a private `mkdtemp` root that `tempfile.tempdir` points at for
# the call, restored and removed afterwards. The names, and so every recording, are unchanged.
def _psr1_calls(repo_root, setup, then, first, key, run):
    saved_tempdir = _tempfile.tempdir
    root = _tempfile.mkdtemp(prefix="psr1-tmp-")
    _g5c_fixed_temp(root)
    try:
        _gp2_setup(setup)
        out = []
        for step in [{}] + list(then or []):
            _gp2_setup(step.get("setup"))
            args = {**first, **{k: v for k, v in step.items() if k != "setup"}}
            out.append(_ps17_outcome(lambda: run(Path(repo_root), args["work_item_id"], args[key], args)))
        return out
    finally:
        _tempfile.tempdir = saved_tempdir
        shutil.rmtree(root, ignore_errors=True)


def psr1_record_functional_evidence(repo_root, work_item_id, record, *, now, setup=None, then=None):
    first = {"work_item_id": work_item_id, "record": record, "now": now}
    return _psr1_calls(repo_root, setup, then, first, "record", lambda root, wid, rec, a: ws.record_functional_evidence(
        root, wid, rec, now=a["now"]))


def psr1_record_pr_fact(repo_root, work_item_id, payload, *, now, repository=None, setup=None, then=None):
    first = {"work_item_id": work_item_id, "payload": payload, "now": now, "repository": repository}
    return _psr1_calls(repo_root, setup, then, first, "payload", lambda root, wid, pay, a: ws.record_pr_fact(
        root, wid, pay, now=a["now"], repository=a["repository"]))

# --- workflow_protocol (port step 6, slice P7): record-external-result ---------------------------
# `_record_evidence`, `record_external_result` and `op_record_external_result` against the real
# writers, after the case's `setup` steps (as `_gp2_setup`; the git fixtures' `origin`). Only
# `workflow_protocol._utc_now` is replaced (by the case's `now`); temp names are the fixed ones of 5c
# (`_g5c_fixed_temp`), drawn in a private temp root made for the call (as `_g5c_in_fixed_tmp`), so
# a concurrent run holding the same fixed name in the shared temp directory cannot move the counter
# that a pinned name (`.WORKFLOW_STATE.json-00000003.tmp`) shows. The answer is the returned dict's
# `json.dumps(indent=2)` text (its key order), a raised ProtocolError's JSON view (slice P2) or the
# exception frame.
def _p7_call(now, setup, call):
    saved_tempdir = _tempfile.tempdir
    root = _tempfile.mkdtemp(prefix="p7-tmp-")
    _g5c_fixed_temp(root)
    saved = protocol._utc_now
    try:
        _gp2_setup(setup)
        protocol._utc_now = lambda: now
        try:
            result = call()
        except protocol.ProtocolError as exc:
            return _protocol_error_view(exc)
        return json.dumps(result, indent=2)
    finally:
        protocol._utc_now = saved
        _tempfile.tempdir = saved_tempdir
        shutil.rmtree(root, ignore_errors=True)


def protocol__record_evidence(repo_root, work_item_id, kind, text, run_ref=None, *, now, setup=None):
    return _p7_call(now, setup, lambda: protocol._record_evidence(Path(repo_root), work_item_id, kind, text, run_ref))


def protocol_record_external_result(repo_root, work_item_id, kind, verdict_text, run_ref=None, *, now, setup=None):
    return _p7_call(now, setup, lambda: protocol.record_external_result(
        Path(repo_root), work_item_id, kind, verdict_text, run_ref))


def protocol_op_record_external_result(repo_root, work_item, kind, input, run_ref=None, *, now, setup=None):
    args = _argparse.Namespace(work_item=work_item, kind=kind, input=input, run_ref=run_ref)
    return _p7_call(now, setup, lambda: protocol.op_record_external_result(Path(repo_root), args))


# --- workflow_protocol (port step 6, slice P5a): the next-action engine (p5a_*) -----------------
# `repo_root` is `Path(repo_root)`; a raised ProtocolError is P2's JSON view. A condition call's
# thunk answers a step's canned `{"value": v}` or raises its `{"raise": <P2 exception spec>}`.


def p5a_decide(repo_root, state, work_item_id=None, expect_state_identity=None):
    return _protocol_call(lambda: protocol.decide(Path(repo_root), state, work_item_id,
                                                  expect_state_identity=expect_state_identity))


def p5a_op_next_action(repo_root, work_item=None, expect_state_identity=None):
    return _protocol_call(protocol.op_next_action, Path(repo_root),
                          _argparse.Namespace(work_item=work_item, expect_state_identity=expect_state_identity))


def p5a_evaluate_catalogue(repo_root, state, work_item_id):
    decision, ctx = protocol.evaluate_catalogue(Path(repo_root), state, work_item_id)
    return {"decision": decision, "reached": [list(pair) for pair in ctx.reached]}


def p5a_context_call(repo_root, state, work_item_id, steps):
    """`_Context.call` over a sequence of steps: `{"row", "function", "key"?, "answer"}` (the
    row's id is set, then the call is made with a thunk answering the canned value or raising),
    or `{"memo_value": function, "key"?}`. Each call step reports its result, a refusal or the
    exception it raised, and how many times its thunk ran."""
    ctx = protocol._Context(Path(repo_root), state, work_item_id)
    out = []
    for step in steps:
        if "memo_value" in step:
            out.append({"memo_value": ctx.memo_value(step["memo_value"], step.get("key"))})
            continue
        ctx.row_id = step["row"]
        ran = []

        def thunk(answer=step["answer"]):
            ran.append(1)
            if "raise" in answer:
                raise _exception_of(answer["raise"])
            return answer["value"]

        try:
            result = ctx.call(step["function"], thunk, key=step.get("key"))
            entry = {"ok": result.ok, "value": result.value, "error": protocol.native_of(result.error),
                     "kind": result.kind}
        except protocol._ConditionRefused as refused:
            entry = {"refused": {"row_id": refused.row_id, "native": protocol.native_of(refused.exc),
                                 "str": str(refused)}}
        except Exception as exc:  # noqa: BLE001 -- the step's outcome is the comparison
            entry = {"raised": f"{type(exc).__name__}: {exc}"}
        entry["ran"] = len(ran)
        out.append(entry)
    return {"steps": out, "reached": [list(pair) for pair in ctx.reached], "in_call": ctx.in_call,
            "row_id": ctx.row_id}


def p5a_context_method(repo_root, state, work_item_id, method):
    """One `_Context` accessor of the core: `base_commit` (a property), `registry()` or
    `regenerate_implementation_command()`."""
    ctx = protocol._Context(Path(repo_root), state, work_item_id)
    if method == "base_commit":
        return ctx.base_commit
    return getattr(ctx, method)()


def p5a_condition_function_modules():
    return {name: module.__name__ for name, module in protocol._CONDITION_FUNCTION_MODULES.items()}


def p5a_gate_blocked(gate, **kwargs):
    """`_gate_blocked(ctx, gate, **kwargs)` (the context is not read); `alternatives` are given as
    `[action_id, extra]` pairs and passed as `_alt(action_id, **extra)`."""
    if "alternatives" in kwargs:
        kwargs["alternatives"] = [protocol._alt(a, **extra) for a, extra in kwargs["alternatives"]]
    return protocol._gate_blocked(None, gate, **kwargs)


def p5a_decision(work_item_id, row_id, code, text="", **kwargs):
    """`_decision(ctx, ROWS_BY_ID[row_id], _match(code, text, **kwargs))`; the context is read for
    its `work_item_id` only, and `alternatives` are `[action_id, extra]` pairs, as for
    `p5a_gate_blocked`."""
    if "alternatives" in kwargs:
        kwargs["alternatives"] = [protocol._alt(a, **extra) for a, extra in kwargs["alternatives"]]
    ctx = _types.SimpleNamespace(work_item_id=work_item_id)
    return protocol._decision(ctx, protocol.ROWS_BY_ID[row_id], protocol._match(code, text, **kwargs))


# --- step 6, slice P5b-1: the apply-review-feedback binding (p5b1_*) ------------------------------
# `repo_root` becomes `Path`; `_apply_review_bundle_dir` answers `path.as_posix()`.
# `assert_apply_review_feedback_binding` answers a refusal as `{raised, binding, bundle_id}`: the
# exception's `"Class: message"` and its two attributes, `"@unset"` for one it does not carry.
# `setup_entries` (the two functions that read a bundle directory): `[{"path_hex", "content"}]`, files a
# case cannot track because their names are not valid UTF-8 (git on macOS or Windows refuses such a path).
# Each is created from the hex of its bytes (relative to the case's directory), the function runs, and the
# entry is removed again, so the recorded tree holds no such name.
def _p5b1_make_entries(entries):
    made = []
    try:
        for entry in entries or ():
            path = bytes.fromhex(entry["path_hex"])
            os.makedirs(os.path.dirname(path) or b".", exist_ok=True)
            with open(path, "wb") as handle:
                handle.write(entry["content"].encode("utf-8"))
            made.append(path)
    except BaseException:
        _p5b1_remove_entries(made)
        raise
    return made


def _p5b1_remove_entries(made):
    for path in made:
        try:
            os.unlink(path)
        except OSError:
            pass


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


# --- step 6, slice P5b-2: the REVISING_PLAN rows of next-action (p5b2_*) --------------------------
# `repo_root` is `Path(repo_root)`; a raised ProtocolError is P2's JSON view. Each call runs with a
# private temp directory (`tempfile.tempdir`, made with `mkdtemp` and removed afterwards) and with
# P5b-1's `setup_entries` (bundle entries whose names are not UTF-8) made before it and removed after.
# `p5b2_row_steps`: one `_Context` over steps `{"row", "call"}`, `call` one of `fb`, `round`
# (`_apply_plan_round`) and `predicate` (the row's predicate); a binding result is `{ok, value, error,
# kind, binding, bundle_id}` (the two attributes, `"@unset"` where the exception carries none).
# A sequence outside its domain (`_p5b2_steps_domain`) raises a `ValueError` before any step runs.
def _p5b2_call(setup_entries, call):
    saved_tempdir = _tempfile.tempdir
    root = _tempfile.mkdtemp(prefix="p5b2-tmp-")
    _tempfile.tempdir = root
    made = _p5b1_make_entries(setup_entries)
    try:
        return call()
    except protocol.ProtocolError as exc:
        return _protocol_error_view(exc)
    finally:
        _p5b1_remove_entries(made)
        _tempfile.tempdir = saved_tempdir
        shutil.rmtree(root, ignore_errors=True)


def p5b2_decide(repo_root, state, work_item_id=None, expect_state_identity=None, *, setup_entries=None):
    return _p5b2_call(setup_entries, lambda: protocol.decide(
        Path(repo_root), state, work_item_id, expect_state_identity=expect_state_identity))


def p5b2_evaluate_catalogue(repo_root, state, work_item_id, *, setup_entries=None):
    def run():
        decision, ctx = protocol.evaluate_catalogue(Path(repo_root), state, work_item_id)
        return {"decision": decision, "reached": [list(pair) for pair in ctx.reached]}
    return _p5b2_call(setup_entries, run)


def _p5b2_binding_view(result):
    if result is None:
        return None
    return {"ok": result.ok, "value": result.value, "error": protocol.native_of(result.error), "kind": result.kind,
            "binding": getattr(result.error, "binding", "@unset"),
            "bundle_id": getattr(result.error, "bundle_id", "@unset")}


def _p5b2_steps_domain(work_item_id, steps):
    """`p5b2_row_steps`'s domain (the shim's `steps_domain`), checked before any step runs: outside
    it both sides raise this `ValueError`."""
    pre = "p5b2_row_steps domain:"
    if work_item_id is not None and not isinstance(work_item_id, str):
        raise ValueError(f"{pre} work_item_id is a string or null")
    if not isinstance(steps, list):
        raise ValueError(f"{pre} steps is a list")
    for n, step in enumerate(steps):
        if not isinstance(step, dict) or "row" not in step or "call" not in step:
            raise ValueError(f"{pre} step {n} is an object with a row and a call")
        if step["row"] is not None and not isinstance(step["row"], str):
            raise ValueError(f"{pre} step {n}: row is a string or null")
        if not isinstance(step["call"], str) or step["call"] not in ("fb", "round", "predicate"):
            raise ValueError(f"{pre} step {n}: call is fb, round or predicate")
        if step["call"] == "predicate" and step["row"] not in ("5", "6", "7", "7a", "8", "8a", "9"):
            raise ValueError(f"{pre} step {n}: a predicate names row 5, 6, 7, 7a, 8, 8a or 9")
        if step["call"] != "fb" and work_item_id is None:
            raise ValueError(f"{pre} step {n}: round and predicate need a work item id")


def p5b2_row_steps(repo_root, state, work_item_id, steps, *, setup_entries=None):
    memo_functions = (protocol._P, protocol._PARSER, "assert_apply_plan_review_feedback",
                      "assert_apply_review_feedback_binding")

    def run():
        _p5b2_steps_domain(work_item_id, steps)
        ctx = protocol._Context(Path(repo_root), state, work_item_id)
        out = []
        for step in steps:
            ctx.row_id = step["row"]
            try:
                if step["call"] == "fb":
                    entry = {"fb": ctx.fb()}
                elif step["call"] == "round":
                    o = protocol._apply_plan_round(ctx)
                    entry = {"fb": o["fb"], "mode": o["mode"], "binding": _p5b2_binding_view(o["binding"])}
                else:
                    entry = {"match": protocol.ROWS_BY_ID[step["row"]].predicate(ctx)}
            except protocol._ConditionRefused as refused:
                entry = {"refused": {"row_id": refused.row_id, "native": protocol.native_of(refused.exc),
                                     "str": str(refused)}}
            except Exception as exc:  # noqa: BLE001 -- the step's outcome is the comparison
                entry = {"raised": f"{type(exc).__name__}: {exc}"}
            out.append(entry)
        return {"steps": out, "reached": [list(pair) for pair in ctx.reached],
                "memo": {name: ctx.memo_value(name) for name in memo_functions}}
    return _p5b2_call(setup_entries, run)


# --- step 6, slice P5d: the v1/2.1 external review and APPLYING_REVIEW_FEEDBACK rows (p5d_*) ------
# `p5d_decide` and `p5d_evaluate_catalogue` are P5b-2's wrappers under this slice's names (a private
# temp root, `setup_entries`). `p5d_row_steps`: one `_Context` over steps `{"row", "call", "stage"}`,
# `call` one of `fb`, `B` (`ctx.B(stage)` as `{ok, value, error, kind}`), `accepts`
# (`bundle_binding_accepts(stage)`), `plan_fb`/`impl_fb` (`_v1_plan_fb`/`_v1_implementation_fb` as
# `{fb, current}`), `applied_revise` (`_v1_applied_revise` over the plan pair at stage "plan", else
# the implementation pair), `pinned` (`_v1_pinned`), `tgate` (`ctx.technical_gate()`) and
# `predicate`; then `reached` and the memo. A sequence outside its domain (the shim's
# `steps_domain`) raises a `ValueError` before any step runs. Every helper is local to a function
# (no module-level assignment).
def p5d_decide(repo_root, state, work_item_id=None, expect_state_identity=None, *, setup_entries=None):
    return p5b2_decide(repo_root, state, work_item_id, expect_state_identity, setup_entries=setup_entries)


def p5d_evaluate_catalogue(repo_root, state, work_item_id, *, setup_entries=None):
    return p5b2_evaluate_catalogue(repo_root, state, work_item_id, setup_entries=setup_entries)


def p5d_row_steps(repo_root, state, work_item_id, steps, *, setup_entries=None):
    memo = ((protocol._PARSER, protocol._PARSER, None), ("compute_bundle_id:plan", protocol._B, "plan"),
            ("compute_bundle_id:implementation", protocol._B, "implementation"),
            ("assert_feedback_matches_bundle", "assert_feedback_matches_bundle", None),
            ("is_technical_review_block_pinned", "is_technical_review_block_pinned", None),
            ("plan_approval_gate_status", "plan_approval_gate_status", None),
            ("technical_approval_gate_status", "technical_approval_gate_status", None),
            ("assert_apply_review_feedback_binding", "assert_apply_review_feedback_binding", None))
    calls = ("fb", "B", "accepts", "plan_fb", "impl_fb", "applied_revise", "pinned", "tgate", "predicate")
    rows = ("16a", "17", "18", "19", "20", "20a", "21", "30a", "31", "31a", "32", "33", "34", "35", "35a", "36")
    pre = "p5d_row_steps domain:"
    if work_item_id is not None and not isinstance(work_item_id, str):
        raise ValueError(f"{pre} work_item_id is a string or null")
    if not isinstance(steps, list):
        raise ValueError(f"{pre} steps is a list")
    for n, step in enumerate(steps):
        if not isinstance(step, dict) or "row" not in step or "call" not in step:
            raise ValueError(f"{pre} step {n} is an object with a row and a call")
        if step["row"] is not None and not isinstance(step["row"], str):
            raise ValueError(f"{pre} step {n}: row is a string or null")
        if not isinstance(step["call"], str) or step["call"] not in calls:
            raise ValueError(f"{pre} step {n}: call is one of {', '.join(calls)}")
        if "stage" in step and not isinstance(step["stage"], str):
            raise ValueError(f"{pre} step {n}: stage is a string")
        if step["call"] == "predicate" and step["row"] not in rows:
            raise ValueError(f"{pre} step {n}: a predicate names a row of slice P5d")

    def one(ctx, step):
        call, stage = step["call"], step.get("stage", "")
        if call == "fb":
            return {"fb": ctx.fb()}
        if call == "B":
            r = ctx.B(stage)
            return {"B": {"ok": r.ok, "value": r.value, "error": protocol.native_of(r.error), "kind": r.kind}}
        if call == "accepts":
            return {"accepts": ctx.bundle_binding_accepts(stage)}
        if call in ("plan_fb", "impl_fb"):
            fb, current = (protocol._v1_plan_fb if call == "plan_fb" else protocol._v1_implementation_fb)(ctx)
            return {"fb": fb, "current": current}
        if call == "applied_revise":
            pair = protocol._v1_plan_fb(ctx) if stage == "plan" else protocol._v1_implementation_fb(ctx)
            return {"applied_revise": protocol._v1_applied_revise(*pair)}
        if call == "pinned":
            return {"pinned": protocol._v1_pinned(ctx)}
        if call == "tgate":
            return {"tgate": ctx.technical_gate()}
        return {"match": protocol.ROWS_BY_ID[step["row"]].predicate(ctx)}

    def run():
        ctx = protocol._Context(Path(repo_root), state, work_item_id)
        out = []
        for step in steps:
            ctx.row_id = step["row"]
            try:
                entry = one(ctx, step)
            except protocol._ConditionRefused as refused:
                entry = {"refused": {"row_id": refused.row_id, "native": protocol.native_of(refused.exc),
                                     "str": str(refused)}}
            except Exception as exc:  # noqa: BLE001 -- the step's outcome is the comparison
                entry = {"raised": f"{type(exc).__name__}: {exc}"}
            out.append(entry)
        return {"steps": out, "reached": [list(pair) for pair in ctx.reached],
                "memo": {label: ctx.memo_value(name, key) for label, name, key in memo}}
    return _p5b2_call(setup_entries, run)
