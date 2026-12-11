"""Parity wrappers: workflow_state git and IO transitions (port step 5b).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
from wrappers._common import _evidence, _probing, _setup, _subst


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
