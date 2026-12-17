"""Argument, temporary-file and generator adapters for frozen backlog IO."""
import base64 as _base64
import errno as _errno
import os as _os
from pathlib import Path as _Path
import subprocess as _subprocess
from unittest.mock import patch as _patch

import workflow_backlog as _bk


def _snapshot_obj(value):
    return None if value is None else [list(value.data), value.mode]


def _snapshot_from(value):
    return None if value is None else _bk._Snapshot(bytes(value[0]), value[1])


def bk2_load_declaration(root="."):
    return _bk.load_declaration(root)


def bk2_check_declaration_conflict(root, item):
    declaration = _bk.load_declaration(root)
    return _bk.check_declaration_conflict(root, declaration, item)


def bk2_read_backlog(root="."):
    raw, data, lines = _bk._read_backlog(root, _bk.load_declaration(root))
    return [list(raw), data, lines]


def bk2_bytes(op, raw):
    raw = _base64.b64decode(raw["b64"])
    if op == "sha":
        return _bk._sha(raw)
    if op == "split":
        return [list(line) for line in _bk._split_lines(raw)]
    generator, stamped, lines = _bk._marker_lines(raw)
    return [generator, stamped, [list(line) for line in lines]]


def bk2_file(op, path, *, raw=None, mode=None, saved=None, inject=False):
    path = _Path(path)
    data = None if raw is None else _base64.b64decode(raw["b64"])
    if op == "publish-mode":
        return _bk._publish_mode(path)
    if op == "snapshot":
        return _snapshot_obj(_bk._snapshot(path, str(path)))
    if op == "file-snapshot":
        return _snapshot_obj(_bk._file_snapshot(path, data))
    if op == "clear":
        return _bk._clear(path)

    serial = 0

    def make_file(*, dir, prefix):
        nonlocal serial
        serial += 1
        tmp = _Path(dir).absolute() / f"{prefix}{serial:08}"
        fd = _os.open(tmp, _os.O_CREAT | _os.O_EXCL | _os.O_RDWR, 0o600)
        if inject == "unlink-temp":
            tmp.unlink()
        elif inject == "readonly-fd":
            _os.close(fd)
            fd = _os.open(tmp, _os.O_RDONLY)
        elif inject:
            path.mkdir()
        return fd, str(tmp)

    with _patch.object(_bk.tempfile, "mkstemp", make_file):
        if op == "write":
            try:
                _bk._write_atomic(path, data, mode)
            except OSError as exc:
                if not inject:
                    raise
                # mkstemp always names an absolute source, even with relative roots.
                return {"class": type(exc).__name__, "message": str(exc).replace(str(_Path.cwd()), "<CWD>")}
        else:
            _bk._restore(path, _snapshot_from(saved))
    return _snapshot_obj(_bk._snapshot(path, str(path)))


def bk2_run_declared_generator(root, *, timeout=False, parent_spawn_error=False, child_spawn_error=False):
    declaration = _bk.load_declaration(root)
    raw, _, _ = _bk._read_backlog(root, declaration)
    if timeout or parent_spawn_error or child_spawn_error:
        def run(argv, *, cwd, env, shell, capture_output, timeout):
            assert not shell and capture_output and timeout == 120
            assert env["WORKFLOW_BACKLOG_SHA256"] == _bk._sha(raw)
            if child_spawn_error:
                raise OSError(_errno.EMFILE, _os.strerror(_errno.EMFILE), argv[0])
            if parent_spawn_error:
                raise OSError(_errno.EMFILE, _os.strerror(_errno.EMFILE))
            raise _subprocess.TimeoutExpired(argv, timeout)
        with _patch.object(_bk.subprocess, "run", run):
            return _bk._run_declared_generator(root, declaration, raw)
    return _bk._run_declared_generator(root, declaration, raw)
