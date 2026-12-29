"""Wrappers for `controller.worker` and `controller.anchor` (slice C13). The Rust side is
`rust/crates/workflow-controller/src/parity_ops/worker.rs`.

A case is a list of calls, `[name, arguments]`. The first argument of many is a `/proc` tree: a
list of `[path, kind, data]`, made in order below the working directory and removed after the
call. The kinds are `text`, `hex`, `dir`, `link`, `mode`, `gone` (a directory is removed) and
`own` (a text with `{own}` and `{session}`); `{own}` in a path, a link or an `own` text is the id
of this process, `{session}` that of its session. In a number, the word `own` is this process's
group, and the results show it as that word.

An id over 4194304 names no process: Linux gives out none. That makes `killpg` predictable.
"""
import contextlib
import fcntl
import json
import os
import shutil
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import worker_script
from controller import anchor, worker, worker_stream
from controller.errors import ControllerError


def _add(root, changed, entries):
    own = str(os.getpid())
    for path, kind, data in entries:
        path = root / path.replace("{own}", own)
        path.parent.mkdir(parents=True, exist_ok=True)
        if kind == "text":
            path.write_bytes(data.encode())
        elif kind == "own":
            path.write_bytes(data.replace("{own}", own).replace("{session}", str(os.getsid(0))).encode())
        elif kind == "hex":
            path.write_bytes(bytes.fromhex(data))
        elif kind == "dir":
            path.mkdir()
        elif kind == "gone":
            shutil.rmtree(path)
        elif kind == "link":
            path.symlink_to(data.replace("{own}", own))
        elif kind == "mode":
            path.chmod(int(data, 8))
            changed.append(path)
        else:
            raise ValueError(f"unknown kind {kind}")


@contextlib.contextmanager
def _tree(entries, changed=None):
    """`changed` collects the paths to open again for the removal, those of later `_add`s too."""
    root = Path.cwd() / "tree"
    root.mkdir()
    changed = [] if changed is None else changed
    try:
        _add(root, changed, entries)
        yield root
    finally:
        for path in reversed(changed):
            with contextlib.suppress(FileNotFoundError):  # removed by a later step
                path.chmod(0o700)
        shutil.rmtree(root)


@contextlib.contextmanager
def _worker_proc(entries):
    with _tree(entries) as root, mock.patch.object(worker, "_proc_root", return_value=root):
        yield root


@contextlib.contextmanager
def _anchor_proc(entries):
    """`anchor` names `/proc` in its calls, so those calls are redirected."""
    with _tree(entries) as root:
        def moved(call):
            def redirected(path, *args, **kwargs):
                path = str(path)
                if path == "/proc" or path.startswith("/proc/"):
                    path = str(root) + path[len("/proc"):]
                return call(path, *args, **kwargs)
            return redirected
        with mock.patch.object(anchor, "open", moved(open), create=True), \
                mock.patch.object(os, "listdir", moved(os.listdir)), mock.patch.object(os, "stat", moved(os.stat)):
            yield root


def _number(value):
    return os.getpgrp() if value == "own" else value


def _answer(answer):
    return answer and [answer.answer, answer.basis, answer.members]


def constants():
    out = {"USER_ONLY_COMMANDS": sorted(worker.USER_ONLY_COMMANDS)}
    for name in ("WORKER_LIFECYCLE_NOTE", "OWNERSHIP_VAR", "RECOGNISED_DAEMONS", "CONTEXT_FIELDS",
                 "_QUIESCENCE_CONFIRM_SECONDS", "_NOTIFICATION_CONFIRM_SECONDS"):
        out[name] = getattr(worker, name)
    out["outcomes"] = [worker.SUCCESS, worker.FAILURE, worker.AMBIGUOUS, worker.INTERRUPTED]
    out["verdicts"] = [worker.ACTIVE, worker.INACTIVE, worker.UNVERIFIABLE]
    out["answers"] = [worker.LIVE, worker.NOT_LIVE, worker.POSSIBLY_LIVE]
    out["ANCHOR_POLL_SECONDS"] = anchor.ANCHOR_POLL_SECONDS
    out["ANCHOR_ORPHAN_SECONDS"] = anchor.ANCHOR_ORPHAN_SECONDS
    return out


