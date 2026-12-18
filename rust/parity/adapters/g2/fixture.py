#!/usr/bin/env python3
"""Install the frozen scripts in a parity fixture and invoke the selected CLI."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from oracle import SCRIPTS_ENV, frozen_scripts

HERE = Path(__file__).resolve().parent


def shim(folder, name, body):
    path = folder / name
    path.write_text("#!/bin/bash\n" + body)
    path.chmod(0o755)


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
        if env.get("PARITY_G2_STABLE_ROOT"):
            git_setup += (
                'if [[ "$*" == "rev-parse --show-toplevel" ]]; then\n'
                f'  {shutil.which("git")!r} "$@" >/dev/null || exit $?\n'
                '  echo /proc/self/cwd; exit 0\nfi\n'
            )
        if fault := env.get("PARITY_G2_FAULT"):
            if fault == "stable-archive":
                shim(tools, "tar", 'file="$4/current/CHANGED_FILES.txt"\nsed -i "s/^generated:.*/generated: 2000-01-01T00:00:00Z/" "$file"\n' + f'exec {shutil.which("tar")!r} --mtime=@946684800 --sort=name --owner=0 --group=0 --numeric-owner "$@"\n')
            elif fault == "archive":
                shim(tools, "tar", 'echo "tar: fixture archive failure" >&2\nexit 2\n')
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
        if git_setup:
            shim(tools, "git", git_setup + f'exec {shutil.which("git")!r} "$@"\n')
        present = scripts.exists()
        exclude = current / ".git/info/exclude"
        special = current / "fifo"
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
            fd = ()
            if trace is not None and side == "python":
                setup = tools / "trace"
                setup.write_text("PS4='+${BASHPID}:${LINENO}: '\nset -x\n")
                env.update(BASH_ENV=str(setup), BASH_XTRACEFD=str(trace))
                fd = (trace,)
            code = subprocess.run(argv, executable=binary if side == "rust" else None,
                                  cwd=cwd, env=env, pass_fds=fd).returncode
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
