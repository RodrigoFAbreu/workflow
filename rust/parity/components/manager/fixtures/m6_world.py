#!/usr/bin/env python3
"""The world of an m6-* case: repositories, links and a stand-in git, built the same way for both sides.

    m6_world.py SHIM      the Rust side: stdin is the request; its kwargs.world is built here

The Python side enters `world()` from compatibility_wrappers.py. Both run the call in `w/` of the case's
working directory, with an environment made here, and remove `w/` afterwards. A call that changed
anything in `w/`, `.git` included, leaves WROTE: these functions only read. In the request, `{W}` is
`w/`.

A step is a list; a path is relative to `w/`, and one starting with `b:` is latin-1 for its bytes.
"""
import contextlib
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
import time
from pathlib import Path

#: The stand-in git. It answers as its first matching rule says, else it is the real git with the
#: environment that it was given.
STAND_IN = r'''#!@PYTHON@ -I
import json, os, sys, time
here = os.path.dirname(os.path.abspath(__file__))
setup = json.load(open(os.path.join(here, "rules.json")))
argv = [os.fsencode(a).decode("latin-1") for a in sys.argv[1:]]
env = dict(e.split(b"=", 1) for e in open("/proc/self/environ", "rb").read().split(b"\0") if e)
rule = next((r for r in setup["rules"] if all(word in argv for word in r["when"])), None)
if setup["log"]:
    entry = {"argv": argv, "env": sorted((k + b"=" + v).decode("latin-1") for k, v in env.items())}
    if rule is not None:
        entry["stdin"] = sys.stdin.buffer.read().decode("latin-1")
    with open(setup["log"], "a") as log:
        log.write(json.dumps(entry) + "\n")
if rule is None:
    os.execve(setup["git"], [setup["git"], *sys.argv[1:]], env)
time.sleep(rule.get("sleep", 0))
for name, stream in (("stdout", sys.stdout.buffer), ("stderr", sys.stderr.buffer)):
    stream.write(rule.get(name, "").encode("latin-1"))
    stream.flush()
if "signal" in rule:
    os.kill(os.getpid(), rule["signal"])
sys.exit(rule.get("exit", 0))
'''


def expand(value, world):
    """`{W}` in every string of a request."""
    if isinstance(value, str):
        return value.replace("{W}", world)
    if isinstance(value, list):
        return [expand(item, world) for item in value]
    if isinstance(value, dict):
        return {expand(k, world): expand(v, world) for k, v in value.items()}
    return value


def path_of(text):
    return os.fsdecode(text[2:].encode("latin-1")) if text.startswith("b:") else text


def git(*args, cwd):
    # No tidying in the background: its files come and go while the case looks at the repository.
    quiet = ("-c", "maintenance.auto=false", "-c", "gc.auto=0")
    subprocess.run(["git", *quiet, *args], cwd=cwd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def write(path, data):
    path = Path(path_of(path))
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data.encode("utf-8") if isinstance(data, str) else data)


