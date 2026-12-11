"""Parity wrappers: workflow_fingerprint git-reaching functions (port step 2c-alpha).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_fingerprint as fp
import os
import shutil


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
