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
NAME=VALUE adds to the command's environment, where {CWD} is the case's working directory; --discard
PATH deletes it after the command, to keep a recording small; --full-stdout and --full-stderr give the
command a stream that takes nothing; --no-room lets it write no byte to any file, so that no folder of any
machine is usable for temporary files; --file-limit BYTES lets no file grow beyond that; --limited-stdout BYTES
does so too, with stdout as a file and the default action for the signal of that limit; --without-stderr starts
the command with its stderr closed, --without-stdout with its stdout closed. An argument of COMMAND,
--env or --inside that starts with `b:` holds `\\xNN` escapes of bytes. --strict-locale runs the command under
an en_US.UTF-8 that is made for the case, because not every machine has one.

--inside PATH runs the command in that folder. --path ENTRY puts ENTRY in front of its PATH; {CWD} in
it is the case's working directory. --served REPOSITORY VERSION[,VERSION...] gives the command no
release source, so that it uses the default one, and answers it as GitHub does, from this machine
(`m15_web.py`).

A file of the case's own `input/` wins over the same file of a state, and --remove PATH deletes
one: the target has drifted from its commit then. --committed puts that into the commit, and
--no-git makes no repository.

The Manager finds source/ and cache/ through its own two environment variables. A case may set
them to something else, but every release source, given either way, must be on this machine.

Afterwards source/, release/ and the --cache entries are deleted when they are unchanged, to keep
the recordings small. Otherwise CHANGED names each changed, added or deleted path in them, and in
target/.git, which the harness does not look at. MODES lists every mode but 644 and 755 for a
file and 755 for a directory: the harness compares only the executable bit.

For the commands that write:

--then JSON runs more after the command, in order: ["run", ARGUMENT ...] is the Manager again (the
first --program words of COMMAND are the program), ["still", ARGUMENT ...] is the Manager with the
check below, and any other list is a `--step`. Each run is headed by `$ ARGUMENT ...` and followed
by `exit N`; the case exits with the last status.

--still checks the command itself: STILL says whether target/ with its .git, cache/ and home/ are as
before, to the bytes, the modes, the links and the modification times of the files.

--directories gives every folder of target/, .git included, an old modification time before each
run of the Manager, and FOLDERS says whether one has another afterwards: a file that was made and
removed again shows there.

