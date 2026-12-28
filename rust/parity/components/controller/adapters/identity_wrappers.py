"""Wrapper for `controller.version`, `buildinfo`, `identity` and `handoff` (slice C3). The Rust side
is `rust/crates/workflow-controller/src/parity_ops/identity.rs`.

A case is a script: steps that prepare files, Git repositories and the environment, and calls. Both
sides run the same steps, in the harness's hermetic environment (fixed author and dates, no Git
configuration). The result has one entry per call: `[function, "ok", value]`,
`[function, "refusal", {class, code, message, evidence}]` or `[function, "exception", "Class: text"]`.
"""
import importlib
import os
import shutil
import subprocess
from pathlib import Path

from git_settings import NO_TIDYING


def _write(path, text):
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    Path(path).write_bytes(text.encode())


def _write_hex(path, name, data):
    """A file whose name or content is not UTF-8: both in hex, below the directory `path`."""
    os.makedirs(path, exist_ok=True)
    with open(os.path.join(os.fsencode(path), bytes.fromhex(name)), "wb") as fh:
        fh.write(bytes.fromhex(data))


def _remove(path):
    if os.path.isdir(path) and not os.path.islink(path):
        shutil.rmtree(path)
    else:
        os.unlink(path)


def _env(name, value):
    if value is None:
        os.environ.pop(name, None)
    else:
        os.environ[name] = value


STEPS = {
    "git": lambda *args: subprocess.run(["git", *args], check=True, capture_output=True, env={**os.environ, **NO_TIDYING}),
    "write": _write,
    "write-hex": _write_hex,
    "mkdir": lambda path: os.makedirs(path),
    "remove": _remove,
    "symlink": os.symlink,
    "env": _env,
}


def _identity(fields):
    from controller import identity

    fields = dict(fields)
    for name in ("source_root", "origin_source_root"):
        fields[name] = None if fields[name] is None else Path(fields[name])
    return identity.ControllerIdentity(**fields)


def _resolution(answer):
    return [answer.runtime_kind, str(answer.code_root), answer.build, answer.reason, answer.version]


def _handoff_fields(found):
    if found is None:
        return None
    return [found.from_generation, found.from_commit, found.to_generation, found.to_commit,
            str(found.source_root), found.from_version, found.to_version]


def _handoff(fields):
    from controller import handoff

    generation, commit, to_generation, to_commit, root, from_version, to_version = fields
    return handoff.Handoff(generation, commit, to_generation, to_commit, Path(root),
                           from_version, to_version)


def _calls():
    from controller import buildinfo, handoff, identity, version

    def package_version(root):
        # Python keeps a directory listing while the directory's mtime is unchanged.
        importlib.invalidate_caches()
        return version.package_version(Path(root))

    def resolve(root):
        importlib.invalidate_caches()
        return _resolution(identity.resolve_runtime(Path(root)))

    def best_effort(root):
        importlib.invalidate_caches()
        return identity._best_effort_version(Path(root))

    return {
        "version.parse_static_version": lambda text, where: version.parse_static_version(text, where=where),
        "version.declares_dynamic_version":
            lambda text, where: version.declares_dynamic_version(text, where=where),
        "version.static_pyproject_version": lambda root: version.static_pyproject_version(Path(root)),
        "version.tag_version": lambda root, rev: version.tag_version(Path(root), rev),
        "version.source_version": lambda root: version.source_version(Path(root)),
        "version.local_build_version": lambda root: version.local_build_version(Path(root)),
        "version.package_version": package_version,
        "buildinfo.tag_for_version": buildinfo.tag_for_version,
        "buildinfo.version_for_tag": buildinfo.version_for_tag,
        "buildinfo.compute_package_digest": lambda path: buildinfo.compute_package_digest(Path(path)),
        "buildinfo.digest_of_file_hashes": buildinfo.digest_of_file_hashes,
        "buildinfo.validate_build_info":
            lambda obj, expected: buildinfo.validate_build_info(obj, expected_version=expected).to_dict(),
        "identity.constants": lambda: [
            list(identity._SNAPSHOT_DIRS), list(identity._SNAPSHOT_FILES), identity._SOURCE_PIN_NAME,
            identity.EXEC_HANDOFF_ENV, identity.SOURCE_KIND_COMMIT, identity.SOURCE_KIND_WORKTREE,
            identity.SOURCE_KIND_UNPINNED, identity.SOURCE_KIND_PACKAGE, identity.RUNTIME_KIND_SOURCE,
            identity.RUNTIME_KIND_PACKAGE, identity.RUNTIME_KIND_UNIDENTIFIED,
            identity._GENERATION_SOURCE_PACKAGE, identity.UNKNOWN_VERSION, version.DISTRIBUTION_NAME,
            version.NO_TAG_VERSION, buildinfo.BUILD_INFO_NAME, buildinfo.BUILD_INFO_SCHEMA_VERSION,
            buildinfo.PACKAGE_NAME, list(buildinfo.BUILD_ORIGINS)],
        "identity.read_exec_handoff": identity.read_exec_handoff,
        "identity.compute_tree_digest": lambda path: identity.compute_tree_digest(Path(path)),
        "identity.is_dirty": lambda origin: identity._is_dirty(Path(origin)),
        "identity.parse_generation": lambda raw, desc: identity._parse_generation(raw, source_desc=desc),
        "identity.read_generation": lambda origin: identity._read_generation(Path(origin)),
        "identity.source_probe_failure": lambda root: identity._source_probe_failure(Path(root)),
        "identity.best_effort_version": best_effort,
        "identity.resolve_runtime": resolve,
        "identity.resolution": lambda ident: _resolution(_identity(ident).resolution()),
        "identity.package_commit": identity._package_commit,
        "identity.runtime_record": lambda ident: identity.runtime_record(_identity(ident)),
        "identity.describe_runtime": lambda ident: identity.describe_runtime(_identity(ident)),
        "identity.short": identity._short,
        "identity.verify_snapshot_directory":
            lambda dest, digest: identity._verify_snapshot_directory(Path(dest), digest),
        "identity.read_package_generation": lambda path: identity._read_package_generation(Path(path)),
        "identity.snapshot_version": lambda snapshot, kind, origin, commit: identity._snapshot_version(
            Path(snapshot), kind, origin=Path(origin), commit=commit),
        "identity.pinned_version": lambda data, root: identity._pinned_version(data, Path(root)),
        "identity.refuse_unverifiable_package": lambda origin, build, allow: identity._refuse_unverifiable_package(
            Path(origin), build, allow_dirty=allow),
        "handoff.read_committed_version": lambda root: handoff._read_committed_version(Path(root)),
        "handoff.detect": lambda ident, root: _handoff_fields(handoff.detect(_identity(ident), Path(root))),
        "handoff.write_handoff_record": lambda root, found, complete, still_open, command, now:
            handoff.write_handoff_record(
                Path(root), _handoff(found), jobs_complete=complete, jobs_open=still_open,
                next_generation_command=command, now=now),
    }


def script(steps):
    from controller.errors import ControllerError

    calls, out = _calls(), []
    for name, *args in steps:
        if name in STEPS:
            STEPS[name](*args)
            continue
        call = calls[name]
        try:
            out.append([name, "ok", call(*args)])
        except ControllerError as exc:
            out.append([name, "refusal", {"class": type(exc).__name__, "code": exc.code,
                                          "message": exc.message, "evidence": exc.evidence}])
        except Exception as exc:
            out.append([name, "exception", "%s: %s" % (type(exc).__name__, exc)])
    return out
