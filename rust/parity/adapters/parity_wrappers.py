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
