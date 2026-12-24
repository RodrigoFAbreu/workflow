"""Wrappers for `controller.runtime` and `controller.lock` (slice C2). The Rust side is
`rust/crates/workflow-controller/src/parity_ops/runtime.rs`.

A wrapper turns text into a `Path` or bytes and calls one function. For a function that touches
files the result is `[result, modes]`, because the harness records only the executable bit. Both
sides fix the random part of a temporary name, so that an error text naming it can be compared.
"""
import fcntl
import os
import secrets
from pathlib import Path

TOKEN = "0123456789abcdef"


def _modes():
    """The mode of everything below the working directory, but for links and `.git`. The group and
    world write bits depend on the umask and on the checkout, so they are left out."""
    out = {}

    def walk(directory):
        for name in sorted(os.listdir(directory)):
            path = os.path.join(directory, name)
            if os.path.islink(path) or name == ".git":
                continue
            out[path[2:]] = "0o%o" % (os.lstat(path).st_mode & 0o7755)
            if os.path.isdir(path):
                walk(path)
    walk(".")
    return out


def _runtime():
    from controller import runtime

    secrets.token_hex = lambda size: TOKEN
    return runtime


def _tree(result):
    return [str(result) if isinstance(result, Path) else result, _modes()]


def append_jsonl(root, rel, obj):
    return _tree(_runtime().append_jsonl(Path(root), rel, obj))


def assert_contained(root, path):
    return _tree(_runtime().assert_contained(Path(root), Path(path)))


def best_effort(root, rel, obj):
    runtime = _runtime()
    return _tree([runtime.append_jsonl_best_effort(Path(root), rel, obj),
                  runtime.write_json_best_effort(Path(root), rel, obj)])


def copy_tree(root, src, rel, skipped):
    asked = []

    def skip(entry, is_dir):
        asked.append("%s %s" % (entry, is_dir))
        return entry in skipped
    return _tree([str(_runtime().copy_tree(Path(root), Path(src), rel, skip=skip)), asked])


def create_json(root, rel, obj):
    return _tree(_runtime().create_json(Path(root), rel, obj))


def create_log_file(root, rel):
    return _tree(_runtime().create_log_file(Path(root), rel))


def ensure_runtime_root(root):
    return _tree(_runtime().ensure_runtime_root(Path(root), ladder_row=4))


def fill_log_file(root, rel, data):
    return _tree(_runtime().fill_log_file(Path(root), rel, data.encode()))


def _state(lock_file):
    """Whether another descriptor of the lock file can take the lock."""
    fd = os.open(lock_file, os.O_RDONLY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return "free"
    except BlockingIOError:
        return "held"
    finally:
        os.close(fd)


def held(which, path, lock_file):
    """`[yielded path, state inside, state after]` of one of the three context managers."""
    runtime = _runtime()
    manager = {"usage": runtime.usage_lock, "builds": runtime.builds_lock, "settings": runtime.settings_lock}[which]
    with manager(Path(path)) as yielded:
        inside = _state(lock_file)
    return _tree([str(yielded), inside, _state(lock_file)])


def make_executable(root, rel):
    return _tree(_runtime().make_executable(Path(root), rel))


def open_lock_file(root, rel):
    os.close(_runtime().open_lock_file(Path(root), rel))
    return _tree(None)


def read_json(path):
    return _runtime().read_json(Path(path))


def read_owned_file(path):
    return _runtime().read_owned_file(Path(path))


def read_settings_bytes(path):
    return _runtime().read_settings_bytes(path)


def remove_file(root, rel):
    return _tree(_runtime().remove_file(Path(root), rel))


def remove_tree(root, rel, keep=()):
    return _tree(_runtime().remove_tree(Path(root), rel, keep=tuple(keep)))


def rename_exclusive(root, src, dst):
    return _tree(_runtime().rename_exclusive(Path(root), src, dst))


def replace_external_file(target, data, mode):
    return _tree(_runtime().replace_external_file(Path(target), data.encode(), mode=int(mode, 8)))


def resolve_runtime_root(runtime_dir, origin, kind, env):
    root, row = _runtime().resolve_runtime_root(
        runtime_dir=runtime_dir, origin_source_root=Path(origin), runtime_kind=kind, env=env)
    return [str(root), row]


def restrict_to_owner(root, rel):
    return _tree(_runtime().restrict_to_owner(Path(root), rel))


def settings_target(path):
    return str(_runtime().settings_target(path))


def write_bytes(root, rel, data):
    return _tree(_runtime().write_bytes(Path(root), rel, data.encode()))


def write_carried_file(root, rel, data, mode):
    return _tree(_runtime().write_carried_file(Path(root), rel, data.encode(), mode=int(mode, 8)))


def write_json(root, rel, obj):
    return _tree(_runtime().write_json(Path(root), rel, obj))


def write_private_bytes(root, rel, data):
    return _tree(_runtime().write_private_bytes(Path(root), rel, data.encode()))


def write_private_json_nofollow(root, rel, obj):
    return _tree(_runtime().write_private_json_nofollow(Path(root), rel, obj))


def write_settings_atomically(path, obj):
    return _tree(_runtime().write_settings_atomically(path, obj))


def lock_resolve_git_dir(target_root):
    from controller import lock

    return str(lock.resolve_git_dir(target_root))


def lock_acquire(target_root):
    from controller import lock

    taken = lock.acquire_lifecycle_lock(target_root)
    is_open = taken.fd is not None
    taken.release()
    taken.release()
    return [str(taken.path), is_open, taken.fd is not None]


def lock_acquire_twice(target_root):
    from controller import lock

    with lock.acquire_lifecycle_lock(target_root):
        return str(lock.acquire_lifecycle_lock(target_root).path)


def _expected_free(lock):
    return lock.FREE if lock.read_pid_namespace() == lock.INIT_PID_NAMESPACE else lock.UNKNOWN


def lock_probe(target_root):
    """Whether the probe answers `[free, held by this process, free]` before, while and after this
    process holds the lock; "free" is what the pid namespace allows."""
    from controller import lock

    def free():
        return lock.lifecycle_lock_holders(target_root) == () and (
            lock.probe_lifecycle_lock(target_root) == _expected_free(lock))
    before = free()
    with lock.acquire_lifecycle_lock(target_root):
        during = lock.probe_lifecycle_lock(target_root) == lock.HELD and (
            lock.lifecycle_lock_holders(target_root) == (os.getpid(),))
    return [before, during, free()]


def lock_probe_file(path):
    from controller import lock

    runtime = _runtime()
    before = lock.probe_file_lock(path) == (_expected_free(lock), ())
    fd = runtime.open_lock_file(Path("."), path)
    fcntl.flock(fd, fcntl.LOCK_EX)
    during = lock.probe_file_lock(path) == (lock.HELD, (os.getpid(),))
    os.close(fd)
    return [before, during, lock.probe_file_lock(path) == (_expected_free(lock), ())]


def lock_probe_patched(directory, views):
    """The probe's `[answer, pids]` for each view of `/proc`: a dict with the texts `fdinfo`,
    `mountinfo` and `locks` (one that is missing cannot be read) and the pid `namespace`."""
    from controller import lock

    answers = []
    for view in views:
        def read(rel_path):
            name = {"self/mountinfo": "mountinfo", "locks": "locks"}.get(rel_path, "fdinfo")
            if name not in view:
                raise PermissionError(13, "Permission denied")
            return view[name]
        lock._read_proc_text = read
        lock.read_pid_namespace = lambda: view.get("namespace")
        answers.append(lock._probe_open_path(Path(directory), directory=True))
    return answers
