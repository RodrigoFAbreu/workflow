"""Parity wrappers: workflow_fingerprint manifest writers, finalizers and the closing check (slice FG1).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import itertools
import os
import tempfile
import types
from types import MappingProxyType as _Proxy

import workflow_fingerprint as fp
from wrappers._common import _counter_uuid
from wrappers.s2c_alpha import _fg_setup


# --- workflow_fingerprint writers and finalizers (slice FG1) ------------------------------
# `repo_root` and the other paths are strings relative to the case's working directory. `setup`
# lists step 2c-alpha's steps (`_fg_setup`), run before the call; `race` lists steps run once, from
# a patched `current_worktree_root_and_head`, before its own git calls (the Rust op runs them before
# the first `git rev-parse --show-toplevel`). `current_worktree_root_and_head` answers the root
# `/parity/worktree` (its git calls still run): the run's directory is temporary and the root is hashed
# into `bundle_id`. `os.getpid()` answers 4242 (the temporary manifest is
# `.MANIFEST.md.tmp-4242`), the closing check's `tempfile.TemporaryDirectory()` is
# `.fg1-tmp/tmp00000001` (made and removed again), and `uuid.uuid4().hex` counts 1, 2, ... (D-005).
# A pair is answered as a list, a set as a sorted list.

class _PidOs(types.ModuleType):
    """`os` with a fixed `getpid()`; everything else is the real module."""

    def __init__(self):
        super().__init__("os")

    def __getattr__(self, name):
        return getattr(os, name)

    @staticmethod
    def getpid():
        return 4242


def _fg1_prepare(repo_root, setup, race):
    _fg_setup(repo_root, setup)
    fp.os = _PidOs()
    real = fp.current_worktree_root_and_head
    state = {"fired": False}

    def fixed_root(root):
        if race and not state["fired"]:
            state["fired"] = True
            _fg_setup(repo_root, race)
        _real_root, head = real(root)
        return "/parity/worktree", head

    fp.current_worktree_root_and_head = fixed_root


def _fg1_tmp(call):
    root = os.path.abspath(".fg1-tmp")
    os.makedirs(root, exist_ok=True)
    counter = itertools.count(1)
    tempfile.tempdir = root
    tempfile._get_candidate_names = lambda: ("%08d" % n for n in counter)
    try:
        return call()
    finally:
        try:
            os.rmdir(root)
        except OSError:
            pass


def fg1_write_manifest_with_verified_identifiers(
        repo_root, bundle_dir, base, work_item_type, work_item_id, plan_revision,
        protected, excluded_paths, excluded_prefixes, allow_rebind=False, pin_dir=None, setup=None, race=None):
    _fg1_prepare(repo_root, setup, race)
    protected, excluded_paths, excluded_prefixes = (
        frozenset(protected), _Proxy(dict(excluded_paths)), _Proxy(dict(excluded_prefixes)))
    return list(fp.write_manifest_with_verified_identifiers(
        Path(repo_root), Path(bundle_dir), base, work_item_type, work_item_id, plan_revision,
        protected, excluded_paths, excluded_prefixes,
        allow_rebind=allow_rebind, pin_dir=None if pin_dir is None else Path(pin_dir)))


def fg1_write_manifest_with_verified_identifiers_for_work_item(
        repo_root, work_item_id, base=None, allow_rebind=False, bundle_dir=None, pin_dir=None,
        setup=None, race=None):
    _fg1_prepare(repo_root, setup, race)
    return list(fp.write_manifest_with_verified_identifiers_for_work_item(
        Path(repo_root), work_item_id, base=base, allow_rebind=allow_rebind,
        bundle_dir=None if bundle_dir is None else Path(bundle_dir),
        pin_dir=None if pin_dir is None else Path(pin_dir)))


def fg1_write_manifest_with_verified_identifiers_implementation_stage(
        repo_root, bundle_dir, base, head, work_item_type, work_item_id,
        protected_paths, protected_prefixes, excluded_paths, excluded_prefixes,
        allow_rebind=False, implementation_revision=None, reviewed_implementation_head=None,
        setup=None, race=None):
    _fg1_prepare(repo_root, setup, race)
    mappings = [_Proxy(dict(m)) for m in (protected_paths, protected_prefixes, excluded_paths, excluded_prefixes)]
    return list(fp.write_manifest_with_verified_identifiers_implementation_stage(
        Path(repo_root), Path(bundle_dir), base, head, work_item_type, work_item_id, *mappings,
        allow_rebind=allow_rebind, implementation_revision=implementation_revision,
        reviewed_implementation_head=reviewed_implementation_head))


def fg1_write_manifest_with_verified_identifiers_implementation_stage_for_work_item(
        repo_root, work_item_id, base, head="HEAD", allow_rebind=False, setup=None, race=None):
    _fg1_prepare(repo_root, setup, race)
    return list(fp.write_manifest_with_verified_identifiers_implementation_stage_for_work_item(
        Path(repo_root), work_item_id, base, head=head, allow_rebind=allow_rebind))


def fg1__closing_bundle_generation_check(
        repo_root, bundle_dir, archive_path, stage, work_item_id, pin_dir=None, setup=None, race=None):
    _fg1_prepare(repo_root, setup, race)
    return list(_fg1_tmp(lambda: fp._closing_bundle_generation_check(
        Path(repo_root), Path(bundle_dir), Path(archive_path), stage, work_item_id,
        pin_dir=None if pin_dir is None else Path(pin_dir))))


def fg1_finalize_bundle_generation(repo_root, bundle_dir, archive_path, stage, work_item_id, setup=None, race=None):
    _fg1_prepare(repo_root, setup, race)
    _counter_uuid()
    return _fg1_tmp(lambda: fp.finalize_bundle_generation(
        Path(repo_root), Path(bundle_dir), Path(archive_path), stage, work_item_id))


def fg1_finalize_staged_plan_bundle_generation(repo_root, work_item_id, token, setup=None, race=None):
    _fg1_prepare(repo_root, setup, race)
    return _fg1_tmp(lambda: fp.finalize_staged_plan_bundle_generation(Path(repo_root), work_item_id, token))


def fg1__consumed_plan_review_content_ids_of(repo_root, work_item_id, setup=None, race=None):
    _fg1_prepare(repo_root, setup, race)
    return sorted(fp._consumed_plan_review_content_ids_of(Path(repo_root), work_item_id))
