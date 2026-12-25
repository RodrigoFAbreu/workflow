#!/usr/bin/env python3
"""The world of an m5-* case: the world of `m6_world.py`, with release folders and target states.

    m5_world.py SHIM    the Rust side: stdin is the request; its kwargs.world is built here

More steps:

    ["release", FOLDER, VERSION, CHANGES]  an unpacked release of `generate.py`, or one that is a copy of
                                           another (CHANGES["like"]); CHANGES may have "manifest" (a list of
                                           [KEYS, VALUE] assignments), "files" and "templates" (target path to
                                           text or null, listed in the manifest)
    ["target", FOLDER, STATE]              a state of `targets/`, with a `.git` that Git accepts
    ["record", FOLDER, ASSIGNMENTS]        changes the record of a target: a list of [KEYS, VALUE]
    ["fifo", PATH] and ["move", FROM, TO]
    ["limit", BYTES]                       the calls can make no file longer than this
    ["umask", MODE]                        the umask of the calls
    ["trees", FOLDER...]                   what TREE shows; `t` when there is no such step

After the calls TREE lists those folders with modes, link targets and digests, and gives the record and the
two shared files in full. Git's own data is left out, but for a file that a step or a call added.
"""
import contextlib
import copy
import hashlib
import json
import os
import resource
import signal
import stat
import subprocess
import sys
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parent))
import generate  # noqa: E402
import m6_world  # noqa: E402

HERE = Path(__file__).resolve().parent
SHOWN = (".workflow-manager/installation.json", ".workflow-manager/installation.json.tmp", ".gitignore", "CLAUDE.md")
OF_GIT = {"HEAD", "config", "index", "objects", "refs", "logs", "COMMIT_EDITMSG", "gitdir", "commondir", "ORIG_HEAD",
          "worktrees", "info", "description", "hooks", "branches"}
_step, _world = m6_world.step, m6_world.world
_trees = []


def release(folder, version, changes=None):
    changes = changes or {}
    like = changes.get("like", version)
    files, texts = copy.copy(generate.FILES[like]), copy.copy(generate.TEMPLATES[like])
    for path, given in (changes.get("files") or {}).items():
        files.pop(path, None)
        if given is not None:
            category, executable, text = given
            files[path] = (category, executable, text)
    for path, text in (changes.get("templates") or {}).items():
        texts.pop(path, None)
        if text is not None:
            texts[path] = text
    held = [(table, version, table.get(version)) for table in (generate.FILES, generate.TEMPLATES, generate.BLOCKS)]
    try:
        generate.BLOCKS[version] = generate.BLOCKS[like]
        generate.FILES[version], generate.TEMPLATES[version] = files, texts
        made = generate.tree(version)
    finally:
        for table, name, old in held:
            table.pop(name) if old is None else table.update({name: old})
    if changes.get("manifest"):
        manifest = assigned(json.loads(made["manifest.json"][0]), changes["manifest"])
        made["manifest.json"] = ((json.dumps(manifest, indent=1) + "\n").encode(), False)
    for name, (data, executable) in made.items():
        m6_world.write(f"{folder}/{name}", data)
        os.chmod(f"{folder}/{name}", 0o755 if executable else 0o644)


def assigned(document, assignments):
    for keys, value in assignments:
        at = document
        for key in keys[:-1]:
            at = at[key]
        at[keys[-1]] = value
    return document


def record(folder, assignments):
    path = Path(folder, SHOWN[0])
    path.write_text(json.dumps(assigned(json.loads(path.read_text("utf-8")), assignments), indent=2) + "\n", "utf-8")


def target(folder, state):
    source = HERE / "targets" / state
    for path in sorted(source.rglob("*")):
        if path.is_file():
            to = f"{folder}/{path.relative_to(source)}"
            m6_world.write(to, path.read_bytes().replace(generate.CWD.encode(), b"/synthetic"))
            os.chmod(to, 0o755 if os.access(path, os.X_OK) else 0o644)
    m6_world.git("init", "-q", "--template=", "-b", "main", cwd=folder)


