"""Read-only retention report and its injected Git, forge and clock inputs."""
import contextlib as _contextlib
import datetime as _datetime
import hashlib as _hashlib
import io as _io
import json as _json
import os as _os
import pwd as _pwd
import socket as _socket
import subprocess as _subprocess
from pathlib import Path as _Path
from types import SimpleNamespace as _Namespace
from unittest.mock import patch as _patch

import workflow_retention as _rt

_EPOCH = _datetime.datetime(1970, 1, 1, tzinfo=_datetime.timezone.utc)


def _moment(now):
    return _EPOCH + _datetime.timedelta(microseconds=now)


def _bytes(text):
    return text.encode("latin-1")


def _git_run(settings, argv, **kwargs):
    key = "origin" if argv == ["git", "remote", "get-url", "origin"] else "tracked"
    if key == "tracked":
        assert argv == ["git", "ls-files", "-z", "--", ".ai-review"], argv
    assert isinstance(kwargs["cwd"], _Path) and kwargs["capture_output"]
    assert bool(kwargs.get("text")) == (key == "origin")
    if settings.get("real_git"):
        return _subprocess.run(argv, **kwargs)
    answer = settings.get(key, {})
    if "errno" in answer:
        errno = answer["errno"]
        raise OSError(errno, _os.strerror(errno), "git")
    stdout = answer.get("stdout", "https://github.com/owner/project.git\n" if key == "origin" else "")
    stderr = answer.get("stderr", "")
    if key == "tracked":
        stdout, stderr = _bytes(stdout), _bytes(stderr)
    return _Namespace(returncode=answer.get("status", 0), stdout=stdout, stderr=stderr)


def _runner(settings):
    def run(argv, timeout):
        assert argv[0] == "/fixture/gh" and timeout == 30
        if argv[1:3] == ["repo", "view"]:
            return '{"isInOrganization":false}'
        assert argv[1:3] == ["pr", "list"] and "--search" in argv, argv
        commit = argv[argv.index("--search") + 1]
        answer = settings.get("pulls", {}).get(commit, [])
        if isinstance(answer, dict):
            if "error" in answer:
                error = answer["error"]
                raise getattr(_rt.workflow_forge, error, RuntimeError)("fixture refusal")
            return answer["raw"]
        return _json.dumps(answer)
    return run


def _resolve(_root):
    return {"path": "/fixture/gh", "sha256": _hashlib.sha256(b"fixture").hexdigest()}


@_contextlib.contextmanager
def _fixture(settings, setup, platform, borrowed=None):
    with _contextlib.ExitStack() as stack:
        for step in setup:
            if "git" in step:
                _subprocess.run(["git", *step["git"]], check=True, capture_output=True)
            elif "mkdir" in step:
                _Path(step["mkdir"]).mkdir(parents=True, exist_ok=True)
            elif "symlink" in step:
                _os.symlink(step["to"], step["symlink"])
            elif "fifo" in step:
                _os.mkfifo(step["fifo"])
                stack.callback(_os.unlink, step["fifo"])
            elif "socket" in step:
                try:
                    sock = stack.enter_context(_socket.socket(_socket.AF_UNIX))
                    sock.bind(step["socket"])
                except PermissionError:
                    # Some sandboxes forbid AF_UNIX sockets.
                    pass
                else:
                    stack.callback(_os.unlink, step["socket"])
            elif "sparse" in step:
                with open(step["sparse"], "xb") as file:
                    file.truncate(step["size"])
                stack.callback(_os.unlink, step["sparse"])
            elif "link_bytes" in step:
                path = _bytes(step["link_bytes"])
                _os.link(step["from"], path)
                stack.callback(_os.unlink, path)
            elif "mtime" in step:
                _os.utime(step["mtime"], ns=(0, step["us"] * 1000))
            else:
                raise ValueError(f"unknown setup step {step}")
        mock_subprocess = _Namespace(run=lambda argv, **kwargs: _git_run(settings, argv, **kwargs))
        stack.enter_context(_patch.object(_rt, "subprocess", mock_subprocess))
        stack.enter_context(_patch.object(_rt.workflow_forge, "subprocess", mock_subprocess))
        if settings.get("sorted_walk"):
            scandir = _os.scandir
            class SortedScan:
                def __init__(self, path):
                    with scandir(path) as entries:
                        self.entries = iter(sorted(entries, key=lambda entry: entry.name))
                def __iter__(self):
                    return self
                def __next__(self):
                    return next(self.entries)
                def __enter__(self):
                    return self
                def __exit__(self, *args):
                    return False
            stack.enter_context(_patch.object(_os, "scandir", SortedScan))
        if not platform:
            stack.enter_context(_patch.object(_rt.os, "supports_dir_fd", set()))
        if "home" in settings:
            stack.enter_context(_patch.dict(_os.environ, {"HOME": settings["home"]}))
        if "nss_home" in settings:
            user, home = settings["nss_home"]
            lookup = _pwd.getpwnam

            def getpwnam(name):
                return _Namespace(pw_dir=home) if name == user else lookup(name)

            stack.enter_context(_patch.object(_pwd, "getpwnam", getpwnam))
        run, resolve = _runner(settings), _resolve
        if borrowed is None:
            yield run, resolve, None
        else:
            fd = _os.open(borrowed, _os.O_RDONLY | _os.O_NOFOLLOW | _os.O_DIRECTORY)
            stack.callback(_os.close, fd)
            yield run, resolve, fd
            _os.fstat(fd)


