"""Wrappers for `workflow_manager.package`; the rules are in `manager_wrappers.py`."""


def constants():
    from workflow_manager import package

    names = ("SUMS_NAME", "MANIFEST_NAME", "DIR_MODE", "EXECUTABLE_MODE", "FILE_MODE", "MAX_UNPACKED_BYTES")
    return {name: getattr(package, name) for name in names}


def names(version):
    from workflow_manager import package

    return [package.archive_name(version), package.manifest_asset_name(version), package.top_directory(version)]


def file_sha256(path):
    from pathlib import Path

    from workflow_manager import package

    return package.file_sha256(Path(path))


def sha256sums_text(files):
    from pathlib import Path

    from workflow_manager import package

    return package.sha256sums_text([Path(name) for name in files])


def extract(archive, dest, version=None):
    """The release, and the mode of each of its files: the harness records only whether one is
    executable. A directory's mode depends on the umask."""
    from pathlib import Path

    from workflow_manager import package

    release = package.extract_package(Path(archive), Path(dest), version)
    files = [path for path in sorted(release.root.rglob("*")) if path.is_file()]
    return {"root": str(release.root), "version": release.version,
            "modes": {path.relative_to(release.root).as_posix(): path.stat().st_mode & 0o7777 for path in files}}
