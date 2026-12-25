#!/usr/bin/env python3
"""Set up one command case, run the Manager in it, and make the result comparable.

    run_case.py [OPTION ...] -- COMMAND [ARGUMENT ...]

Both sides of a case start with the same options; only COMMAND differs. In the case's working
directory it makes:

    source/    the synthetic packages of each --source VERSION: the release source
    cache/     a release cache holding each --cache VERSION, as a run from source/ leaves it
    release/   the unpacked release of --unpack VERSION, for --release-dir
    target/    --target STATE of targets/, as one commit of a new Git repository
    home/ tmp/ HOME and TMPDIR

--step runs one of `m9a_steps.py`'s changes after all of that, in the order given; --env
NAME=VALUE adds to the command's environment; --discard PATH deletes it after the command, to keep
a recording small; --full-stdout and --full-stderr give the command a stream that takes nothing.
An argument of COMMAND or --env that starts with `b:` holds `\\xNN` escapes of bytes.

A file of the case's own `input/` wins over the same file of a state, and --remove PATH deletes
one: the target has drifted from its commit then. --committed puts that into the commit, and
--no-git makes no repository.

The Manager finds source/ and cache/ through its own two environment variables. A case may set
them to something else, but every release source, given either way, must be on this machine.

Afterwards source/, release/ and the --cache entries are deleted when they are unchanged, to keep
the recordings small. Otherwise CHANGED names each changed, added or deleted path in them, and in
target/.git, which the harness does not look at. MODES lists every mode but 644 and 755 for a
file and 755 for a directory: the harness compares only the executable bit.
"""
import argparse
import contextlib
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
import tarfile
import urllib.parse
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "adapters"))
from network_guard import is_loopback  # noqa: E402

SOURCE, CACHE = "WORKFLOW_MANAGER_RELEASE_SOURCE", "WORKFLOW_MANAGER_RELEASE_CACHE"
SETUP_FAILED = 97


class SetupError(Exception):
    pass


def require_local(command, env):
    """Refuse a run that names a release source outside this machine, or could use the default one."""
    if not env.get(SOURCE):
        raise SetupError(f"{SOURCE} is empty: the Manager would use GitHub")
    for text in (env[SOURCE], *command):
        parts = urllib.parse.urlsplit(text[text.find("=") + 1:] if text.startswith("-") else text)
        if "://" in text and not (parts.scheme == "file" or (parts.scheme == "http" and is_loopback(parts.hostname))):
            raise SetupError(f"{text!r} is not on this machine")


def package(version):
    folder = HERE / "releases" / version
    if not folder.is_dir():
        raise SetupError(f"no synthetic release {version}")
    return folder


def put(path, data, mode):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    path.chmod(mode)


def copy(source, destination):
    """Copy a committed tree without replacing a file. A checkout's own umask does not matter."""
    for path in sorted(source.rglob("*")):
        to = destination / path.relative_to(source)
        if path.is_file() and not os.path.lexists(to):
            put(to, path.read_bytes(), 0o755 if os.access(path, os.X_OK) else 0o644)


def unpack(version, destination):
    with tarfile.open(package(version) / f"workflow-{version}.tar.gz") as tar:
        for member in tar:
            if member.isfile():
                put(destination / member.name.partition("/")[2], tar.extractfile(member).read(), member.mode)


def cache(version, cwd):
    """The entry that the Manager writes for a release it has no pin for."""
    entry = cwd / "cache" / version
    entry.mkdir(parents=True)
    entry.chmod(0o700)
    copy(package(version), entry)
    unpack(version, entry / "tree")
    digest = hashlib.sha256((entry / f"workflow-{version}.tar.gz").read_bytes()).hexdigest()
    put(entry / "SOURCE", (json.dumps({"trust": "discovered", "from": f"dir:{cwd}/source"}) + "\n").encode(), 0o644)
    put(entry / "complete", f"{digest}\n".encode(), 0o644)
    put(cwd / "cache" / f"{version}.lock", b"", 0o644)


#: Newer versions of Git tidy a repository in the background after a commit. The files of that work
#: come and go while a case copies or lists the repository.
GIT = ("git", "-c", "maintenance.auto=false", "-c", "gc.auto=0")


def commit(target):
    for args in (["init", "-q", "--template=", "-b", "main"], ["add", "-A", "-f"],
                 ["commit", "-q", "--allow-empty", "-m", "state"]):
        subprocess.run([*GIT, "-C", str(target), *args], check=True, stdout=subprocess.DEVNULL)


