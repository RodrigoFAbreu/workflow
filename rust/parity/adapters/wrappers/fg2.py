"""Parity wrappers: workflow_fingerprint changes since review, the stage baseline reader and the
pin-sourced plan-stage review content (slice FG2).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
from types import MappingProxyType as _Proxy
import builtins as _builtins
import os as _os
import subprocess as _subprocess

import workflow_fingerprint as fp


# --- slice FG2 ---------------------------------------------------------------------------------
# Paths are strings relative to the case's working directory (`repo_root` is "."); a `Path` in a
# result becomes `str`. A `frozenset` argument is `frozenset(x)` of the JSON value and a mapping
# argument `MappingProxyType(dict(x))` (a list of pairs gives non-`str` keys); both are built in
# the wrapper, in argument order, as the Python callers build them. A `bytes` result is the
# `#bytes` frame; bytes inside a JSON result travel as Latin-1 text (one character per byte).
# `setup` (a keyword of every wrapper) lists steps run first, in order, by the same rules in the
# Rust op: `{"git": [args]}` runs git in the working directory, `{"mkdir": path}` makes a directory
# (an input tree cannot hold an empty one).


def _fg2_setup(setup):
    for step in setup or []:
        if "git" in step:
            _subprocess.run(["git", *step["git"]], check=True, capture_output=True)
        elif "mkdir" in step:
            _os.makedirs(step["mkdir"], exist_ok=True)
        else:
            raise ValueError("unknown setup step %r" % (step,))


def _sets(sets):
    return tuple(_Proxy(dict(x)) for x in sets)


def _baseline(result):
    if result is None:
        return None
    out = dict(result)
    out["pin_dir"] = None if out["pin_dir"] is None else str(out["pin_dir"])
    return out


def fg2_snapshot_pin(repo_root, pin_dir, rel_path, setup=None):
    _fg2_setup(setup)
    return fp._snapshot_pin(Path(repo_root), Path(pin_dir), rel_path)


def fg2_compute_review_content_manifest_plan_stage_from_pin(repo_root, pin_dir, protected, setup=None):
    _fg2_setup(setup)
    return fp.compute_review_content_manifest_plan_stage_from_pin(
        Path(repo_root), Path(pin_dir), frozenset(protected),
    )


def fg2_compute_review_content_id_plan_stage_from_pin(
    repo_root, pin_dir, base, work_item_type, work_item_id, plan_revision,
    protected, excluded_paths, excluded_prefixes, setup=None,
):
    """Answers `[digest, projection]`."""
    _fg2_setup(setup)
    digest, projection = fp.compute_review_content_id_plan_stage_from_pin(
        Path(repo_root), Path(pin_dir), base, work_item_type, work_item_id, plan_revision,
        frozenset(protected), _Proxy(dict(excluded_paths)), _Proxy(dict(excluded_prefixes)),
    )
    return [digest, projection]


def fg2_read_stage_baseline_checked(repo_root, work_item_id, role, setup=None):
    _fg2_setup(setup)
    return _baseline(fp._read_stage_baseline_checked(Path(repo_root), work_item_id, role))


def fg2_read_stage_baseline(repo_root, work_item_id, role, setup=None):
    _fg2_setup(setup)
    return _baseline(fp.read_stage_baseline(Path(repo_root), work_item_id, role))


def fg2_plan_pin_diff(old_pin_dir, new_pin_dir, setup=None):
    _fg2_setup(setup)
    return fp._plan_pin_diff(Path(old_pin_dir), Path(new_pin_dir))


def fg2_implementation_diff(repo_root, old_head, old_sets, new_sets, setup=None):
    """`old_sets` and `new_sets` are the four mappings each (protected paths and prefixes, then
    excluded paths and prefixes)."""
    _fg2_setup(setup)
    return fp._implementation_diff(Path(repo_root), old_head, _sets(old_sets), _sets(new_sets))


def _fg2_builder(spec):
    """A section builder from its JSON spec: `{"basis": {...}}` (the diff as Latin-1 text),
    `{"no_basis": reason}` or `{"raise": [class, message]}` (a builtin exception class)."""
    def build():
        if "basis" in spec:
            basis = dict(spec["basis"])
            basis["diff"] = basis["diff"].encode("latin-1")
            return basis
        if "no_basis" in spec:
            raise fp._NoSectionBasis(spec["no_basis"])
        cls, message = spec["raise"]
        raise getattr(_builtins, cls)(message)
    return build


def fg2_collect_sections(stage, specs, setup=None):
    """Answers `[[role, section], ...]`: a reason string, or the basis with its diff as Latin-1 text."""
    _fg2_setup(setup)
    sections = fp._collect_sections(stage, {role: _fg2_builder(spec) for role, spec in specs.items()})
    out = []
    for role, section in sections:
        if isinstance(section, dict):
            section = dict(section, diff=section["diff"].decode("latin-1"))
        out.append([role, section])
    return out


def fg2_plan_stage_changes(repo_root, work_item_id, out_path, outgoing_bundle_dir, outgoing_pin_dir, staging_pin_dir, setup=None):
    _fg2_setup(setup)
    return fp._plan_stage_changes(
        Path(repo_root), work_item_id, Path(out_path), Path(outgoing_bundle_dir),
        Path(outgoing_pin_dir), Path(staging_pin_dir),
    )


def fg2_implementation_stage_changes(repo_root, work_item_id, out_path, outgoing_bundle_dir, setup=None):
    _fg2_setup(setup)
    return fp._implementation_stage_changes(
        Path(repo_root), work_item_id, Path(out_path), Path(outgoing_bundle_dir),
    )


def fg2_write_changes_since_review(
    repo_root, work_item_id, stage, out_path, outgoing_bundle_dir=None, outgoing_pin_dir=None,
    staging_pin_dir=None, setup=None,
):
    _fg2_setup(setup)
    return fp.write_changes_since_review(
        repo_root, work_item_id, stage, out_path, outgoing_bundle_dir=outgoing_bundle_dir,
        outgoing_pin_dir=outgoing_pin_dir, staging_pin_dir=staging_pin_dir,
    )
