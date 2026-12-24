"""Wrappers for `retention_policy.py`, by the rules of `manager_wrappers.py`."""
from pathlib import Path


def _module():
    from workflow_manager import retention_policy

    return retention_policy


def constants():
    names = ("PROGRAM", "DIRECTORY", "POLICY_FILE", "RECORD_FILE", "POLICY_LIMIT", "RECORD_LIMIT", "SCHEMA_VERSION",
             "MODES", "THRESHOLDS", "UNATTENDED_BOOLEANS", "UNATTENDED_INTEGERS", "PROBLEM_LIMIT", "DIGEST_SHOWN",
             "ARCHIVE_ROOT", "WORDS")
    return {name: getattr(_module(), name) for name in names}


def _state(fields):
    return _module().PolicyState(**fields | {"problems": tuple(fields.get("problems", ()))})


def block(fields, target):
    return _module().block(_state(fields), Path(target))


def unattended_lines(fields, target, adopting=False):
    return _module().unattended_lines(_state(fields), Path(target), adopting=adopting)


def step_for(state, target):
    return _module().step_for(state, Path(target))


def adopt_command(target):
    return _module().adopt_command(Path(target))


def paths(target):
    policy = _module()
    return [str(path(Path(target))) for path in (policy.directory, policy.policy_path, policy.record_path)]


def sentences(digest):
    return [_module().sentence(digest), _module().unattended_sentence(digest)]


def holds(text, digest):
    return [_module().confirmation_holds(text, digest), _module().unattended_confirmation_holds(text, digest)]


def load(target):
    """This frame matters: with it `_parse` runs as deep as under `adopt-retention-policy`."""
    return _module().load(Path(target))


def usable_policy(target):
    return _module().usable_policy(Path(target))


def adopt(target, confirmation):
    """The two calls of `adopt-retention-policy --confirm`."""
    policy = _module()
    return policy.apply(Path(target), policy.usable_policy(Path(target)), confirmation)


def adopted_mode(target, confirmation):
    adopt(target, confirmation)
    return _module().record_path(Path(target)).stat().st_mode & 0o7777


def apply(target, fields, confirmation):
    return _module().apply(Path(target), _state(fields), confirmation)
