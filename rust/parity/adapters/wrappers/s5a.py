"""Parity wrappers: workflow_state git transitions (port step 5a).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
from wrappers._common import _bytes


# --- workflow_state git transitions (port step 5a) ---------------------------
# `repo_root`-like arguments become `Path`; a set result becomes the sorted list;
# bytes travel as {"b64": ...}.

import base64  # noqa: E402
import os  # noqa: E402

import workflow_state as ws  # noqa: E402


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
