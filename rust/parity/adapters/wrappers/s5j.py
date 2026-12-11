"""Parity wrappers: slice 5j: the config transforms, the registry generators and the artifact-declaration template.

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
import workflow_state
import json as _json
import sys as _sys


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