def worker_argv(claude_bin, permission_mode, model, effort, tools):
    return worker.worker_argv(claude_bin, permission_mode=permission_mode, model=model, effort=effort,
                              disallowed_tools=tools)


def task_line(task):
    return worker.task_line(task).decode()


def quiescence(text):
    stream = worker_stream.WorkerStream()
    stream.feed(text.encode())
    return stream.quiescent(), worker.quiescence_confirm_seconds(stream)


def read_stream(entries, name):
    with _tree(entries) as root:
        try:
            return worker._read_stream(root / name)
        except OSError as error:
            return _raised(error, str(error).replace(str(root), "TREE"))


def parse_stat(text):
    try:
        stat = worker._parse_stat(text)
    except worker._NoAnswer:
        return "no answer"
    return stat.state, stat.pgrp, stat.start_ticks, stat.session, stat.ppid


def machine_id(entries, name):
    """`read_process_context` with the file `name` as `/etc/machine-id`."""
    read = worker._read_trimmed
    with _tree(entries) as root, mock.patch.object(
            worker, "_read_trimmed", lambda path: read(root / name if path == "/etc/machine-id" else path)):
        return worker.read_process_context()["machine_id"]


def identity_alive(entries, pid, start_ticks):
    with _worker_proc(entries):
        return worker.identity_alive(pid, start_ticks)


def proc_form(entries, pid, pgid, start_ticks):
    with _worker_proc(entries):
        return _answer(worker._proc_form(pid, _number(pgid), start_ticks))


def process_test(entries, pid, pgid, start_ticks):
    with _worker_proc(entries):
        return _answer(worker.process_test(pid, _number(pgid), start_ticks))


def assess(entries, recorded, current):
    if recorded.get("pgid") == "own":
        recorded["pgid"] = os.getpgrp()
    with _worker_proc(entries), mock.patch.object(worker, "read_process_context", return_value=current):
        out = worker.assess_worker_liveness(recorded).to_dict()
        if worker.classify_worker_liveness(recorded) != out["verdict"]:
            raise AssertionError("the two verdicts differ")
    if type(out["recorded"]["pgid"]) is int and out["recorded"]["pgid"] == os.getpgrp():
        out["recorded"]["pgid"] = "own"
    return out


def capture(entries, pid):
    pid = os.getpid() if pid == "own" else pid
    with _worker_proc(entries):
        out = worker.capture_worker_process(pid).to_dict()
    context = {name: out[name] for name in worker.CONTEXT_FIELDS}
    pgid = "own" if out["pgid"] == os.getpgrp() else out["pgid"]
    return out["pid"] == pid, pgid, out["start_ticks"], list(out), context == worker.read_process_context()


def cmdline(entries, pid):
    """Both readers, which must agree."""
    with _anchor_proc(entries) as root:
        words = anchor._cmdline(pid)
        if worker._read_cmdline(root, pid) != words:
            raise AssertionError("the two readers differ")
        return words


def worker_gone(entries, pid, start_ticks):
    with _anchor_proc(entries):
        return anchor.worker_gone(pid, start_ticks)


def tagged_process_alive(entries, tag):
    with _anchor_proc(entries):
        return anchor.tagged_process_alive(tag)


