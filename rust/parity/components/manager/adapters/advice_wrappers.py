"""Wrappers for `advice` and `coverage`, by the rules of `manager_wrappers.py`."""
import types
from pathlib import Path

from compatibility_wrappers import _in_world, _plain  # first: it puts `fixtures/` on the path
import m8_world  # noqa: E402,F401  (adds the release steps to `m6_world`)
from source_wrappers import _outcome, _Web


def _data_files(specs):
    from workflow_manager import compatibility

    return tuple(compatibility.DataFile(*spec) for spec in specs or ())


def _args(spec):
    if spec is None:
        return None
    paths = ("target", "release_dir", "manager_root")
    return types.SimpleNamespace(**{name: Path(value) if name in paths and value is not None else value
                                    for name, value in spec.items()})


def _context(spec):
    from workflow_manager import advice, compatibility

    spec = dict(spec or {})
    given = {name: spec[name] for name in (
        "installed_version", "installed_recorded", "cache_dir", "release_dir_version", "holds_data",
        "installed_local") if name in spec}
    missing = spec.get("missing_templates") or ()
    return advice.Context(
        args=_args(spec.get("args")), data_files=_data_files(spec.get("data_files")),
        missing_templates=tuple(t for t in compatibility.STATE_TEMPLATES if t in missing),
        data_findings=tuple(compatibility.Finding("warning", f["id"], f["title"], f["detail"])
                            for f in spec.get("data_findings") or ()), **given)


def _error(spec):
    import builtins

    from workflow_manager import compatibility, install, installation, release, source

    name, get = spec["class"], spec.get
    if name in ("CollisionError", "DriftError"):
        found = [install.Drift("a", "unexpected", detail) for detail in get("details") or ()]
        return getattr(install, name)("m", found)
    if name in ("TargetNotFoundError", "NotAGitRepositoryError", "AlreadyManagedError", "NotManagedError",
                "UnknownProfileError"):
        return getattr(install, name)("m")
    if name == "UnsupportedInstallationSchemaError":
        return installation.UnsupportedInstallationSchemaError("m", get("value"))
    if name in ("CorruptInstallationError", "NotInstalledError"):
        return getattr(installation, name)("m")
    if name == "ReleaseNotPublishedError":
        return source.ReleaseNotPublishedError("m", kind=get("kind"), origin=get("origin") or "option")
    if name == "ReleaseUnavailableError":
        return source.ReleaseUnavailableError("m", kind=get("kind"), version=get("version"), source=get("source"))
    if name == "ReleaseFloorError":
        return source.ReleaseFloorError("m", kind=get("kind"), installed=get("installed"), needs=get("needs"))
    if name == "ReleaseIncompatibleError":
        return source.ReleaseIncompatibleError("m", version="1.0.0", needs=get("needs"))
    if name == "ReleaseIntegrityError":
        return release.ReleaseIntegrityError("m", kind=get("kind"), version=get("version"),
                                             newer_manager=get("newer_manager") or False)
    if name == "DiscoveryFailure":
        return source.DiscoveryFailure("m")
    if name == "ContainmentError":
        return compatibility.ContainmentError("m", kind=get("kind"))
    return getattr(builtins, name)("m")


def _answer(call):
    from workflow_manager import advice

    fn, context = call["fn"], lambda: _context(call.get("context"))
    if fn == "step":
        given, error = context(), _error(call["error"])
        return [advice.needs_data(error, given.args), advice.next_step(error, given)]
    if fn == "problem_step":
        return advice.problem_step(context(), list(call["problems"]))
    if fn in ("success_step", "doctor_step", "unmanaged_status_step"):
        return getattr(advice, fn)(context())
    if fn == "options":
        options, note = advice._options(context(), call.get("version"))
        return [[[flag, str(value)] for flag, value in options], note]
    if fn == "data_step":
        files = _data_files(call.get("files"))
        return advice.data_step(advice.Context(args=types.SimpleNamespace(target=call["repo"]), data_files=files))
    if fn == "global":
        misplaced = advice.misplaced_global_options(list(call["unrecognized"]))
        return [misplaced, advice.global_option_step(misplaced, call.get("command"))]
    if fn == "command_step":
        return advice.command_step()
    if fn == "page":
        return advice.page(call["name"], call.get("anchor"))
    if fn == "coverage_step":
        try:
            return advice.coverage_step(call["title"])
        except ValueError as error:
            return {"exception": f"ValueError: {error}"}
    if fn == "not_a_directory":
        collisions = [types.SimpleNamespace(detail=detail) for detail in call["details"]]
        return advice._not_a_directory_tail(types.SimpleNamespace(collisions=collisions))
    raise ValueError(f"unknown fn {fn!r}")


def run(calls):
    return _plain([_answer(call) for call in calls])


def _gather(call):
    from workflow_manager import coverage, release, source

    web = _Web(call.get("web") or {})
    source._http_read = web.read

    def gathered():
        pins = source.load_pins(Path(call["pins"]))
        target = release.Release(Path(call["target"]))
        origin = None if call.get("source") is None else source.ReleaseSource(call["source"])
        cache = source.ReleaseCache(call["cache"], origin, pins, discover=call.get("discover") or False)
        deadline = None if call.get("seconds") is None else source.Deadline(call["seconds"])
        found = coverage.gather_metadata(cache, call.get("installed"), target, deadline=deadline)
        whole = {name: getattr(found, name) for name in (
            "versions", "blocks", "unreadable", "catalog_incomplete", "listed", "listing")}
        # Sorted: the port's maps are, and nothing reads their order.
        return whole | {name: dict(sorted(whole[name].items())) for name in ("blocks", "unreadable")}

    return [_outcome(gathered), web.asked]


@_in_world
def gather(calls):
    return [_gather(call) for call in calls]
