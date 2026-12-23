"""Wrappers for Manager functions whose arguments or result JSON cannot carry.

A case names `manager_wrappers.<name>`, or `workflow_manager.<module>.<function>` directly when
no conversion is needed. A wrapper only converts (a `Path`, a set in a stated order); it never
catches a refusal and never decides anything. Import the Manager inside the wrapper, so that
one case loads only what it tests.
"""


def parity_echo(value):
    """The demonstration op: the value, through both encodings. No Manager code."""
    return value


def parse_manifest_manager(text):
    from workflow_manager import release

    return release.parse_manifest_manager(text.encode("utf-8"))


def parse_manifest_manager_hex(digits):
    from workflow_manager import release

    return release.parse_manifest_manager(bytes.fromhex(digits))


def manager_missing_items(raw):
    from workflow_manager import release

    return release.parse_manager_block(raw).missing_items()


def module_constants():
    from workflow_manager import installation, release

    names = ("INSTALL_PROFILES", "STATE_TEMPLATES", "RELEASE_TEMPLATES", "GITIGNORE_TEMPLATE", "CLAUDE_TEMPLATE",
             "MERGED_TEMPLATES", "MANAGER_SCHEMA_VERSION", "DETECTOR_KINDS")
    return {name: getattr(release, name) for name in names} | {
        "ITEMS": release.ManagerBlock.ITEMS, "INSTALLATION_DIR": installation.INSTALLATION_DIR,
        "INSTALLATION_FILE": installation.INSTALLATION_FILE, "SCHEMA_VERSION": installation.SCHEMA_VERSION}


def release_sha256(text):
    from workflow_manager import release

    return release.sha256(text.encode("utf-8"))


def sorted_versions(names):
    from workflow_manager import release

    return sorted(names, key=release._version_key)


def release_call(root, name, *args):
    """`Release(root)`, then one of its attributes or methods."""
    from pathlib import Path

    from workflow_manager.release import Release

    found = getattr(Release(Path(root)), name)
    found = found(*args) if callable(found) else found
    if name == "verify":  # a file name that is not UTF-8 holds surrogates
        found = [problem.encode("utf-8", "backslashreplace").decode("utf-8") for problem in found]
    return found


def not_managed_text(target):
    from pathlib import Path

    from workflow_manager import installation

    return installation.not_managed_text(Path(target))


def installation_path(target):
    from pathlib import Path

    from workflow_manager import installation

    return str(installation.installation_path(Path(target)))


def schema_error_newer(value):
    from workflow_manager import installation

    return installation.UnsupportedInstallationSchemaError("", value).newer


def installation_read(target):
    from pathlib import Path

    from workflow_manager.installation import Installation

    return Installation.read(Path(target))


def installation_rewritten(target):
    """What reading a record and serializing it again gives."""
    return installation_read(target).serialize()


def _installation(fields):
    from workflow_manager.installation import Installation

    return Installation(**{"workflow_version": None, "profile": None, "upstream": None} | fields)


def installation_to_dict(fields):
    return _installation(fields).to_dict()


def installation_serialize(fields):
    return _installation(fields).serialize()


def installation_all_paths(fields):
    return sorted(_installation(fields).all_paths)
