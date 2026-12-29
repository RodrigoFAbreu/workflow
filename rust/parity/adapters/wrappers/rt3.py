"""RT3 command fixtures and narrowly scoped Python syscall fault probes."""
import contextlib as _contextlib
import fcntl as _fcntl
import io as _io
import os as _os
from pathlib import Path as _Path
import stat as _stat
import subprocess as _subprocess
import sys as _sys
import traceback as _traceback
from types import SimpleNamespace as _Namespace
from unittest.mock import patch as _patch

import workflow_retention as _rt

from wrappers.rt1 import _fixture, _git_run, _moment


def _action(step):
    if "mkdir" in step:
        _Path(step["mkdir"]).mkdir(parents=True, exist_ok=True)
    elif "mtime" in step:
        _os.utime(step["mtime"], ns=(0, step["us"] * 1000))
    elif "symlink" in step:
        _os.symlink(step["to"], step["symlink"])
    elif "link" in step:
        _os.link(step["from"], step["link"])
    elif "rename" in step:
        _os.rename(step["from"], step["rename"])
    elif "write" in step:
        _Path(step["write"]).write_text(step["text"], encoding="utf-8")
    elif "chmod" in step:
        _os.chmod(step["chmod"], step["mode"])
    elif "unlink" in step:
        _os.unlink(step["unlink"])
    else:
        raise AssertionError(step)


def _git(settings, argv, **kwargs):
    if argv[:4] == ["git", "ls-files", "-z", "--"] and argv[4] != ".ai-review":
        return _git_run({"tracked": settings.get("item_tracked", {})}, [*argv[:4], ".ai-review"], **kwargs)
    return _git_run(settings, argv, **kwargs)


def _point(call, args, frame):
    caller = frame.f_code.co_name
    local = frame.f_locals
    if caller == "_fsync":
        what, code = local["what"], local["code"]
        parent = frame.f_back.f_code.co_name
        if parent == "_apply":
            if what.startswith("the directory "):
                return "chain.sync_dir"
            if what == "its parent directory":
                return "chain.sync_parent"
            if what.endswith(".partial"):
                return "partial.sync"
            if what == "index.jsonl":
                return "index.sync"
            return "index.sync_dir" if code == "index_failed" else "archive.sync"
        if parent == "_restore":
            return "restore.sync_review" if what == ".ai-review" else "restore.sync_removing"
        if parent == "_flow":
            if code == "remove_failed":
                return "remove.sync_deleted"
            if what == ".ai-review":
                return "remove.sync_review"
            if local["where"].startswith("the rename is done"):
                return "remove.sync_removing"
            return "removing.sync" if what == ".removing" else "removing.sync_parent"
    if caller == "_apply":
        if call == "open" and args[0].endswith(".partial"):
            return "partial.open"
        if call == "link":
            return "archive.link"
        if call == "unlink":
            return "partial.unlink"
        if call == "fstat" and local["state"]["index_fd"] == args[0]:
            return "index.stat"
        if call == "write":
            return "index.write"
        if call == "flock" and args[1] == _fcntl.LOCK_UN:
            return "archive.unlock"
    if caller == "_open_index" and local["write"] and call == "open":
        return "index.open"
    if caller == "_index_ids" and frame.f_back.f_code.co_name == "_apply" and call == "pread":
        return "index.read"
    if caller == "_walk_chain" and call == "mkdir":
        return "chain.mkdir"
    if caller == "_prune_delete" and call in ("unlink", "fsync"):
        return "prune.unlink" if call == "unlink" else "prune.sync"
    if call == "_rename":
        return "restore.rename" if caller == "_restore" else "remove.rename"
    if call == "_same_device":
        return "remove.device"
    if call == "_select_removal" and caller == "_flow":
        return "remove.reselect"
    if call == "stat" and caller == "_lstat_raw":
        checked = frame.f_back
        if checked.f_code.co_name == "_lstat_at":
            flow = checked.f_back
            if flow.f_code.co_name == "_flow":
                return "remove.examine" if "resume" in flow.f_locals else "remove.before_move"
        if checked.f_code.co_name == "_prune_select":
            return "prune.preview"
        if checked.f_code.co_name == "_unchanged":
            return "prune.lstat"
    if call == "_scan" and caller == "_apply":
        return "archive.rescan"
    if call == "_scan" and caller == "_flow":
        return "remove.rescan"
    if call == "_remove_tree":
        return "remove.delete"
    if call == "_check_unchanged" and caller == "_prune_delete":
        return "prune.check"
    if call == "_removing_ids" and caller == "prune_archives":
        return "prune.recheck"
    return None