def step(kind, *args):
    if kind == "release":
        release(*args)
    elif kind == "target":
        target(*args)
    elif kind == "record":
        record(*args)
    elif kind == "fifo":
        os.mkfifo(args[0])
    elif kind == "move":
        os.rename(*args)
    elif kind == "limit":
        resource.setrlimit(resource.RLIMIT_FSIZE, (args[0], resource.getrlimit(resource.RLIMIT_FSIZE)[1]))
    elif kind == "umask":
        os.umask(int(args[0], 8))
    elif kind == "trees":
        _trees.extend(m6_world.path_of(folder) for folder in args)
    else:
        _step(kind, *args)


m6_world.step = step
m6_world.digests = lambda world: {}  # no WROTE: these calls write, and TREE shows it


def _root():
    """`w/`: `trees` runs in it."""
    return os.getcwd()


def shown(name):
    return os.fsencode(name).decode("utf-8", "backslashreplace")


def hidden(value, root):
    """A result with `{W}` for `w/`: `main` does the same to the Rust side's."""
    if isinstance(value, str):
        return value.replace(root, "{W}")
    if isinstance(value, list):
        return [hidden(item, root) for item in value]
    if isinstance(value, dict):
        return {hidden(k, root): hidden(v, root) for k, v in value.items()}
    return value


def line(path):
    try:
        info = os.lstat(path)
    except OSError as error:
        return f"{shown(path)} {error.strerror}"
    mode = stat.S_IMODE(info.st_mode)
    if stat.S_ISLNK(info.st_mode):
        return f"{shown(path)} -> {shown(os.readlink(path))}"
    if stat.S_ISDIR(info.st_mode):
        return f"{shown(path)}/ {mode:o}"
    if not stat.S_ISREG(info.st_mode):
        return f"{shown(path)} {stat.filemode(info.st_mode)}"
    if not mode & 0o400:
        return f"{shown(path)} {mode:o} {info.st_size} bytes"
    data = Path(path).read_bytes().replace(os.fsencode(_root()), b"{W}")
    return f"{shown(path)} {mode:o} {hashlib.sha256(data).hexdigest()}"


def of_git(directory):
    """Whether `directory` holds Git data, by what Git puts there."""
    return os.path.isfile(f"{directory}/HEAD")


def tree(root):
    """The lines for `root` and all below it. A folder that cannot be read is opened for that."""
    lines, texts = [line(root)], []
    if os.path.islink(root) or not os.path.isdir(root):
        return lines, texts
    for directory, folders, files in os.walk(root):
        skipped = OF_GIT if of_git(directory) else set()
        folders[:] = sorted(name for name in folders if name not in skipped)
        for name in sorted([*folders, *(name for name in files if name not in skipped)]):
            path = f"{directory}/{name}"
            lines.append(line(path))
            if os.path.isdir(path) and not os.path.islink(path) and not os.access(path, os.R_OK | os.X_OK):
                os.chmod(path, 0o755)
    for name in SHOWN:
        path = Path(root, name)
        if path.is_file() and os.access(path, os.R_OK):
            text = path.read_bytes().decode("utf-8", "backslashreplace").replace("\r", "\\r")
            texts.append(f"=== {shown(str(path))}\n" + "".join(f"|{part}\n" for part in text.split("\n")))
    return lines, texts


def trees(folders):
    found = [tree(folder) for folder in folders]
    text = "".join(f"{entry}\n" for lines, _ in found for entry in sorted(lines))
    text += "".join(shared for _, texts in found for shared in texts)
    return text.replace(_root(), "{W}")


@contextlib.contextmanager
def world(steps):
    _trees.clear()
    case, limit = os.getcwd(), resource.getrlimit(resource.RLIMIT_FSIZE)
    signal.signal(signal.SIGXFSZ, signal.SIG_IGN)  # a write over the limit is an error, as in Python's own runs
    with _world(steps) as root:
        try:
            yield root
        finally:
            resource.setrlimit(resource.RLIMIT_FSIZE, limit)
        os.chdir(root)
        text = trees(_trees or ["t"])
    m6_world.write(f"{case}/TREE", text)


def main(argv):
    request = json.loads(sys.stdin.read())
    with world(request["kwargs"].pop("world")) as root:
        done = subprocess.run([argv[0]], input=json.dumps(m6_world.expand(request, root)).encode("utf-8"),
                              stdout=subprocess.PIPE, restore_signals=False)
    sys.stdout.buffer.write(done.stdout.replace(root.encode("utf-8"), b"{W}"))
    return done.returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
