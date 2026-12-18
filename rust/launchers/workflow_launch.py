"""Inactive, reusable exec launcher for packaged Workflow commands."""
import os
from pathlib import Path
import stat
import sys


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