--scrub replaces what differs between two runs, in the output and in the files the command left:
the working directory by /cwd, the random part of a temporary file's name by <random> and every
time stamp of today's form, but the fixtures' own, by <utc-now>, and the run ids of retention-cleanup by <run-1>,
<run-2>, ... in the order they are met. Of Python's traceback only the last
line stays, and the `.git` file of a worktree is named `git-file`, because a commit cannot hold it. --closed-stdout gives the command a pipe that nobody reads.
--closing-stdout gives it one whose reader goes away when the file `close-stdout` appears; the file
`closed-stdout` says that it is gone. --closing-stderr is the same for its stderr. --interruptible writes the command's process id to the file `pid`, for
a script that sends it a Ctrl-C. --restore PATH makes a
folder writable again after MODES has named it, so that it can be deleted. --listed PATH replaces a folder by
PATH.tree, which names each file and folder in it but .git, with its mode and a digest.
"""
import argparse
import hashlib
import json
import os
import re
import resource
import shutil
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.parse
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "adapters"))
from network_guard import is_loopback  # noqa: E402

SOURCE, CACHE = "WORKFLOW_MANAGER_RELEASE_SOURCE", "WORKFLOW_MANAGER_RELEASE_CACHE"
SETUP_FAILED = 97
#: The random part of the file beside an atomically written one.
TEMPORARY = re.compile(rb"(?<=\.json\.)[a-z0-9_]{8}(?=\.tmp)")
#: Python's frames of an exception nothing caught: they name its own files. The last line stays.
FRAMES = re.compile(rb"(?m)^Traceback \(most recent call last\):\n(?:[ \t].*\n)+")
STAMP = re.compile(rb"(?!2000-01-01T00:00:00Z)\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ")
#: A run id has the form of uuid4().hex; one of another form stays and shows.
RUN_ID = re.compile(rb'(?<="run_id":)( ?)"([0-9a-f]{12}4[0-9a-f]{3}[89ab][0-9a-f]{15})"')
RUNS = []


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
        (cwd / name).write_text("".join(f"{line}\n" for line in sorted(lines)), "utf-8", "backslashreplace")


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


def exact(cwd):
    """Everything about target/, cache/ and home/ that a command could change."""
    found = {}
    for name in ("target", "cache", "home"):
        root = cwd / name
        if not os.path.lexists(root):
            continue
        for directory, folders, files in os.walk(os.fsencode(root)):
            for entry in [b"."] + folders + files:
                path = os.path.join(directory, entry)
                status = os.lstat(path)
                if stat.S_ISDIR(status.st_mode):
                    held = (status.st_mode,)
                else:
                    held = (status.st_mode, status.st_mtime_ns, os.readlink(path) if stat.S_ISLNK(status.st_mode)
                            else hashlib.sha256(Path(os.fsdecode(path)).read_bytes()).digest())
                found[os.path.normpath(path)] = held
    return found


def folders(root):
    """{path: modification time} of every folder of a tree."""
    return {directory: os.lstat(directory).st_mtime_ns for directory, _, _ in os.walk(os.fsencode(root))}


def aged(root):
    for directory in folders(root):
        os.utime(directory, ns=(10**18, 10**18))
    return folders(root)


def numbered(match):
    if match[2] not in RUNS:
        RUNS.append(match[2])
    return b'%s"<run-%d>"' % (match[1], RUNS.index(match[2]) + 1)


def scrubbed(data, cwd):
    data = TEMPORARY.sub(b"<random>", data.replace(os.fsencode(cwd), b"/cwd"))
    data = RUN_ID.sub(numbered, FRAMES.sub(b"", data))
    return STAMP.sub(b"<utc-now>", data)


def scrub(cwd):
    for directory, folders, files in os.walk(os.fsencode(cwd)):
        folders[:] = [f for f in folders if f != b".git"]
        for name in files:
            path = os.path.join(directory, name)
            if os.path.islink(path) or name.endswith(b".gz") or not os.access(path, os.R_OK):
                continue
            with open(path, "rb") as handle:
                data = handle.read()
            if scrubbed(data, cwd) != data:
                mode = stat.S_IMODE(os.stat(path).st_mode)
                os.chmod(path, mode | 0o200)
                with open(path, "wb") as handle:
                    handle.write(scrubbed(data, cwd))
                os.chmod(path, mode)
        if b".git" in files:
            os.rename(os.path.join(directory, b".git"), os.path.join(directory, b"git-file"))


def limit_files(size):
    signal.signal(signal.SIGXFSZ, signal.SIG_IGN)  # so that a write fails instead
    resource.setrlimit(resource.RLIMIT_FSIZE, (size, size))


def limit_files_by_signal(size):
    signal.signal(signal.SIGXFSZ, signal.SIG_DFL)
    resource.setrlimit(resource.RLIMIT_FSIZE, (size, size))


def read_until_closed(command, place, cwd, name):
    """The run with a reader of its stdout or stderr that stops when it is told."""
    other = "stderr" if name == "stdout" else "stdout"
    with tempfile.TemporaryFile() as whole:
        process = subprocess.Popen(command, **place, **{name: subprocess.PIPE, other: whole})
        stream, data = getattr(process, name), b""
        os.set_blocking(stream.fileno(), False)
        while process.poll() is None:
            closing = (cwd / f"close-{name}").exists()  # asked first: what was printed before it is read
            data += stream.read() or b""
            if closing:
                stream.close()
                (cwd / f"closed-{name}").touch()
                process.wait()
                break
            time.sleep(0.01)
        else:
            data += stream.read() or b""
        whole.seek(0)
        return subprocess.CompletedProcess(command, process.returncode, **{name: data, other: whole.read()})


def list_folder(root):
    lines = []
    for path, (mode, held) in sorted(digests(root).items()):
        inside = path.relative_to(root)
        if ".git" not in inside.parts[:1]:
            lines.append(f"{stat.S_IFMT(mode):o} {stat.S_IMODE(mode):o} {held[:16] or '-'} {inside.as_posix()}\n")
    root.with_name(f"{root.name}.tree").write_text("".join(lines), "utf-8", "backslashreplace")
    shutil.rmtree(root)


def invoke(args, command, env, cwd, still):
    """One run of the Manager, with its output passed on."""
    before = exact(cwd) if still else None
    old = aged(cwd / "target") if args.directories else None
    inside = args.inside
    if inside and inside.startswith("b:"):
        import m9a_steps

        inside = m9a_steps.decoded(inside)
    place = {"env": env, "cwd": inside}
    sys.stdout.flush()
    if args.full_stdout:
        with open("/dev/full", "wb") as stdout:
            done = subprocess.run(command, **place, stdout=stdout, stderr=subprocess.PIPE)
    elif args.limited_stdout is not None:
        with tempfile.TemporaryFile() as stdout:
            done = subprocess.run(command, **place, stdout=stdout, stderr=subprocess.PIPE,
                                  preexec_fn=lambda: limit_files_by_signal(args.limited_stdout))
            stdout.seek(0)
            done.stdout = stdout.read()
    elif args.closed_stdout:
        reader, writer = os.pipe()
        os.close(reader)
        try:
            done = subprocess.run(command, **place, stdout=writer, stderr=subprocess.PIPE)
        finally:
            os.close(writer)
    elif args.closing_stdout:
        done = read_until_closed(command, place, cwd, "stdout")
    elif args.closing_stderr:
        done = read_until_closed(command, place, cwd, "stderr")
    elif args.interruptible:
        # Whatever started this program may ignore the signal.
        process = subprocess.Popen(command, **place, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))
        put(cwd / "pid.new", str(process.pid).encode(), 0o644)
        (cwd / "pid.new").rename(cwd / "pid")
        done = subprocess.CompletedProcess(command, None, *process.communicate())
        done.returncode = process.returncode
        (cwd / "pid").unlink()
    elif args.full_stderr:
        with open("/dev/full", "wb") as stderr:
            done = subprocess.run(command, **place, stdout=subprocess.PIPE, stderr=stderr)
    elif args.without_stdout:
        done = subprocess.run(command, **place, stderr=subprocess.PIPE, preexec_fn=lambda: os.close(1))
    elif args.without_stderr:
        done = subprocess.run(command, **place, stdout=subprocess.PIPE, preexec_fn=lambda: os.close(2))
    else:
        limit = 0 if args.no_room else args.file_limit
        done = subprocess.run(command, **place, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              preexec_fn=None if limit is None else lambda: limit_files(limit))
    for stream, data in ((sys.stdout, done.stdout), (sys.stderr, done.stderr)):
        stream.flush()
        stream.buffer.write(scrubbed(data, cwd) if args.scrub and data else data or b"")
        stream.flush()
    if args.directories:
        with open(cwd / "FOLDERS", "a", encoding="utf-8") as report_file:
            report_file.write("unchanged\n" if folders(cwd / "target") == old else "changed\n")
    if still:
        now = exact(cwd)
        changed = sorted(os.fsdecode(os.path.relpath(p, os.fsencode(cwd))) for p in before.keys() | now.keys()
                         if before.get(p) != now.get(p))
        with open(cwd / "STILL", "a", encoding="utf-8", errors="backslashreplace") as report_file:
            report_file.write("".join(f"changed: {path}\n" for path in changed) or "unchanged\n")
    return done.returncode if done.returncode >= 0 else 128 - done.returncode


def strict_locale():
    """The variables of an en_US.UTF-8 made for this case, under which Python refuses odd bytes."""
    folder = Path(os.environ["HOME"]) / "locales"
    folder.mkdir()
    subprocess.run(["localedef", "--no-archive", "-i", "en_US", "-f", "UTF-8", str(folder / "en_US.UTF-8")],
                   check=True, stdout=subprocess.DEVNULL)
    chosen = {"LOCPATH": str(folder), "LC_ALL": "en_US.UTF-8"}
    probe = subprocess.run([sys.executable, "-I", "-c", "import sys; print(sys.stdout.encoding, sys.stdout.errors)"],
                           env=os.environ | chosen, check=True, capture_output=True, text=True).stdout.strip()
    if probe.lower() != "utf-8 strict":
        raise RuntimeError(f"no strict UTF-8 locale: {probe}")
    return chosen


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
    command = args.command
    assignments = [assignment.replace("{CWD}", str(cwd)) for assignment in args.env]
    if any(argument.startswith("b:") for argument in [*command, *assignments]):
        import m9a_steps

        command = [m9a_steps.decoded(argument) for argument in command]
        assignments = [m9a_steps.decoded(assignment) for assignment in assignments]
    env.update(assignment.split("=", 1) for assignment in assignments)
    if args.strict_locale:
        env |= strict_locale()
    if args.path is not None:
        env["PATH"] = args.path.replace("{CWD}", str(cwd)) + ":" + env["PATH"]

    def start(words, still):
        if not args.served:
            return invoke(args, words, env, cwd, still)
        import m15_web  # beside this file

        with m15_web.github(*args.served, env) as served:
            return invoke(args, words, served, cwd, still)

    watched = [cwd / "source", cwd / "release", cwd / "target/.git", *(cwd / "cache" / v for v in args.cache)]
    before = [digests(root) for root in watched]
    status = start(command, args.still)
    for text in args.then:
        kind, *words = json.loads(text)
        if kind in ("run", "still"):
            import m9a_steps

            then = command[:args.program] + [m9a_steps.decoded(word) for word in words]
            require_local(then, env)
            for stream in (sys.stdout, sys.stderr):
                print("$", " ".join(words), file=stream, flush=True)
            status = start(then, kind == "still")
            print("exit", status, flush=True)
        else:
            import m9a_steps

            m9a_steps.apply(text, commit)
    changed = []
    for root, was in zip(watched, before):
        now = digests(root)
        changed += [path.relative_to(cwd).as_posix() for path in was.keys() | now.keys()
                    if was.get(path) != now.get(path)]
        if now == was and root.name != ".git":
            shutil.rmtree(root, ignore_errors=True)
    for path in args.discard:
        if path.startswith("b:"):
            import m9a_steps

            path = m9a_steps.decoded(path)
        shutil.rmtree(cwd / path, ignore_errors=True)
    report(cwd, "MODES", list(odd_modes(cwd)))
    report(cwd, "CHANGED", changed)
    for path in args.restore:
        if (cwd / path).is_dir():
            (cwd / path).chmod(0o755)
        elif (cwd / path).exists():
            (cwd / path).chmod(0o644)
    if args.scrub:
        scrub(cwd)
    for path in args.listed:
        list_folder(cwd / path)
    return status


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
    parser.add_argument("--inside", metavar="PATH")
    parser.add_argument("--path", metavar="ENTRY")
    parser.add_argument("--served", nargs=2, metavar=("REPOSITORY", "VERSIONS"))
    parser.add_argument("--discard", action="append", default=[], metavar="PATH")
    parser.add_argument("--full-stdout", action="store_true")
    parser.add_argument("--then", action="append", default=[], metavar="JSON")
    parser.add_argument("--program", type=int, default=0, metavar="N")
    parser.add_argument("--still", action="store_true")
    parser.add_argument("--directories", action="store_true")
    parser.add_argument("--scrub", action="store_true")
    parser.add_argument("--closed-stdout", action="store_true")
    parser.add_argument("--closing-stdout", action="store_true")
    parser.add_argument("--closing-stderr", action="store_true")
    parser.add_argument("--listed", action="append", default=[], metavar="PATH")
    parser.add_argument("--interruptible", action="store_true")
    parser.add_argument("--restore", action="append", default=[], metavar="PATH")
    parser.add_argument("--full-stderr", action="store_true")
    parser.add_argument("--no-room", action="store_true")
    parser.add_argument("--file-limit", type=int, metavar="BYTES")
    parser.add_argument("--limited-stdout", type=int, metavar="BYTES")
    parser.add_argument("--without-stderr", action="store_true")
    parser.add_argument("--without-stdout", action="store_true")
    parser.add_argument("--strict-locale", action="store_true")
    parser.add_argument("command", nargs="+")
    args = parser.parse_args(argv)
    try:
        return run(args)
    except (SetupError, OSError, subprocess.CalledProcessError) as exc:
        print(f"SETUP-FAILED: {exc}", file=sys.stderr)
        return SETUP_FAILED


if __name__ == "__main__":
    sys.exit(main())
