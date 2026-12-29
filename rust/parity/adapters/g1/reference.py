#!/usr/bin/env python3
"""Execute one frozen generator call with its original interpreter arguments."""

import os
from pathlib import Path
import re
import shlex
import signal
import subprocess
import sys
from contextlib import contextmanager

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from oracle import SCRIPTS_ENV as ORACLE_HANDOFF, frozen_scripts

ENTROPY = Path(__file__).resolve().with_name("entropy") / "sitecustomize.py"

# The line is checked against the exact shell command shape when extracting it.
# root_arg is zero-based among the Python script's arguments.
SITES = {
    "plan-preflight": (206, 2),
    "token": (331, None),
    "plan-check-pin": (378, 0),
    "implementation-guard": (485, 0),
    "plan-seed-inputs": (600, 0),
    "realpath": (674, None),
    "plan-refresh-pin": (763, 0),
    "plan-amendment-diff": (940, 0),
    "plan-changes": (1012, 0),
    "implementation-changes": (1029, 0),
}


def extract(path, helper):
    number, _ = SITES[helper]
    lines = path.read_bytes().decode("utf-8").splitlines(keepends=True)
    index = number - 1
    call = lines[index]
    if helper == "token":
        match = re.fullmatch(r"\s*STAGING_TOKEN=\$\(python3 (-I -c '.+')\)\n", call)
        assert match is not None, call
        return shlex.split(match[1]), None
    if helper == "realpath":
        assert call.strip() == "python3 -I -c '", call
        end = next(i for i in range(index + 1, len(lines)) if lines[i].startswith("' "))
        assert shlex.split(lines[end][1:]) == ["$REPO_ROOT", "$1"]
        return ["-I", "-c", "\n" + "".join(lines[index + 1:end])], None
    while call.endswith("\\\n"):
        index += 1
        call = call[:-2] + lines[index]
    match = re.search(r"\bpython3 ((?:-B )?-) .+ <<'([A-Z]+)'\n$", call)
    assert match is not None, call
    delimiter = match[2] + "\n"
    end = lines.index(delimiter, index + 1)
    return shlex.split(match[1]), "".join(lines[index + 1:end]).encode()


@contextmanager
def installed_modules(env, frozen, helper, args, imports_via_env):
    _, root_arg = SITES[helper]
    if root_arg is None:
        yield
        return
    root = Path(args[root_arg]) if len(args) > root_arg else Path(".")
    # Model the installation in the fixture during the exact subprocess call.
    installed = root / frozen.name
    if imports_via_env:
        env["PYTHONPATH"] = ":".join(filter(None, (str(installed), env.get("PYTHONPATH"))))
    exists = os.path.lexists(installed)
    if exists and installed.resolve() != frozen:
        raise ValueError(f"{installed} is not the frozen fixture installation")
    linked = root.is_dir() and not exists
    if linked:
        installed.symlink_to(frozen, target_is_directory=True)
    try:
        yield
    finally:
        if linked:
            installed.unlink()


def exception_launcher(source, filename):
    """Use the FG3 convention for an exception escaping __main__."""
    return (
        "import sys, traceback\n"
        "import __main__\n"
        f"code = compile({source!r}, {filename!r}, 'exec')\n"
        "try:\n"
        "    exec(code, __main__.__dict__)\n"
        "except Exception as exc:\n"
        "    sys.stdout.flush()\n"
        "    sys.stderr.write('Traceback (most recent call last):\\n' + traceback.format_exception_only(exc)[-1])\n"
        "    sys.exit(1)\n"
    )


def execute_reference(argv, *, input, env, stderr):
    # Keep the interpreter mode, flags and argv seen by the frozen body.
    if input is not None:
        input = exception_launcher(input, "<stdin>").encode()
    else:
        source = argv.index("-c") + 1
        argv[source] = exception_launcher(argv[source], "<string>")
    return subprocess.run(argv, input=input, env=env, stderr=stderr)


def run(frozen_call, helper, args, execute=execute_reference):
    env = os.environ.copy()
    if locale := env.get("PARITY_G1_LOCALE"):
        # Build a private locale so LOCPATH and the host locale archive cannot
        # silently change the interpreter's stdout error handler, including in CI.
        locale_root = Path(env["HOME"]) / "g1-locales"
        locale_dir = locale_root / locale
        locale_root.mkdir(exist_ok=True)
        subprocess.run(["localedef", "--no-archive", "-i", "en_US", "-f", "UTF-8",
                        str(locale_dir)], check=True, stdout=subprocess.DEVNULL)
        env["LOCPATH"] = str(locale_root)
        env["LC_ALL"] = locale
        probe = subprocess.run([sys.executable, "-I", "-c",
                                "import sys; print(sys.stdout.encoding, sys.stdout.errors)"],
                               env=env, check=True, capture_output=True, text=True)
        if probe.stdout.strip().lower() != "utf-8 strict":
            raise RuntimeError(f"strict UTF-8 stdout unavailable: {probe.stdout!r}")
    if helper == "plan-changes":
        env["TMPDIR"] = env["HOME"]
    path = Path(frozen_call)
    os.environ[ORACLE_HANDOFF] = str(path.parent)
    frozen = frozen_scripts()
    assert path == frozen / path.name
    flags, stdin = extract(path, helper)
    if helper == "token" and "PARITY_G1_TOKEN_BYTES" in env:
        # `-I` reads no PYTHONPATH, so the fixed bytes are set in the launcher's own text.
        flags[-1] = f"exec({ENTROPY.read_text()!r}, {{}})\n" + flags[-1]
    if diff_opts := env.get("PARITY_G1_GIT_DIFF_OPTS"):
        env["GIT_DIFF_OPTS"] = diff_opts
    if subdir := env.get("PARITY_G1_SUBDIR"):
        os.chdir(subdir)
    line, _ = SITES[helper]
    command = path.read_text().splitlines()[line - 1]
    with installed_modules(env, frozen, helper, args, command.lstrip().startswith("PYTHONPATH=")):
        result = execute([sys.executable, *flags, *args], input=stdin, env=env, stderr=None)
    return result.returncode


if __name__ == "__main__":
    frozen_call, helper, *args = sys.argv[1:]
    status = run(frozen_call, helper, args)
    if status < 0:
        # Preserve signal termination after cleaning up the fixture installation.
        signum = -status
        if signum != signal.SIGKILL:
            signal.signal(signum, signal.SIG_DFL)
        signal.raise_signal(signum)
    sys.exit(status)