def make_target(args, target):
    if args.target is None:
        return
    state = HERE / "targets" / args.target
    if not state.is_dir():
        raise SetupError(f"no target state {args.target}")
    own = target.with_name("target.own")
    if target.exists():
        target.rename(own)
    target.mkdir()
    copy(state, target)
    record = target / ".workflow-manager/installation.json"
    if record.is_file():
        put(record, record.read_bytes().replace(b"@CWD@", os.fsencode(target.parent)), 0o644)
    if not args.no_git and not args.committed:
        commit(target)
    if own.exists():
        shutil.copytree(own, target, symlinks=True, dirs_exist_ok=True)
        shutil.rmtree(own)
    for path in args.remove:
        (target / path).unlink()
    if args.committed:
        commit(target)


def digests(root):
    """{path: (mode, digest or link target)} of a tree and its root; empty when there is none."""
    found = {}
    for path in [root, *root.rglob("*")] if os.path.lexists(root) else []:
        mode = path.lstat().st_mode
        if stat.S_ISDIR(mode):
            found[path] = (mode, "")
        else:
            found[path] = (mode, os.readlink(path) if path.is_symlink() else
                           hashlib.sha256(path.read_bytes()).hexdigest())
    return found


def report(cwd, name, lines):
    if lines:
        (cwd / name).write_text("".join(f"{line}\n" for line in sorted(lines)), "utf-8")


def odd_modes(cwd):
    for directory, folders, files in os.walk(cwd):
        if ".git" in folders:
            folders.remove(".git")
        for name in folders + files:
            path = Path(directory, name)
            mode = path.lstat().st_mode
            usual = (0o755,) if stat.S_ISDIR(mode) else (0o644, 0o755)
            if not stat.S_ISLNK(mode) and stat.S_IMODE(mode) not in usual:
                yield f"{stat.S_IMODE(mode):o} {path.relative_to(cwd).as_posix()}"


def run(args):
    cwd = Path.cwd()
    env = {SOURCE: "source", CACHE: "cache", **os.environ, "HOME": str(cwd / "home"), "TMPDIR": str(cwd / "tmp")}
    require_local(args.command, env)
    os.umask(0o022)
    for path in cwd.rglob("*"):  # the case's input/, with the modes of its checkout
        if not path.is_symlink():
            path.chmod(stat.S_IMODE(path.stat().st_mode) & ~0o022)
    for name in ("home", "tmp"):
        (cwd / name).mkdir()
    for version in args.source:
        copy(package(version), cwd / "source" / version)
    for version in args.cache:
        cache(version, cwd)
    if args.unpack:
        unpack(args.unpack, cwd / "release")
    make_target(args, cwd / "target")
    if args.step:
        import m9a_steps  # beside this file

        for step in args.step:
            m9a_steps.apply(step, commit)
    command, assignments = args.command, args.env
    if any(argument.startswith("b:") for argument in [*command, *assignments]):
        import m9a_steps

        command = [m9a_steps.decoded(argument) for argument in command]
        assignments = [m9a_steps.decoded(assignment) for assignment in assignments]
    env.update(assignment.split("=", 1) for assignment in assignments)

    watched = [cwd / "source", cwd / "release", cwd / "target/.git", *(cwd / "cache" / v for v in args.cache)]
    before = [digests(root) for root in watched]
    with open("/dev/full", "wb") as full:
        streams = {"stdout": full if args.full_stdout else None, "stderr": full if args.full_stderr else None}
        status = subprocess.run(command, env=env, **streams).returncode
    changed = []
    for root, was in zip(watched, before):
        now = digests(root)
        changed += [path.relative_to(cwd).as_posix() for path in was.keys() | now.keys()
                    if was.get(path) != now.get(path)]
        if now == was and root.name != ".git":
            shutil.rmtree(root, ignore_errors=True)
    for path in args.discard:
        shutil.rmtree(cwd / path, ignore_errors=True)
    report(cwd, "MODES", list(odd_modes(cwd)))
    report(cwd, "CHANGED", changed)
    return status if status >= 0 else 128 - status


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter,
                                     allow_abbrev=False)
    parser.add_argument("--source", action="append", default=[], metavar="VERSION")
    parser.add_argument("--cache", action="append", default=[], metavar="VERSION")
    parser.add_argument("--unpack", metavar="VERSION")
    parser.add_argument("--target", metavar="STATE")
    parser.add_argument("--remove", action="append", default=[], metavar="PATH")
    parser.add_argument("--committed", action="store_true")
    parser.add_argument("--no-git", action="store_true")
    parser.add_argument("--step", action="append", default=[], metavar="JSON")
    parser.add_argument("--env", action="append", default=[], metavar="NAME=VALUE")
    parser.add_argument("--discard", action="append", default=[], metavar="PATH")
    parser.add_argument("--full-stdout", action="store_true")
    parser.add_argument("--full-stderr", action="store_true")
    parser.add_argument("command", nargs="+")
    args = parser.parse_args(argv)
    try:
        return run(args)
    except (SetupError, OSError, subprocess.CalledProcessError) as exc:
        print(f"SETUP-FAILED: {exc}", file=sys.stderr)
        return SETUP_FAILED


if __name__ == "__main__":
    sys.exit(main())
