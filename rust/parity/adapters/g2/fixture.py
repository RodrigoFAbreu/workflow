#!/usr/bin/env python3
"""Install the frozen scripts in a parity fixture and invoke the selected CLI."""

import fcntl
import hashlib
import os
import re
from pathlib import Path
import resource
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from oracle import SCRIPTS_ENV, frozen_scripts

HERE = Path(__file__).resolve().parent


def shim(folder, name, body):
    path = folder / name
    path.write_text("#!/bin/bash\n" + body)
    path.chmod(0o755)


def member_list(archive):
    """The members of a gzip archive with the hash of each file: no byte of it depends on gzip."""
    with tarfile.open(archive, "r:gz") as tar:
        lines = [f"{hashlib.sha256(tar.extractfile(m).read()).hexdigest() if m.isfile() else '-'} {m.name}\n"
                 for m in tar]
    archive.write_text("".join(sorted(lines, key=lambda line: line.split(" ", 1)[1])))


def small_argument_list():
    """A quarter of the stack is the limit for arguments and environment: 1 MiB here."""
    hard = resource.getrlimit(resource.RLIMIT_STACK)[1]
    resource.setrlimit(resource.RLIMIT_STACK, (4 << 20, hard))


def file_limit(size):
    """No file larger than `size` bytes. A core file of one byte at most: no system then writes one,
    which Bash would say."""
    hard = resource.getrlimit(resource.RLIMIT_CORE)[1]
    resource.setrlimit(resource.RLIMIT_CORE, (1 if hard else 0, hard))
    resource.setrlimit(resource.RLIMIT_FSIZE, (size, size))


def without_numbers(stderr):
    """What Bash says of a program that the limit ends, without the number of the process and without
    what differs between versions of Bash: the line, and the spaces before the command."""
    return re.sub(rb"(: line )\d+: +\d+ (File size limit exceeded) *", rb"\1<line>: <process> \2 ", stderr)


#: The first number that is free for a file which the run inherits.
INHERITED = 50


def note_open_files(name, log):
    """The part of a shim that notes which files the program gets beside the standard streams."""
    return ('open=\nfor n in {3..99}; do [[ -e /proc/$$/fd/$n ]] && open+=" $n"; done\n'
            f'echo "{name} $1 $2:$open" >> {str(log)!r}\n')


class Stdout:
    """The stdout of the run: "full", "closed", "joined", "pipe:N" or "ignored-pipe:N".

    "joined" is one stream for stdout and stderr, which shows the order of the two.

    The reader of a pipe takes N lines, passes them on and goes away, as `head -N` does; only then
    is the file `gone` there. With "ignored-pipe" the caller of the run ignores SIGPIPE."""

    def __init__(self, kind, gone):
        self.gone, self.options, self.fds, self.thread = gone, {}, [], None
        name, _, lines = kind.partition(":")
        if name == "full":
            self.fds = [os.open("/dev/full", os.O_WRONLY)]
        elif name == "closed":
            self.options["preexec_fn"] = lambda: os.close(1)
        elif name == "joined":
            self.options["stderr"] = subprocess.STDOUT
        elif name in ("pipe", "ignored-pipe"):
            reader, writer = os.pipe()
            self.fds = [writer]
            # Python itself ignores SIGPIPE, and a child inherits that unless it is restored.
            self.options["restore_signals"] = name == "pipe"
            self.thread = threading.Thread(target=self.read, args=(reader, int(lines)))
            if lines == "0":
                self.read(reader, 0)
                self.thread = None
            else:
                self.thread.start()
        elif name:
            raise ValueError(kind)
        if self.fds:
            self.options["stdout"] = self.fds[0]

    def read(self, reader, lines):
        while lines:
            byte = os.read(reader, 1)
            if not byte:
                break
            os.write(1, byte)
            lines -= byte == b"\n"
        os.close(reader)
        self.gone.touch()

    def close(self):
        for fd in self.fds:
            os.close(fd)
        if self.thread:
            self.thread.join()