@contextlib.contextmanager
def _held(path, hold):
    if not hold:
        yield
        return
    fd = os.open(path, os.O_RDONLY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield
    finally:
        os.close(fd)


def supervisor_attached(entries, name, hold):
    with _tree(entries) as root, _held(root / name, hold):
        return anchor.supervisor_attached(str(root / name))


def orphaned(entries, pid, start_ticks, tag, name, hold):
    with _anchor_proc(entries) as root, _held(root / name, hold):
        return anchor.orphaned(pid, start_ticks, tag, str(root / name))


def anchor_arguments(stdin_fd, pid, start_ticks, tag, supervisor_lock, poll, orphan_seconds):
    """The arguments after the program and what makes it an anchor."""
    return anchor.command(stdin_fd, pid, start_ticks, tag, supervisor_lock, poll=poll,
                          orphan_seconds=orphan_seconds)[4:]


TABLES = ("_ADOPTED", "_FOREIGN_BORN", "_LAUNCH_CHILDREN", "_LAUNCH_OWNERS", "_REAP_EXCLUDED")


@contextlib.contextmanager
def _noted_waits():
    """Empty reaping tables, and a `waitpid` that only notes the ids."""
    waits = SimpleNamespace(asked=set(), ended=set(), lost=set())

    def waitpid(pid, options):
        waits.asked.add(pid)
        if options != os.WNOHANG:
            raise AssertionError("a wait that blocks")
        if pid in waits.lost:
            raise ChildProcessError
        return (pid, 0) if pid in waits.ended else (0, 0)

    with contextlib.ExitStack() as stack:
        for name in TABLES:
            stack.enter_context(mock.patch.dict(getattr(worker, name), clear=True))
        stack.enter_context(mock.patch.object(worker, "_last_full_scan", None))
        stack.enter_context(mock.patch.object(os, "waitpid", waitpid))
        yield waits


def _pairs(items):
    return [[pid, items[pid]] for pid in sorted(items)]


def reaping(entries, steps):
    """The reaping state after each step. A wait asks nobody and no process is reaped."""
    changed, launches, results = [], {}, []

    def step(name, *rest):
        if name == "tree":
            _add(root, changed, *rest)
        elif name in ("ended", "lost"):
            setattr(waits, name, set(*rest))
        elif name == "plant":
            adopted, foreign = rest
            worker._ADOPTED.update(adopted)
            worker._FOREIGN_BORN.update(foreign)
        elif name == "sweep":
            exclude, baseline, force = rest
            worker._collect_children(dict(exclude), set(baseline), force_full=force)
        elif name == "reap":
            worker.reap_adopted_children()
        elif name == "killed":
            baseline, pgid, others = rest
            worker._reap_killed_children(set(baseline), pgid, others)
        elif name == "own_children":
            return sorted(worker._own_children())
        elif name == "direct_children":
            children = worker._direct_children(*rest)
            return children if children is None else sorted(children)
        elif name == "launch":
            key, baseline = rest
            launches[key] = worker._LaunchExclusions()
            launches[key].baseline = baseline if baseline is None else set(baseline)
        elif name == "add":
            key, pid, start_ticks = rest
            launches[key].add(pid, start_ticks)
        elif name == "collect":
            launches[rest[0]].collect()
        elif name == "final":
            launches.pop(rest[0]).final_sweep()
        elif name == "excluding":
            pid, inner = rest
            with worker.exclude_from_reaping(lambda: SimpleNamespace(pid=pid)):
                run(inner)
        else:
            raise AssertionError(f"unknown step {name}")
        return None

    def run(steps):
        for item in steps:
            answer, idle_reaper = step(*item), worker._idle_reaper is not None
            worker._stop_idle_reaper(10)
            asked, waits.asked = sorted(waits.asked), set()
            results.append({
                "answer": answer, "adopted": _pairs(worker._ADOPTED), "foreign_born": _pairs(worker._FOREIGN_BORN),
                "launch_children": _pairs(worker._LAUNCH_CHILDREN), "excluded": _pairs(worker._REAP_EXCLUDED),
                "waited": asked, "idle_reaper": idle_reaper,
            })

    with _tree(entries, changed) as root, mock.patch.object(worker, "_proc_root", return_value=root), \
            _noted_waits() as waits:
        run(steps)
    return results


def ownership(settings, steps):
    """Scans of one ownership over a tree that changes, and whom `end_outside_group` kills."""
    process = worker.WorkerProcess(pid=settings["pid"], pgid=settings["pgid"], start_ticks=settings["start_ticks"],
                                   boot_id=None, pid_namespace=None, hostname=None, machine_id=None)
    if settings.get("recorded") is None:
        owned = worker._Ownership(tag=settings["tag"], worker_process=process, anchor_pid=settings["anchor"],
                                  baseline=set(settings["baseline"]), adopting=settings["adopting"])
    else:
        owned = worker._recorded_ownership(tag=settings["tag"], worker_process=process, anchor_pid=settings["anchor"],
                                           owned_processes=settings["recorded"], seen_count=settings["seen_count"])
    changed, results = [], []
    # The tree numbers this process's namespace, as the port takes a scripted one: Python reads it from `self`.
    with _tree([["self", "link", "{own}"]], changed) as root, mock.patch.object(worker, "_proc_root", return_value=root), _noted_waits():
        for name, entries in steps:
            _add(root, changed, entries)
            if name == "kill":
                with mock.patch.object(os, "kill") as kill:
                    owned.end_outside_group()
                results.append([call.args[0] for call in kill.call_args_list])
                continue
            owned.scan()
            results.append({
                "entries": owned.entries(), "excluded": owned.excluded_entries(), "sample": owned.sample,
                "seen_count": owned.seen_count, "outside_group": owned.outside_group,
                "verifiable": owned.verifiable, "adopted": _pairs(worker._ADOPTED),
            })
            results[-1] = json.loads(json.dumps(results[-1]))  # later scans change the entries
    return results


def end_recorded_process(entries, identity, errno):
    """Whether it is gone at once, and the ids that got a signal, which ends nothing."""
    error = None if errno is None else OSError(errno, os.strerror(errno))
    with _worker_proc(entries), mock.patch.object(os, "kill", side_effect=error) as kill:
        gone = worker.end_recorded_process(identity, settle_seconds=0.0)
    return gone, [call.args[0] for call in kill.call_args_list]


def kill_drained_group(pgids):
    with mock.patch.object(os, "killpg") as killpg:
        for pgid in pgids:
            worker._kill_drained_group(_number(pgid))
    return [call.args[0] for call in killpg.call_args_list]


def carries_tag(entries, pid, tag):
    with _tree(entries) as root:
        return worker._carries_tag(root, pid, tag)


def catches_sigusr1(entries, pid):
    with _worker_proc(entries):
        return worker._catches_sigusr1(pid)


def _scripted(function):
    return lambda *arguments: function(*arguments, _tree, _noted_waits, _add)


def _raised(error, message):
    out = {"exception": type(error).__name__, "message": message}
    if isinstance(error, ControllerError):
        out["evidence"] = error.evidence
    return out


def batch(calls):
    functions = {
        "task_tokens": worker._task_tokens, "assert_not_user_only": worker._assert_not_user_only,
        "extract_fields": worker._extract_fields, "daemon_pattern": anchor.daemon_pattern,
        **{f.__name__: f for f in (constants, worker_argv, task_line, quiescence, read_stream, parse_stat,
                                   machine_id, identity_alive, proc_form, process_test, assess, capture, cmdline,
                                   worker_gone, tagged_process_alive, supervisor_attached, orphaned,
                                   anchor_arguments, reaping, ownership, end_recorded_process,
                                   kill_drained_group, carries_tag, catches_sigusr1, worker_script.replay,
                                   worker_script.supervision_constants)},
        **{f.__name__: _scripted(f) for f in (worker_script.supervise, worker_script.reattach,
                                              worker_script.scan_recorded)},
    }
    results = []
    for name, arguments in calls:
        try:
            results.append(functions[name](*arguments))
        except Exception as error:
            results.append(_raised(error, str(error)))
    return results
