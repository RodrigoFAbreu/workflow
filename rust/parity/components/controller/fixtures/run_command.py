#!/usr/bin/env python3
"""Run a whole command of the Controller in a folder of its own, and make the result comparable.

    run_command.py [OPTION ...] -- COMMAND [ARGUMENT ...]

Both sides of a case start with the same options; only COMMAND differs, and `--pythonpath DIR`, which
the Python side needs. In the case's working directory it makes `user/` and `tmp/`, which are HOME and
TMPDIR of the command, and then what each `--step` says, in the order given:

    ["write", PATH, TEXT, MODE?]    a file; {CWD} in TEXT is the working directory
    ["mkdir", PATH, MODE?]          a folder
    ["link", PATH, TARGET]          a symbolic link
    ["git", PATH]                   an empty Git repository

`--env NAME=VALUE` adds to the environment, where {CWD} is the working directory and {PORT} the port of
`--serve JSON`: the answers of a server on this machine, one for each connection, as `notify_wrappers.py`
describes them. `--unset NAME` takes a variable away. An argument of COMMAND, --env or a path of --step
that starts with `b:` holds `\\xNN` escapes of bytes.

`--full-stdout` and `--full-stderr` give the command a stream that takes nothing, `--closed-stdout` one
that nobody reads, and `--no-stdout` and `--no-stderr` none at all. `--then JSON`, a list, is one more run
of COMMAND's first `--program N` words with these arguments. `--discard PATH` deletes a path afterwards.

`--install` puts the program, for Python the folder of --pythonpath, into `installed/` and runs it from
there. `--copies ROOT` keeps of the copies that a command made below ROOT only the names and the modes, writes `<sha256>` for their digests, and takes the interpreter's own places out of `identity.json`.

Afterwards the file SERVER holds what the server saw, without the key, MODES every mode but 644 and 755 for a file and 755
for a folder, and in the output and in every file the working directory is `/cwd`, the port `@hub@`, a time of today's form
`<utc-now>`, and of Python's traceback only the last line is left, without the module of the class.

`--identity` is for a program whose build the case cannot know, as the installed one: the program is asked for its
`--version`, and that identity, exactly as `status` writes it, becomes `workflow-controller <version> -- KIND (<build>)` in the
outputs and files. KIND (`binary`, `package`) stays, and so does every other text that names a version or a commit.
`--age TIME` is for a program whose clock the case cannot set: `"age_seconds": N`, and `age N d` of the text, become
`<age since TIME>` when N is the age that TIME had at a moment of this run, and stay as they are for every other N.
"""
import argparse
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import time
from datetime import datetime
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "adapters"))

import scene_setup  # noqa: E402

#: Python's frames of an exception that nothing caught.
FRAMES = re.compile(rb"(?m)^Traceback \(most recent call last\):\n(?:[ \t].*\n)+(?:[a-z_]+\.)*(?=[A-Z])")
STAMP = re.compile(rb"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:Z|\+00:00)")
#: Times that a case itself holds.
OWN_STAMP = re.compile(rb"20(?:0|1)\d-")
#: The random part of a temporary folder's name.
RANDOM = re.compile(rb"(?<=wc-notify-test-)[a-z0-9_]{8}")
#: The answer of `--version`.
VERSION = re.compile(rb"workflow-controller (\S+)\nruntime: (\S+) \((.*)\)\n")
#: The identity of the program of --identity, and what stands for it.
IDENTITIES = []
#: For each --age: the time, and the smallest and the largest age it can have had in this run.
AGES = []
#: The port of --serve.
PORTS = []
LOOPBACK = re.compile(r"https?://([^/@]*@)?127\.0\.0\.1[:/]")


class SetupError(Exception):
    pass


def decoded(text):
    if not text.startswith("b:"):
        return text
    return os.fsdecode(text[2:].encode("latin-1").decode("unicode_escape").encode("latin-1"))