def step(kind, *args):
    if kind == "write":
        write(*args)
    elif kind == "latin1":
        write(args[0], args[1].encode("latin-1"))
    elif kind == "json":
        write(args[0], json.dumps(args[1]))
    elif kind == "mkdir":
        os.makedirs(path_of(args[0]), exist_ok=True)
    elif kind == "symlink":
        link = path_of(args[1])
        os.makedirs(os.path.dirname(link) or ".", exist_ok=True)
        os.symlink(path_of(args[0]), link)
    elif kind == "rm":
        path = path_of(args[0])
        shutil.rmtree(path) if os.path.isdir(path) and not os.path.islink(path) else os.remove(path)
    elif kind == "chmod":
        # Git compares whole seconds: in the second of the last change it would not see this one.
        time.sleep(max(0, int(os.stat(path_of(args[0])).st_ctime) + 1.05 - time.time()))
        os.chmod(path_of(args[0]), int(args[1], 8))
    elif kind == "git":
        git(*(path_of(a) for a in args[1:]), cwd=path_of(args[0]))
    elif kind == "repo":  # init and one commit of what is there
        where = path_of(args[0])
        os.makedirs(where, exist_ok=True)
        git("init", "-q", "--template=", "-b", "main", cwd=where)
        if len(args) < 2 or args[1] != "empty":
            git("add", "-A", "-f", cwd=where)
            git("commit", "-q", "--allow-empty", "-m", args[1] if len(args) > 1 else "state", cwd=where)
    elif kind == "env":
        if args[1] is None:
            os.environ.pop(args[0], None)
        else:
            os.environb[os.fsencode(args[0])] = os.fsencode(path_of(args[1]))
    elif kind == "standin":
        rules, log = args[0], len(args) > 1 and args[1]
        os.makedirs("bin", exist_ok=True)
        setup = {"rules": rules, "git": shutil.which("git"), "log": log and os.path.abspath("../git.log")}
        write("bin/rules.json", json.dumps(setup))
        write("bin/git", STAND_IN.replace("@PYTHON@", sys.executable))
        os.chmod("bin/git", 0o755)
        os.environ["PATH"] = os.path.abspath("bin")
    else:
        raise ValueError(f"unknown step {kind!r}")


def environment(world, path):
    who = {f"GIT_{who}_{what}": "parity@example.invalid" for who in ("AUTHOR", "COMMITTER")
           for what in ("NAME", "EMAIL")}
    when = {f"GIT_{who}_DATE": "2000-01-01T00:00:00Z" for who in ("AUTHOR", "COMMITTER")}
    return who | when | {
        "PATH": path, "HOME": f"{world}/home", "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8", "TZ": "UTC",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": f"{world}/gitconfig",
        "GIT_CEILING_DIRECTORIES": os.path.dirname(os.path.dirname(world))}


def digests(world):
    found = {}
    for directory, folders, files in os.walk(world):
        for name in folders + files:
            path = os.path.join(directory, name)
            mode = os.lstat(path).st_mode
            if stat.S_ISLNK(mode):
                found[path] = os.readlink(path)
            elif stat.S_ISREG(mode):
                found[path] = (mode, hashlib.sha256(Path(path).read_bytes()).hexdigest()
                               if mode & 0o400 else "")
            else:
                found[path] = mode
    return found


def remove(world):
    for directory, folders, _ in os.walk(world):
        for name in folders:
            path = os.path.join(directory, name)
            if not os.path.islink(path):
                os.chmod(path, 0o755)
    shutil.rmtree(world)


@contextlib.contextmanager
def world(steps):
    """Yields `w/` once `steps` are built, with the process in it (or in the directory of a last
    "cwd" step); leaves everything as it was."""
    case = os.getcwd()
    root = os.path.realpath(case) + "/w"
    old_environment, old_umask = dict(os.environb), os.umask(0o022)
    try:
        os.mkdir(root)
        os.chdir(root)
        os.environ.clear()
        os.environ.update(environment(root, os.fsdecode(old_environment[b"PATH"])))
        write("home/.keep", "")
        write("gitconfig", "")
        inside = "."
        for kind, *args in expand(steps, root):
            if kind == "cwd":
                inside = args[0]
            else:
                step(kind, *args)
        os.chdir(inside)
        before = digests(root)
        yield root
        after = digests(root)
        changed = sorted(p[len(root) + 1:] for p in before.keys() | after.keys() if before.get(p) != after.get(p))
        if changed:
            write(f"{case}/WROTE", "".join(f"{p}\n" for p in changed))
    finally:
        os.chdir(case)
        if os.path.isdir(root):
            remove(root)
        os.environb.clear()
        os.environb.update(old_environment)
        os.umask(old_umask)


def main(argv):
    request = json.loads(sys.stdin.read())
    steps = request["kwargs"].pop("world")
    with world(steps) as root:
        done = subprocess.run([argv[0]], input=json.dumps(expand(request, root)).encode("utf-8"),
                              stdout=subprocess.PIPE)
    sys.stdout.buffer.write(done.stdout)
    return done.returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
