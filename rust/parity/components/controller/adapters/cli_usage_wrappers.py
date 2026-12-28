#!/usr/bin/env python3
"""The cases of the command `usage` (`c23c-*`).

    cli_usage_wrappers.py SCENE [--pythonpath DIR] -- PROGRAM [ARG ...]

It runs whole commands in the scenes of `cli_target_wrappers.py`, whose docstring has the fields of SCENE. A run has besides

    now      the time of the usage budget when the run starts, `NOW` when it is not stated; null: the clock of the machine
    fakes    {"claude": ANSWERS, "codex": ANSWERS}: the programs that `--refresh` starts, as `usage_probe_wrappers.py` makes
             them; the answers are by the kind of the call: "-p", "app-server", "exec"
    hub      true: a SignalHub on this machine and a login for it. What it was sent is shown after each call

and a call may be {"later": SECONDS}, which sets the clock forward, or {"pauses": true}, which shows the pauses since the
last time: how many there were of each length. {"sh": SCRIPT, "changes": true} also shows which files the script changed.

`$token1`, `$token2`, ... are the random tokens in the order in which they were made; the output has `<TOKEN 1>`, and `<TOKEN 1..>`
for the first eight characters. The script `./controller ARG ...` runs PROGRAM as a call does, for a script of the scene. The
folder `clock` is the one of `cli_usage_clock.py`.
"""
import json
import re
import shlex
import sys
import time
from datetime import datetime
from pathlib import Path

import cli_target_wrappers as commands
import functional_wrappers as shared
import job_external_wrappers as external
import job_resume_wrappers as resumed
import notify_wrappers
import usage_probe_wrappers as probes
from git_settings import NO_TIDYING

#: A script of the case starts the Controller without the settings of such a script.
UNSET = f"unset {' '.join(NO_TIDYING)}"

NOW = 1767323045.0
KEY = "c23c-made-up"
PROGRAM = {}
TOKEN = re.compile(r"\b[0-9a-f]{32}\b")
#: The identity of a notice about one reservation is made of its random token.
IDENTITY = re.compile(r"(wc-usage_(?:released|resumed|reservation_expired)-\S*?)[0-9a-f]{64}")
SYSTEM = ("/etc/codex", "/etc/claude-code")


class Scene(commands.Scene):
    def build(self, command):
        self.tokens, self.servers, self.told = [], None, 0
        super().build(command)
        for place in SYSTEM:
            if Path(place).exists():
                raise SystemExit(f"{place} is there: the probes would read it")
        clock = self.root / "clock"
        clock.mkdir()
        now = self.run.get("now", NOW)
        if now is not None:
            (clock / "now").write_text(repr(now), "utf-8")
        env = self.env({})
        words = [*PROGRAM["words"], "--runtime-dir", str(self.runtime)]
        lines = [f"export {name}={shlex.quote(value)}" for name, value in env.items()]
        text = "\n".join(["#!/bin/sh", UNSET, *lines, f"exec {shlex.join(words)} \"$@\""]) + "\n"
        shared.act(self.root, {"write": "controller", "text": text, "mode": "755"})
        if "fakes" in self.run:
            self.fakes()
        if self.run.get("hub"):
            self.servers = notify_wrappers.Servers({"hub": ["hub"] * 20}).__enter__()
            url = f"http://127.0.0.1:{self.servers.ports['hub']}\n"
            shared.act(self.root, {"write": "home/.config/signalhub/url", "text": url})
            shared.act(self.root, {"write": "home/.config/signalhub/api-key", "text": KEY + "\n", "mode": "600"})

    def fakes(self):
        kinds = {kind: answer for answers in self.run["fakes"].values() for kind, answer in answers.items()}
        (self.root / "program.json").write_text(json.dumps(self.fill(kinds)), "utf-8")
        shared.act(self.root, {"link": "bin/python3", "to": sys.executable})
        fake = Path(probes.__file__).resolve()
        for name in self.run["fakes"]:
            text = f"#!/usr/bin/env python3\nimport runpy\nraise SystemExit(runpy.run_path({str(fake)!r})['fake']())\n"
            shared.act(self.root, {"write": f"bin/{name}", "text": text, "mode": "755"})
        # Made up, and different from what any login has.
        shared.act(self.root, {"write": "home/.codex/auth.json", "text": f'{{"{KEY}":"codex"}}', "mode": "600"})
        shared.act(self.root, {"write": "home/.claude/.credentials.json", "text": f'{{"{KEY}":"claude"}}', "mode": "600"})

    def end(self):
        if self.servers is not None:
            self.servers.__exit__()
        super().end()

    def env(self, more):
        clock = {} if self.run.get("now", NOW) is None else {"WORKFLOW_CONTROLLER_PARITY_CLOCK": "$root/clock"}
        python = PROGRAM["python"]
        python = {**python, "PYTHONPYCACHEPREFIX": str(self.root.parent / "compiled")} if python else {}
        return super().env({**python, **clock, **more})

    def begun(self, side):
        # For `when` and `then`: the process of the command that runs.
        self.names["$pid:command"] = str(side.pid)
        super().begun(side)

    def command(self, program, pythonpath, call):
        status, answer, errors = super().command(program, pythonpath, call)
        for text in (answer, errors):
            self.learn(text.decode("utf-8", "replace"))
        return status, answer, errors

    def learn(self, text):
        record = self.runtime / "usage.json"
        text += record.read_text("utf-8", "replace") if record.is_file() else ""
        for token in TOKEN.findall(text):
            if token not in self.tokens and token not in json.dumps(self.run):
                self.tokens.append(token)
                self.names[f"$token{len(self.tokens)}"] = token

    def masked(self, text):
        for number, token in enumerate(self.tokens, 1):
            text = text.replace(token, f"<TOKEN {number}>")
            text = re.sub(rf"\b{token[:8]}\b", f"<TOKEN {number}..>", text)
        text = re.sub(r"(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d) UTC \(epoch (\d+)\)", self.local, text)
        text = re.sub(r"(usage-probe/(?:claude|codex)-)[0-9a-f]{12}", r"\1<RANDOM>", text)
        return super().masked(text)

    def local(self, found):
        """A time of this run, once the two forms of it agree."""
        at = datetime.fromisoformat(f"{found[1]}+00:00").timestamp()
        return "<LOCAL NOW>" if at == int(found[2]) and PROGRAM["start"] <= at <= time.time() else found[0]

    def requests(self):
        """What the hub was sent since the last time."""
        if self.servers is None:
            return []
        entries = [entry for entry in self.servers.log["hub"] if isinstance(entry, list)]
        fresh, self.told = entries[self.told:], len(entries)
        out = []
        for first, headers, body in fresh:
            known = "with the key" if headers.get("authorization") == f"Bearer {KEY}" else "WITHOUT THE KEY"
            identity = IDENTITY.sub(r"\1<HASH>", headers.get("idempotency-key", ""))
            out += [f"hub {first} {known} {identity}", f"hub {body}"]
        return out