def step(cwd, parts):
    kind, path, *rest = parts
    path = cwd / decoded(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    if kind == "write":
        path.write_bytes(decoded(rest[0]).replace("{CWD}", str(cwd)).encode("utf-8", "surrogateescape"))
        path.chmod(int(rest[1], 8) if rest[1:] else 0o644)
    elif kind == "mkdir":
        path.mkdir(exist_ok=True)
        path.chmod(int(rest[0], 8) if rest else 0o755)
    elif kind == "link":
        path.symlink_to(rest[0])
    elif kind == "git":
        git = ["git", "-c", "maintenance.auto=false", "-c", "gc.auto=0"]
        subprocess.run([*git, "init", "-q", "--template=", "-b", "main", str(path)], check=True)
    else:
        raise SetupError(f"no step {kind}")


def scrubbed(data, cwd):
    data = FRAMES.sub(b"", data.replace(os.fsencode(cwd), b"/cwd"))
    data = RANDOM.sub(b"<random>", data)
    for own, shown in IDENTITIES:
        data = data.replace(own, shown)
    for since, then, start in AGES:
        def age(found, since=since, then=then, start=start):
            if start - then <= int(found[1]) <= time.time() - then + 1:
                return b'"age_seconds": "<age since %s>"' % since.encode()
            return found[0]
        data = re.sub(rb'"age_seconds": (\d+)', age, data)

        def days(found, since=since, then=then, start=start):
            if int((start - then) // 86400) <= int(found[1]) <= int((time.time() - then + 1) // 86400):
                return b"age <age since %s>" % since.encode()
            return found[0]
        data = re.sub(rb"\bage (\d+) d\b", days, data)
    if PORTS:
        data = re.sub(rb":%d(?!\d)" % PORTS[0], b":@hub@", data)
    return STAMP.sub(lambda m: m[0] if OWN_STAMP.match(m[0]) else b"<utc-now>", data)


def scrub(cwd):
    for directory, folders, files in os.walk(os.fsencode(cwd)):
        folders[:] = [name for name in folders if name != b".git"]
        for name in files:
            path = os.path.join(directory, name)
            if os.path.islink(path) or not os.access(path, os.R_OK):
                continue
            with open(path, "rb") as handle:
                data = handle.read()
            if scrubbed(data, cwd) != data:
                mode = stat.S_IMODE(os.stat(path).st_mode)
                os.chmod(path, mode | 0o200)
                with open(path, "wb") as handle:
                    handle.write(scrubbed(data, cwd))
                os.chmod(path, mode)


def odd_modes(cwd):
    for directory, folders, files in os.walk(cwd):
        if ".git" in folders:
            folders.remove(".git")
        for name in folders + files:
            path = Path(directory, name)
            mode = path.lstat().st_mode
            usual = (0o755,) if stat.S_ISDIR(mode) else (0o644, 0o755)
            if not stat.S_ISLNK(mode) and stat.S_IMODE(mode) not in usual:
                yield f"{stat.S_IMODE(mode):o} {path.relative_to(cwd).as_posix()}\n"


def install(args):
    """The command, from a copy of the installation."""
    place = Path.cwd() / "installed"
    if args.pythonpath:
        shutil.copytree(args.pythonpath, place)
        return str(place), args.command
    place.mkdir()
    return None, [str(shutil.copy2(args.command[0], place / "workflow-controller")), *args.command[1:]]


def summarize_copies(root):
    """--copies: see above."""
    shutil.rmtree("installed", ignore_errors=True)
    identity = root / "identity.json"
    found = json.loads(identity.read_text("utf-8"))
    if found["interpreter_sys_path"]:
        found |= {"interpreter_executable": "<python>", "interpreter_sys_path": "<python>"}
    identity.write_text(json.dumps(found, indent=2, sort_keys=True) + "\n", "utf-8")
    listed = []
    for path in sorted([*root.glob("binary/*"), *root.glob("source/*"), *root.glob("*/*/*")]):
        listed.append(f"{path.stat().st_mode & 0o777:o} {path.relative_to(root).as_posix()}\n")
    for path in root.glob("*/*/*"):
        if path.name != "SOURCE_PIN.json" and path.parts[-3] in ("binary", "source"):
            shutil.rmtree(path) if path.is_dir() else path.unlink()
    (root / "COPIES").write_text("".join(listed), "utf-8")
    digest = found["tree_digest"]
    for path in root.glob("*/*"):
        if path.name == digest:
            path.rename(path.with_name("<sha256>"))
    for path in root.rglob("*"):
        if path.is_file():
            path.write_text(path.read_text("utf-8").replace(digest, "<sha256>"), "utf-8")


def closing(*numbers):
    def close():
        for number in numbers:
            os.close(number)
    return close if numbers else None


def invoke(args, command, env, cwd):
    out = err = subprocess.PIPE
    opened = []
    if args.full_stdout:
        opened.append(out := open("/dev/full", "wb"))
    if args.full_stderr:
        opened.append(err := open("/dev/full", "wb"))
    if args.closed_stdout:
        reader, writer = os.pipe()
        os.close(reader)
        opened.append(out := os.fdopen(writer, "wb"))
    close = closing(*([1] if args.no_stdout else []), *([2] if args.no_stderr else []))
    done = subprocess.run(command, env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=err, preexec_fn=close)
    for stream in opened:
        stream.close()
    for stream, data in ((sys.stdout, done.stdout), (sys.stderr, done.stderr)):
        stream.flush()
        stream.buffer.write(scrubbed(data or b"", cwd))
        stream.flush()
    return done.returncode if done.returncode >= 0 else 128 - done.returncode


def run(args):
    cwd = Path.cwd()
    port = PORTS[0] if PORTS else None
    env = {**os.environ, "HOME": str(cwd / "user"), "TMPDIR": str(cwd / "tmp"), "COLUMNS": "100"}
    for name in ("user", "tmp"):
        (cwd / name).mkdir(exist_ok=True)
    for parts in args.step:
        step(cwd, json.loads(parts))
    for assignment in args.env:
        name, value = assignment.split("=", 1)
        env[name] = decoded(value).replace("{CWD}", str(cwd)).replace("{PORT}", str(port))
        if "http" in env[name] and not LOOPBACK.match(env[name]):
            raise SetupError(f"{name} names another machine")
    for name in args.unset:
        env.pop(name, None)
    pythonpath, command = install(args) if args.install else (args.pythonpath, args.command)
    if pythonpath:
        env["PYTHONPATH"] = pythonpath
    command = [decoded(word).replace("{CWD}", str(cwd)) for word in command]
    for since in args.age:
        then = datetime.fromisoformat(since.replace("Z", "+00:00")).timestamp()
        AGES.append((since, then, int(time.time()) - 1))
    if args.identity:
        ask_identity(command[:args.program], env)
    status = invoke(args, command, env, cwd)
    for words in args.then:
        words = json.loads(words)
        for stream in (sys.stdout, sys.stderr):
            print("$", *words, file=stream, flush=True)
        status = invoke(args, command[:args.program] + [decoded(word) for word in words], env, cwd)
        print("exit", status, flush=True)
    return status


def ask_identity(command, env):
    """--identity. A program that gives no such answer gets no mask, so its output shows as it is."""
    done = subprocess.run([*command, "--version"], env=env, stdin=subprocess.DEVNULL, capture_output=True)
    found = VERSION.fullmatch(done.stdout)
    if done.returncode == 0 and found:
        version, kind, build = found.groups()
        IDENTITIES.append((b"workflow-controller %s -- %s (%s)" % (version, kind, build),
                           b"workflow-controller <version> -- %s (<build>)" % kind))


def finish(args, seen):
    cwd = Path.cwd()
    for path in args.discard:
        path = cwd / path
        if os.path.lexists(path):
            shutil.rmtree(path) if path.is_dir() and not path.is_symlink() else path.unlink()
    if args.copies:
        summarize_copies(cwd / args.copies)
    modes = sorted(odd_modes(cwd))
    if modes:
        (cwd / "MODES").write_text("".join(modes), "utf-8", "backslashreplace")
    for directory, folders, _ in os.walk(cwd):
        for name in folders:
            path = Path(directory, name)
            if not path.is_symlink():
                path.chmod(0o755)
    if seen is not None:
        (cwd / "SERVER").write_text(seen, "utf-8")
    scrub(cwd)


#: The key that the cases use. It stays where a command shows it, which none may.
KEY = "c23a-made-up"
#: What differs between two test events: the time and the process make their identity.
IDENTITY = re.compile(r"(notifications-test-)[0-9a-f]{64}|(wc-milestone_started-)[0-9a-f]{64}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter,
                                     allow_abbrev=False)
    for name in ("step", "env", "unset", "then", "discard", "age"):
        parser.add_argument(f"--{name}", action="append", default=[])
    for name in ("full-stdout", "full-stderr", "closed-stdout", "no-stdout", "no-stderr", "install", "identity"):
        parser.add_argument(f"--{name}", action="store_true")
    parser.add_argument("--serve", metavar="JSON")
    parser.add_argument("--copies", metavar="ROOT")
    parser.add_argument("--program", type=int, default=1, metavar="N")
    parser.add_argument("--pythonpath", metavar="DIR")
    parser.add_argument("command", nargs="+")
    args = parser.parse_args(argv)
    os.umask(0o022)
    try:
        if args.serve is None:
            status, seen = run(args), None
        else:
            from notify_wrappers import Servers

            with Servers({"hub": json.loads(args.serve)}) as servers:
                PORTS.append(servers.ports["hub"])
                status = run(args)
            seen = servers.blanked(json.dumps(servers.log["hub"], indent=1)) + "\n"
            seen = seen.replace(KEY, "<KEY>")
            seen = IDENTITY.sub(lambda m: f"{m[1] or m[2]}<identity>", seen)
        finish(args, seen)
        return status
    except Exception as exc:  # any failure here must not pass for one of the command
        scene_setup.report(f"{type(exc).__name__}: {exc}")
        return scene_setup.FAILED


if __name__ == "__main__":
    sys.exit(main())
