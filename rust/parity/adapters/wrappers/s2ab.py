"""Parity wrappers: workflow_fingerprint (port step 2a); workflow_fingerprint file IO without git (port step 2b-i); workflow_fingerprint manifest readers and bundle checks (port step 2b-iii); workflow_fingerprint plan-stage pin, staging and stage baselines (port step 2b-ii).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import itertools
from wrappers._common import _b, _counter_uuid


# --- workflow_fingerprint (port step 2a) -------------------------------------
# Arguments or results JSON cannot carry: a `Path` result becomes `str`, a
# `bytes` argument travels as a Latin-1 string (one character per byte).

import tempfile  # noqa: E402

import workflow_fingerprint as fp  # noqa: E402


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