def in_order(lines):
    """Random tokens have a random place among the others."""
    out, block = [], []
    for line in [*lines, None]:
        if line is not None and re.match(r"   (?:reservations|lapsed|settled)\.", line):
            block.append(line)
            continue
        out += [*sorted(block), *([line] if line is not None else [])]
        block = []
    return out


def later(scene, seconds):
    path = scene.root / "clock/now"
    path.write_text(repr(float(path.read_text("utf-8")) + seconds), "utf-8")
    return [f"$ {seconds} seconds later"]


def pauses(scene):
    path = scene.root / "clock/pauses"
    made = path.read_text("utf-8").split() if path.exists() else []
    path.unlink(missing_ok=True)
    return [f"{made.count(length)} pauses of {length}" for length in sorted(set(made), key=float)] or ["no pause"]


def perform(root, common, stated, program, pythonpath, scene_of):
    python = {"PYTHONPATH": pythonpath} if pythonpath else {}
    PROGRAM.update(words=program, python=python, start=int(time.time()) - 1)
    out = [f"== {stated['note']}"]
    scene = scene_of(root, common, stated, None)
    try:
        for process in scene.processes.values():
            process.ticks = resumed._ticks(process)
        for call in scene.run["calls"]:
            call = {"args": call} if isinstance(call, list) else call
            if "later" in call:
                out += later(scene, call["later"])
                continue
            if "pauses" in call:
                out += pauses(scene)
                continue
            before = commands.snapshot(scene)
            if "sh" in call:
                shown = external.shell(scene.root, scene.fill(call["sh"]))
                scene.learn(shown)
                out += [f"$ {call['sh']}", *shown.splitlines()]
            else:
                status, answer, errors = scene.command(program, pythonpath, call)
                how = "".join(f" ({key} {call[key]})" for key in ("cwd", "stdout", "env", "then") if key in call)
                out.append(f"$ {' '.join(call['args'])}{how}")
                errors = commands.resumed_text(errors)
                # Rust prints no traceback for a Ctrl-C (D-034).
                errors = re.sub(r"(?m)^Traceback \(most recent call last\):\n(?:[ \t].*\n)+KeyboardInterrupt\n", "", errors)
                errors = re.sub(r"(?m)^Traceback \(most recent call last\):\n(?:[ \t].*\n)+(?:[a-z_]+\.)*(?=[A-Z])", "", errors)
                out += commands.resumed_text(answer).splitlines()
                out += [*(f"stderr {line}" for line in errors.splitlines()), f"exit {status}"]
            if "sh" not in call or call.get("changes"):
                out += commands.changed(before, commands.snapshot(scene), scene.order)
            out += scene.requests()
        out += scene.alive()
        started = scene.root / "started"
        out += [f"started {line}" for line in started.read_text("utf-8").splitlines()] if started.exists() else []
        return in_order(commands.times(scene.masked(line), PROGRAM["start"]) for line in out)
    finally:
        scene.end()


if __name__ == "__main__":
    import scene_setup

    commands.perform = perform
    scene_setup.run(commands.main, sys.argv[1:], Scene)
