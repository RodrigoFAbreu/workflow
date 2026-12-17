"""Inactive protocol launcher, to be packaged alongside the Python module."""
import argparse
import json
import os
from pathlib import Path
import stat
import sys


class _Parser(argparse.ArgumentParser):
    def __init__(self, *args, **kwargs):
        kwargs.setdefault("add_help", False)
        super().__init__(*args, **kwargs)

    def error(self, message):
        raise ValueError(message)


def _root(argv):
    parser = _Parser()
    parser.add_argument("--repo-root", type=Path, default=None)
    parser.add_argument("--protocol-major", type=int, default=None)
    sub = parser.add_subparsers(dest="operation", required=True, parser_class=_Parser)
    for name in ("describe", "verify"):
        sub.add_parser(name)
    p = sub.add_parser("resolve-artifact")
    p.add_argument("--work-item", required=True)
    p.add_argument("--kind", required=True)
    p = sub.add_parser("next-action")
    p.add_argument("--work-item", default=None)
    p.add_argument("--expect-state-identity", default=None)
    p = sub.add_parser("reconcile")
    p.add_argument("--decision", required=True)
    p.add_argument("--work-item", default=None)
    p = sub.add_parser("record-external-result")
    p.add_argument("--work-item", required=True)
    p.add_argument("--kind", required=True)
    p.add_argument("--input", required=True)
    p.add_argument("--run-ref", default=None)
    try:
        return parser.parse_args(argv).repo_root
    except ValueError:
        return None


def binary_path(argv):
    private = os.environ.pop("WORKFLOW_PRIVATE_EXECUTABLE", None)
    if private is not None:
        return os.path.abspath(private)
    root = _root(argv)
    return str((Path(root if root is not None else os.getcwd()).resolve() / "scripts" / "workflow"))


def launch_protocol(release, argv=None):
    argv = sys.argv[1:] if argv is None else argv
    binary = binary_path(argv)
    try:
        mode = os.stat(binary).st_mode
        if not stat.S_ISREG(mode):
            raise OSError(13, "Not a regular file", binary)
        if not os.access(binary, os.X_OK):
            raise PermissionError(13, os.strerror(13), binary)
        os.execv(binary, [sys.argv[0], "protocol"] + argv)
    except OSError as exc:
        message = f"{type(exc).__name__}: {exc}"
        print(f"{binary}: {exc.strerror or str(exc)}", file=sys.stderr)
        operations = ("describe", "verify", "resolve-artifact", "next-action", "reconcile", "record-external-result")
        operation = next((token for token in argv if token in operations), None)
        body = {"protocol": {"name": "workflow-orchestration", "version": "1.5"},
                "workflow_release": release, "operation": operation, "ok": False,
                "error": {"code": "internal_error", "message": message, "retryable": False, "native": None}}
        print(json.dumps(body, sort_keys=True, ensure_ascii=False))
        return 1