def rt1_report(repo, archive, *, now, ttl=30, settings=None, setup=(), platform=True, borrowed=None):
    with _fixture(settings or {}, setup, platform, borrowed) as (run, resolve, fd):
        return _rt.build_report(repo, archive_root=archive, now=_moment(now), ttl_days=ttl, run=run,
                                resolve=resolve, review_root_fd=fd)


def rt1_main(argv, *, now, settings=None, setup=(), platform=True, columns=None,
             default_repo=False, default_clock=False):
    with _fixture(settings or {}, setup, platform) as (run, resolve, _):
        stdout, stderr = _io.StringIO(), _io.StringIO()
        with _contextlib.ExitStack() as stack:
            stack.enter_context(_contextlib.redirect_stdout(stdout))
            stack.enter_context(_contextlib.redirect_stderr(stderr))
            if columns is not None:
                stack.enter_context(_patch.dict(_os.environ, {"COLUMNS": columns}))
            if default_repo:
                stack.enter_context(_patch.object(_rt, "__file__", "fixture-commands/rt1-launcher.py"))
            moment = _moment(now)
            if default_clock:
                class PinnedDateTime(_datetime.datetime):
                    @classmethod
                    def now(cls, tz=None):
                        return moment.astimezone(tz)
                stack.enter_context(_patch.object(_rt, "datetime", _Namespace(
                    datetime=PinnedDateTime, timezone=_datetime.timezone)))
            try:
                status = _rt.main(argv, now=None if default_clock else moment, run=run, resolve=resolve)
            except SystemExit as error:
                status = error.code
        return {"stdout": stdout.getvalue(), "stderr": stderr.getvalue(), "status": status}


def rt1_anchor(item):
    return _rt._anchor(item)


def rt1_load(repo):
    return _rt._load_state(_Path(repo))


def rt1_tracked(repo, *, settings=None):
    with _fixture(settings or {}, (), True):
        return _rt._tracked_counts(_Path(repo))


def rt1_query(repo, commit, *, settings=None):
    with _fixture(settings or {}, (), True) as (run, resolve, _):
        return _rt._query(_Path(repo), commit, run, resolve)


def rt1_archive(path, *, now, ttl=30, setup=(), timestamp=None):
    with _fixture({}, setup, True):
        errors = {}
        if timestamp is not None:
            original = _os.lstat
            def lstat(target):
                info = original(target)
                return _Namespace(st_mode=info.st_mode, st_size=info.st_size, st_mtime=timestamp)
            with _patch.object(_rt.os, "lstat", lstat):
                fact = _rt._archive_fact(_Path(path), _moment(now), ttl, errors)
        else:
            fact = _rt._archive_fact(_Path(path), _moment(now), ttl, errors)
        return {"fact": fact, "errors": errors}


def rt1_iso(now, offset):
    zone = _datetime.timezone(_datetime.timedelta(minutes=offset))
    return _rt._iso(_moment(now).astimezone(zone))


def rt1_sizes(sizes):
    return [_rt._size(size) for size in sizes]


def rt1_text(report):
    return _rt.render_text(report)
