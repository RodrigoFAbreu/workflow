#!/usr/bin/env python3
"""Scripted stand-ins for the `claude`, `codex` and `gh` commands. They connect nowhere.

    fake_cli.py run SCENARIO LOG -- COMMAND [ARG ...]

runs COMMAND with all three fakes first on PATH, so that a real one is never started, and
exits with its status. A case uses this as the start of both its argvs.

SCENARIO is a JSON object from command name to a list of replies. An invocation takes the
first reply not used yet whose `args` are its leading arguments. A reply's keys, all optional:

    args         leading arguments to match (default [], any call)
    repeat       true: the reply is never used up
    stdout       text to print, or {"file": path relative to the scenario}
    stderr       the same, for stderr
    exit         the exit status (default 0)
    read_stdin   false: do not read stdin, for a caller that keeps the pipe open

LOG gets one JSON line per invocation: `cli`, `argv`, `env` (the sorted variable NAMES, never
a value), `stdin_sha256` (null when not read) and `reply` (its index, null for none). It is
part of the case's result when it lies in the working directory.

A call no reply covers prints SETUP-FAILED and exits 97, and so does `run` afterwards, or at
once for a bad scenario: the harness refuses to record such a run. A fake ends itself after LIFETIME seconds.
"""
import fcntl
import hashlib
import json
import os
import signal
import subprocess
import sys
import tempfile
from pathlib import Path

CLIS = ("claude", "codex", "gh")
KEYS = {"args", "repeat", "stdout", "stderr", "exit", "read_stdin"}
UNSCRIPTED = 97
LIFETIME = 60

WRAPPER = """#!{python} -I
import runpy, sys
sys.argv[1:1] = {arguments!r}
runpy.run_path({script!r}, run_name="__main__")
"""


def load(scenario):
    replies = json.loads(scenario.read_text("utf-8"))
    if not isinstance(replies, dict) or not replies.keys() <= set(CLIS):
        raise ValueError(f"{scenario}: expected an object with keys from {CLIS}")
    for name, entries in replies.items():
        for entry in entries:
            if not isinstance(entry, dict) or not entry.keys() <= KEYS:
                raise ValueError(f"{scenario}: a reply of {name} has keys outside {sorted(KEYS)}")
    return replies


def install(directory, scenario, log):
    """Write the three commands into `directory`."""
    for name in CLIS:
        command = Path(directory) / name
        command.write_text(WRAPPER.format(
            python=sys.executable, script=str(Path(__file__).resolve()),
            arguments=["call", name, str(Path(scenario).resolve()), str(Path(log).resolve())]), "utf-8")
        command.chmod(0o755)


def environment_names():
    """The names the caller passed. Python itself may add LC_CTYPE to os.environ (PEP 538)."""
    try:
        block = Path("/proc/self/environ").read_bytes()
    except OSError:  # not Linux
        return sorted(os.environ)
    return sorted(os.fsdecode(item.split(b"=", 1)[0]) for item in block.split(b"\0") if item)


def choose(replies, argv, used):
    for index, reply in enumerate(replies):
        args = reply.get("args", [])
        if argv[:len(args)] == args and (reply.get("repeat") or index not in used):
            return index
    return None


def logged(stream):
    stream.seek(0)
    return [json.loads(line) for line in stream]


def body(scenario, text):
    return (scenario.parent / text["file"]).read_bytes() if isinstance(text, dict) else text.encode("utf-8")


def call(name, scenario, log, argv):
    signal.alarm(LIFETIME)
    replies = load(scenario).get(name, [])
    with log.open("a+", encoding="utf-8") as stream:
        fcntl.flock(stream, fcntl.LOCK_EX)  # two workers may call at once
        index = choose(replies, argv, {row["reply"] for row in logged(stream) if row["cli"] == name})
        reply = {} if index is None else replies[index]
        read = index is not None and reply.get("read_stdin", True)
        digest = hashlib.sha256(sys.stdin.buffer.read()).hexdigest() if read else None
        stream.write(json.dumps({"cli": name, "argv": argv, "env": environment_names(),
                                 "stdin_sha256": digest, "reply": index}) + "\n")
    if index is None:
        print(f"SETUP-FAILED: no scripted reply for {name} {argv}", file=sys.stderr)
        return UNSCRIPTED
    for stream, key in ((sys.stdout, "stdout"), (sys.stderr, "stderr")):
        stream.buffer.write(body(scenario, reply.get(key, "")))
        stream.buffer.flush()
    return reply.get("exit", 0)


def run(scenario, log, command):
    try:
        load(scenario)
    except (OSError, ValueError) as exc:
        print(f"SETUP-FAILED: {exc}", file=sys.stderr)
        return UNSCRIPTED
    log.touch()
    with tempfile.TemporaryDirectory(prefix="fake-cli-") as directory:
        install(directory, scenario, log)
        env = dict(os.environ, PATH=os.pathsep.join([directory, os.environ.get("PATH", os.defpath)]))
        status = subprocess.run(command, env=env).returncode
    with log.open(encoding="utf-8") as stream:
        if any(row["reply"] is None for row in logged(stream)):
            print("SETUP-FAILED: a command was called without a scripted reply", file=sys.stderr)
            return UNSCRIPTED
    return status if status >= 0 else 128 - status


def main(argv):
    if len(argv) >= 4 and argv[0] == "call":
        return call(argv[1], Path(argv[2]), Path(argv[3]), argv[4:])
    if len(argv) >= 5 and argv[0] == "run" and argv[3] == "--":
        return run(Path(argv[1]), Path(argv[2]), argv[4:])
    print("usage: fake_cli.py run SCENARIO LOG -- COMMAND [ARG ...]", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
