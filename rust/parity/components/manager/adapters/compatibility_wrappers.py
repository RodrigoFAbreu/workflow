"""Wrappers for the repository facts of `compatibility.py`, by the rules of `manager_wrappers.py`.

Each takes `world=`, the steps of `fixtures/m6_world.py`. A path is given as text, `b:` for latin-1
bytes; a byte that is not UTF-8 is shown in a result as its surrogate escape.
"""
import contextlib
import dataclasses
import functools
import os
import sys
import types
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parent.parent / "fixtures"))
import m6_world  # noqa: E402


def _module():
    from workflow_manager import compatibility

    return compatibility


def _plain(value):
    if isinstance(value, str):
        return value.encode("utf-8", "backslashreplace").decode("utf-8")
    if isinstance(value, Path):
        return _plain(str(value))
    if isinstance(value, (list, tuple)):
        return [_plain(item) for item in value]
    if isinstance(value, (set, frozenset)):
        return sorted(_plain(item) for item in value)
    if isinstance(value, dict):
        return {_plain(k): _plain(v) for k, v in value.items()}
    if dataclasses.is_dataclass(value):
        return {f.name: _plain(getattr(value, f.name)) for f in dataclasses.fields(value)}
    return value


def _in_world(call):
    @functools.wraps(call)
    def run(*args, world=None):
        context = contextlib.nullcontext() if world is None else m6_world.world(world)
        with context as root:
            if root is not None:
                args = m6_world.expand(list(args), root)
            return _plain(call(*args))

    return run


def _path(text):
    return Path(m6_world.path_of(text))


@_in_world
def constants():
    names = ("GOVERNING_VERSIONS", "STATE_SCHEMA_VERSION", "STATE_PATH", "CONFIG_PATH", "GATE_POLICY_PATH",
             "INSTALLATION_RECORD_PATH", "CLAIMS_RELDIR", "PLAN_PHASES", "IMPLEMENTING_OR_LATER_PHASES",
             "NON_ACTIVE_EXEMPT_PHASES", "AMBIENT_EXCLUDED_PATHS", "ALWAYS_HUMAN_GATES", "RETIRED_DEFAULT_FROM",
             "RETIRED_DEFAULT_NEXT_STEP", "NOT_MANAGED_PROBLEM", "RETIREMENT_GREP", "ACTIVATION_GREP",
             "GIT_TIMEOUT_SECONDS", "IN_FLIGHT_LIMIT", "PROTECTED", "EXCLUDED", "UNCLASSIFIED")
    found = {name: getattr(_module(), name) for name in names}
    found["ALWAYS_HUMAN_GATES"] = {gate: sorted(v) for gate, v in found["ALWAYS_HUMAN_GATES"].items()}
    return found


@_in_world
def versions(a, b):
    m = _module()
    return [m.version_key(a), m.version_key(b), m._lt(a, b), m._le(a, b)]


@_in_world
def recorded_release(name):
    installation = types.SimpleNamespace(workflow_version=name)
    return _module().recorded_release(types.SimpleNamespace(installation=installation))


@_in_world
def is_strict_version(value):
    from workflow_manager import source

    return source.is_strict_version(value)


def _command(command):
    return None if command is None else _plain(command) | {"rendered": _plain(command.render())}


@_in_world
def command(family, argv, note):
    return _command(_module().Command(family, tuple(argv), note))


@_in_world
def render_command(argv):
    return _module().render_command(argv)


@_in_world
def manager_command(args, release_version, withheld, target, options):
    return _command(_module().manager_command(
        *args, release_version=release_version, withheld=withheld, target=target,
        options=tuple(tuple(pair) for pair in options)))


@_in_world
def rerun_phrase(withheld, command_is_write, page_url, phrase=None):
    extra = () if phrase is None else (phrase,)
    return _module().rerun_phrase(withheld, command_is_write, page_url, *extra)


@_in_world
def git_command(target, args, inspection):
    return _command(_module().git_command(_path(target), *args, inspection=inspection))


@_in_world
def git_init_command(target):
    return _command(_module().git_init_command(_path(target)))


@_in_world
def slash_command(name, args):
    return _command(_module().slash_command(name, *args))


@_in_world
def artifacts_relpath(work_item_id):
    return _module().artifacts_relpath(work_item_id)


def _stage(data):
    return _module()._stage(data)


@_in_world
def classify(paths, stage):
    m = _module()
    return [[path, m.classify_plan_stage(path, _stage(stage)), m.classify_implementation_stage(path, _stage(stage))]
            for path in paths]


@_in_world
def git_argv(repo, args):
    return _module().git_argv(_path(repo), *args)


@_in_world
def git_env(target, extra_config, drop_config_parameters):
    options = _module().git_options(_path(target), tuple(tuple(pair) for pair in extra_config), drop_config_parameters)
    return dict(sorted(options["env"].items()))


@_in_world
def run_git(calls):
    """Each call: [repo, args, stdin, raw]."""
    results = [_module().run_git(_path(repo), *args, stdin=stdin, raw=raw) for repo, args, stdin, raw in calls]
    return [{"returncode": r.returncode, "stdout": r.stdout} for r in results]


@_in_world
def git_path(target, flag):
    return _module()._git_path(_path(target), flag)


@_in_world
def detect_partial_clone(target):
    return _module().detect_partial_clone(_path(target))


@_in_world
def holds_data(target):
    m, path = _module(), _path(target)
    return [m.holds_data(path), m.head_held_templates(path), m.missing_templates(path)]


@_in_world
def read_work_items(target, shown, options):
    """`status`: the work in flight, and the block that shows it."""
    m = _module()
    flight = m.read_work_items(_path(target))
    lines = m.render_work_in_flight(flight, shown, tuple(tuple(pair) for pair in options))
    return {"flight": flight, "lines": lines}


@_in_world
def read_repository(target):
    facts = _module().read_repository(_path(target))
    found = {}
    for field in dataclasses.fields(facts):
        value = getattr(facts, field.name)
        if field.name == "options_for":
            value = value(None)
        elif field.name == "installation" and value is not None:
            value = value.to_dict()
        elif field.name == "items":
            value = [_plain(item) | {name: getattr(item, name) for name in ("active", "legacy", "implementing_or_later")}
                     for item in value]
        found[field.name] = value
    return found | {"inspection_complete": facts.inspection_complete}


def _refusal_text(error):
    """A refusal's own text may hold a surrogate, which no frame can."""
    error.args = tuple(_plain(a) for a in error.args)
    return error


@_in_world
def protected_set(target):
    try:
        return _module().protected_set(_path(target))
    except _module().ContainmentError as error:
        raise _refusal_text(error)


@_in_world
def plan_destinations(release_cache, environ, target, versions):
    options = types.SimpleNamespace(release_cache=None if release_cache is None else m6_world.path_of(release_cache))
    environ = {name: m6_world.path_of(value) for name, value in environ.items()}
    try:
        return _module().plan_destinations(options, environ, _path(target), versions)
    except _module().ContainmentError as error:
        raise _refusal_text(error)


@_in_world
def cache_root(option, environ):
    from workflow_manager import source

    return source.cache_root(option, environ)