def _fault(stack, settings):
    seen = [0]
    def instrument(name, original):
        def call(*args, **kwargs):
            if _point(name, args, _sys._getframe(1)) == settings["point"]:
                seen[0] += 1
                if seen[0] == settings.get("at", 1):
                    for step in settings.get("actions", ()):
                        _action(step)
                    if "errno" in settings:
                        errno = settings["errno"]
                        if name == "write":
                            original(args[0], args[1][:1])
                        if name == "_same_device":
                            return False
                        raise OSError(errno, _os.strerror(errno))
            return original(*args, **kwargs)
        return call

    for module, names in [
        (_rt.os, "mkdir open link unlink stat fstat write fsync pread"),
        (_rt.fcntl, "flock"),
        (_rt, "_rename _same_device _select_removal _scan _remove_tree _check_unchanged _removing_ids"),
    ]:
        for name in names.split():
            stack.enter_context(_patch.object(module, name, instrument(name, getattr(module, name))))
    return seen


def rt3_main(spec):
    for step in spec.get("setup", ()):
        _action(step)
    settings = spec.get("settings", {})
    with _fixture(settings, (), spec.get("platform", True)) as (run, resolve, _):
        stdout, stderr = _io.StringIO(), _io.StringIO()
        with _contextlib.ExitStack() as stack:
            if "fifo" in spec:
                fifo = spec["fifo"]
                _os.mkfifo(fifo)
            if "lock" in spec:
                fd = _os.open(spec["lock"], _os.O_DIRECTORY)
                stack.callback(_os.close, fd)
                _fcntl.flock(fd, _fcntl.LOCK_EX)
            programs = _Namespace(run=lambda argv, **kwargs: _git(settings, argv, **kwargs),
                                  Popen=_subprocess.Popen, PIPE=_subprocess.PIPE)
            for module in (_rt, _rt.workflow_forge):
                stack.enter_context(_patch.object(module, "subprocess", programs))
            if "path" in spec:
                stack.enter_context(_patch.dict(_os.environ, {"PATH": spec["path"]}))
            if "home" in spec:
                stack.enter_context(_patch.dict(_os.environ, {"HOME": _os.path.abspath(spec["home"])}))
            stack.enter_context(_contextlib.redirect_stdout(stdout))
            stack.enter_context(_contextlib.redirect_stderr(stderr))
            if "columns" in spec:
                stack.enter_context(_patch.dict(_os.environ, {"COLUMNS": spec["columns"]}))
            stack.enter_context(_patch.object(_rt, "__file__", "fixture-commands/rt3-launcher.py"))
            seen = _fault(stack, fault) if (fault := spec.get("fault")) else None
            try:
                status = _rt.main(spec["argv"], now=_moment(spec["now"]), run=run, resolve=resolve, zstd=spec.get("zstd"))
            except SystemExit as error:
                status = error.code
            except Exception as error:
                _sys.stderr.write("Traceback (most recent call last):\n" + _traceback.format_exception_only(error)[-1])
                status = 1
            if fault:
                assert seen[0] >= fault.get("at", 1), (fault, stdout.getvalue(), stderr.getvalue())
            if "fifo" in spec:
                # The tree snapshot reads regular files and cannot open a FIFO.
                assert _stat.S_ISFIFO(_os.lstat(fifo).st_mode), fifo
                _os.unlink(fifo)
        cwd = _os.getcwd()
        return {"stdout": stdout.getvalue().replace(cwd, "<CWD>"),
                "stderr": stderr.getvalue().replace(cwd, "<CWD>"), "status": status}