def run(side, script, binary, args, *, trace=None, archive_mtime=None):
    if side == "python":
        os.environ[SCRIPTS_ENV] = str(script.parent)
        assert script == frozen_scripts() / "prepare-ai-review.sh"
    env = os.environ.copy()
    # mktemp and FG3's extract directory should stay under the harness side root.
    env["TMPDIR"] = env["HOME"]
    current = Path.cwd()
    scripts = current / script.parent.name
    with tempfile.TemporaryDirectory(dir=env["TMPDIR"], prefix="g2-tools-") as tools:
        tools = Path(tools)
        env["PATH"] = str(tools) + ":" + env["PATH"]
        if archive_mtime is not None:
            env["TAR_OPTIONS"] = f"--mtime=@{archive_mtime} --sort=name --owner=0 --group=0 --numeric-owner"
        git_setup = ""
        gone = tools / "reader-gone"
        # Between two outputs of the run the reader must be gone, not only on its way.
        wait = (f'for _ in {{1..6000}}; do [[ -e {str(gone)!r} ]] && break; sleep 0.01; done\n'
                if "pipe:" in env.get("PARITY_G2_STDOUT", "") else "")
        if at := env.get("PARITY_G2_WAIT"):
            if at == "git":
                git_setup += f'if [[ "$1 $2" == "diff --stat" ]]; then\n{wait}fi\n'
        if env.get("PARITY_G2_STABLE_ROOT"):
            git_setup += (
                'if [[ "$*" == "rev-parse --show-toplevel" ]]; then\n'
                f'  {shutil.which("git")!r} "$@" >/dev/null || exit $?\n'
                '  echo /proc/self/cwd; exit 0\nfi\n'
            )
        if fault := env.get("PARITY_G2_FAULT"):
            if fault == "stable-archive":
                shim(tools, "tar", (wait if at == "tar" else "") + 'file="$4/current/CHANGED_FILES.txt"\nsed -i "s/^generated:.*/generated: 2000-01-01T00:00:00Z/" "$file"\n' + f'exec {shutil.which("tar")!r} --mtime=@946684800 --sort=name --owner=0 --group=0 --numeric-owner "$@"\n')
            elif fault == "archive":
                shim(tools, "tar", 'echo "tar: fixture archive failure" >&2\nexit 2\n')
            elif fault == "flat-archive":
                # The flat layout does not read its archive again.
                shim(tools, "tar", 'printf "new archive\\n" > "$2"\n')
            elif fault == "signal":
                shim(tools, "tar", 'kill -TERM "$PPID"\nexit 143\n')
            elif fault == "finalize":
                shim(tools, "tar", 'printf "damaged archive\\n" > "$2"\n')
            elif fault == "git-diff-stat":
                git_setup += 'if [[ "$1 $2" == "diff --stat" ]]; then echo "fatal: fixture diff failure" >&2; exit 128; fi\n'
            elif fault == "git-add":
                git_setup += 'if [[ "$1 $2" == "--literal-pathspecs add" ]]; then echo "fatal: fixture add failure" >&2; exit 128; fi\n'
            else:
                raise ValueError(fault)
        if env.get("PARITY_G2_INHERITED_FILE"):
            log = tools / "open-files"
            git_setup = note_open_files("git", log) + git_setup
            shim(tools, "mkdir", note_open_files("mkdir", log) + f'exec {shutil.which("mkdir")!r} "$@"\n')
            shim(tools, "tar", note_open_files("tar", log) + "exit 2\n")
        if git_setup:
            shim(tools, "git", git_setup + f'exec {shutil.which("git")!r} "$@"\n')
        inherits = ()
        if env.get("PARITY_G2_INHERITED_FILE"):
            with open("/dev/null") as null:
                inherits = (fcntl.fcntl(null, fcntl.F_DUPFD, INHERITED),)
        present = scripts.exists()
        exclude = current / ".git/info/exclude"
        special = current / "fifo"
        many = current / "many"
        try:
            if side == "python":
                env["PYTHONPATH"] = str(HERE)
                # The installation is ignored, as in the repository fixtures in P7.
                if exclude.is_file() and not present:
                    scripts.symlink_to(script.parent, target_is_directory=True)
                    with exclude.open("a") as out:
                        out.write(f"\n/{scripts.name}\n")
            if env.get("PARITY_G2_SPECIAL"):
                special.unlink()
                os.mkfifo(special)
            if env.get("PARITY_G2_CONTAINMENT"):
                home = Path(env["HOME"]).parent / "outside-fixture"
                home.mkdir(exist_ok=True)
                (home / "outside").write_text("outside fixture data\n")
                (home / "keep.txt").write_text("outside fixture data\n")
                fixture_parent = current / "context-parent"
                shutil.rmtree(fixture_parent)
                fixture_parent.symlink_to("../outside-fixture")
                with exclude.open("a") as out:
                    out.write("\n/context-parent\n")
                subprocess.run(["git", "add", "-f", "--", ".ai-review/source/proposal"],
                               cwd=current, env=env, check=True)
                for name, target in {
                    "escape": "../outside-fixture/outside", "index": ".git/config",
                    "target-link": "same.txt", "untracked-link": "new.txt",
                    "ignored-link": ".ai-review/current/CONTEXT_FILES.txt",
                }.items():
                    path = current / name
                    path.unlink(missing_ok=True)
                    path.symlink_to(target)
            if env.get("PARITY_G2_ASSUME_UNCHANGED"):
                subprocess.run(["git", "update-index", "--assume-unchanged", "sub/f"],
                               cwd=current, env=env, check=True)
            if env.get("PARITY_G2_RAW_BASE"):
                subprocess.run(["git", "update-ref", b"refs/heads/base-\xff", "HEAD"],
                               cwd=current, env=env, check=True)
            if env.get("PARITY_G2_PATHSPEC_ENV"):
                # Set after the fixture's own Git setup: the script must unset them itself.
                env["GIT_LITERAL_PATHSPECS"] = "1"
                env["GIT_ICASE_PATHSPECS"] = "1"
            cwd = current / env.get("PARITY_G2_SUBDIR", ".")
            launcher_dir = Path(env["HOME"]).parent / "launcher"
            launcher_dir.mkdir(exist_ok=True)
            launcher = launcher_dir / script.name
            if not launcher.is_symlink():
                launcher.symlink_to(script)
            prog = os.path.relpath(launcher, cwd)
            argv = [prog, *args] if side == "python" else [prog, "prepare-review", *args]
            # The launcher spelling of argv[0] preserves the frozen script's usage line.
            if side == "python" and (env.get("PARITY_G2_STDOUT") == "closed" or sys.stderr is None):
                # An `env` written in Rust, as in Ubuntu 26.04, would open /dev/null for what is closed.
                argv.insert(0, shutil.which("bash"))
            fd = ()
            if trace is not None and side == "python":
                setup = tools / "trace"
                setup.write_text("PS4='+${BASHPID}:${LINENO}: '\nset -x\n")
                env.update(BASH_ENV=str(setup), BASH_XTRACEFD=str(trace))
                fd = (trace,)
            out = Stdout(env.get("PARITY_G2_STDOUT", ""), gone)
            if env.get("PARITY_G2_MANY_UNTRACKED"):
                # Bash names the file that it cannot start, so git needs a place that is always the same.
                programs = current / ".git/parity-bin"
                programs.mkdir()
                (programs / "git").symlink_to(shutil.which("git"))
                env["PATH"] = "/proc/self/cwd/.git/parity-bin:" + env["PATH"]
                many.mkdir()
                for number in range(6000):
                    (many / f"{number:0200}").touch()
                out.options["preexec_fn"] = small_argument_list
            if limit := env.get("PARITY_G2_FILE_LIMIT"):
                out.options.update(preexec_fn=lambda: file_limit(int(limit)), stderr=subprocess.PIPE)
            try:
                done = subprocess.run(argv, executable=binary if side == "rust" else None,
                                      cwd=cwd, env=env, pass_fds=fd + inherits, **out.options)
                code = done.returncode
            finally:
                out.close()
            if limit:
                sys.stderr.buffer.write(without_numbers(done.stderr))
                status = subprocess.run(["git", "status", "--short"], cwd=current,
                                        env=env, check=True, stdout=subprocess.PIPE).stdout
                (current / "status-after.txt").write_bytes(status)
            if inherits:
                noted = set((tools / "open-files").read_text().splitlines(keepends=True))
                (current / "open-files.txt").write_text("".join(sorted(noted)))
            if archive := env.get("PARITY_G2_MEMBER_LIST"):
                member_list(current / archive)
            if env.get("PARITY_G2_FAULT") == "signal":
                observed = subprocess.run(["git", "status", "--short"], cwd=current,
                                          env=env, check=True, stdout=subprocess.PIPE).stdout
                outgoing = any(p.name.startswith("tmp.") for p in Path(env["TMPDIR"]).iterdir())
                (current / "signal-observation.txt").write_bytes(
                    observed + f"outgoing left: {outgoing}\n".encode())
            return 128 - code if code < 0 else code
        finally:
            if not present and scripts.is_symlink():
                scripts.unlink()
            if env.get("PARITY_G2_MANY_UNTRACKED"):
                shutil.rmtree(many, ignore_errors=True)
            if env.get("PARITY_G2_SPECIAL"):
                special.unlink()
                special.write_text("was a regular file\n")
            if env.get("PARITY_G2_CONTAINMENT"):
                for name in ("escape", "index", "target-link", "untracked-link", "ignored-link"):
                    (current / name).unlink()


if __name__ == "__main__":
    side, script, binary, *args = sys.argv[1:]
    stamp = os.environ.get("PARITY_G2_ARCHIVE_MTIME")
    trace = os.environ.get("PARITY_G2_TRACE")
    if trace:
        with open(trace, "ab") as stream:
            sys.exit(run(side, Path(script), binary, args, trace=stream.fileno(), archive_mtime=stamp))
    sys.exit(run(side, Path(script), binary, args, archive_mtime=stamp))
