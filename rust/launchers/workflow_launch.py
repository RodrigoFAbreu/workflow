"""Inactive, reusable exec launcher for packaged Workflow commands."""
import os
from pathlib import Path
import stat
import sys


def checkout_root():
    """The nearest folder at or above the current one with a `.git`, when both belong to this user, else the current one."""
    here = os.getcwd()
    folder = here
    while True:
        dot_git = os.path.join(folder, ".git")
        if os.path.isdir(dot_git) or os.path.isfile(dot_git):
            owners = {os.stat(folder).st_uid, os.stat(dot_git).st_uid}
            return folder if owners == {os.geteuid()} else here
        if folder == os.path.dirname(folder):
            return here
        folder = os.path.dirname(folder)


def launch(subcommand, argv, root_hint, on_failure=None):
    private = os.environ.pop("WORKFLOW_PRIVATE_EXECUTABLE", None)
    if private is not None:
        binary = os.path.abspath(private)
    else:
        binary = str((Path(root_hint if root_hint is not None else os.getcwd()).resolve()
                      / "scripts" / "workflow"))
    try:
        mode = os.stat(binary).st_mode
        if not stat.S_ISREG(mode):
            raise OSError(13, "Not a regular file", binary)
        if not os.access(binary, os.X_OK):
            raise PermissionError(13, os.strerror(13), binary)
        os.execv(binary, [sys.argv[0], subcommand] + argv)
    except OSError as exc:
        print(f"{binary}: {exc.strerror or str(exc)}", file=sys.stderr)
        return on_failure(exc) if on_failure is not None else 1
