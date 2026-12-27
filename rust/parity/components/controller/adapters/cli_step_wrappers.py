#!/usr/bin/env python3
"""The cases of the commands `step` and `run` (`c23d-*`).

    cli_step_wrappers.py SCENE [--pythonpath DIR] -- PROGRAM [ARG ...]

It is `cli_target_wrappers.py`, whose docstring has the fields of SCENE, with a worker: `claude` is the script that `claude`
of PATH runs, with the functions of CLAUDE in `job_step_wrappers.py`. `work/log` has what a worker was given, and is shown at
the end, with the calls of the Workflow; `$root/work/n` counts the workers.

"codex" is what the reviewer Codex runs, with the functions of the programs of `c17d-codex`; the Workflow
then answers what a review asks it too.

The commands make their own ids. `<ID n>` is the n-th one, in the order in which the runs and their jobs began, and the
files are shown in this order too. What the supervision of a worker sees is not the same in two runs, so its events are not
shown, nor the numbers of the events.
"""
import hashlib
import json
import os
import re
import signal
import subprocess
import sys
import time
from pathlib import Path

import contract_wrappers as base
import cli_target_wrappers as views
import functional_wrappers as shared
import job_external_wrappers as external
import job_resume_wrappers as resumed
import job_step_wrappers as steps

ID = re.compile(r"\b\d{8}T\d{6}Z-[0-9a-f]{8}\b")
#: What a file says about a run, and about several.
RUN = r'"<ID \d+>": \{[^{}]*\}'
RUNS = re.compile(f"{RUN}(?:, {RUN})+")
#: Counts the workers before one says anything.
COUNT = 'n=$(($(cat "$here/n" 2>/dev/null || echo 0) + 1)); echo $n > "$here/n"\n'
#: Every process that a command leaves has it in its environment, or the id of its job.
MARK = "C23D_SCENE"

READING = """
import json, os, sys, time
percent, left, provider = float(sys.argv[1]), int(sys.argv[2]), (sys.argv[3:] or ["claude"])[0]
clock = "clock/now"
at, path = int(float(open(clock).read()) if os.path.exists(clock) else time.time()), "rt/usage.json"
record = json.load(open(path)) if os.path.exists(path) else {
    "version": 2, "readings": {}, "reservations": {}, "lapsed": {}, "ledger": [], "settled": {}, "spend": {"run": {}, "repository": {}}}
record["readings"][provider] = {"five_hour": {
    "percent": percent, "resets_at": left if left > 1e9 else at + left, "observed_at": at, "source": "stream", "provider": provider,
    "window": "five_hour"}}
with open(path + ".new", "w") as file:
    file.write(json.dumps(record, indent=2, sort_keys=True) + "\\n")
os.rename(path + ".new", path)
"""


class Scene(views.Scene):
    def build(self, command):
        """`reading.py PERCENT SECONDS [PROVIDER]` writes a reading of the five-hour window, which ends then.
        `clock/now` is the time when it is there: the folder of `cli_usage_clock.py`."""
        self.ids, self.names["$mark"] = {}, f"c23d-{os.urandom(8).hex()}"
        super().build(command)
        changed = subprocess.run(["git", "-C", str(self.repo), "diff", "--quiet"], capture_output=True)
        if changed.returncode:
            # Else Git writes the index again as long as it is of the second in which such a file was committed.
            time.sleep(1.1)
        shared.act(self.root, {"write": "reading.py", "text": READING})
        if self.run.get("codex"):
            for action in json.loads(external.PROGRAMS.read_text("utf-8"))["files"]:
                if action.get("write", "").startswith("bin/"):
                    shared.act(self.root, action)
            shared.act(self.root, {"write": "bin/run", "text": self.run["codex"]})
            flow = json.loads((self.root / "flow.json").read_text("utf-8"))
            (self.root / "flow.json").write_text(json.dumps({**external.FLOW, **flow}), "utf-8")
        if "claude" in self.run:
            shared.act(self.root, {"write": "work/claude", "text": steps.CLAUDE, "mode": "755"})
            shared.act(self.root, {"write": "work/run", "text": COUNT + self.fill(self.run["claude"])})
            shared.act(self.root, {"write": "bin/claude", "text": f'#!/bin/sh\nexec {self.root}/work/claude "$@"\n', "mode": "755"})

    def env(self, more):
        return super().env({MARK: "$mark", **more})

    def begun(self, side):
        if "claude" in self.run:
            (self.root / "work/side").write_text(f"{side.pid}\n")

    def command(self, program, pythonpath, call):
        done = super().command(program, pythonpath, call)
        self.number()
        return done

    def number(self):
        """Gives the new ids their numbers."""
        def events(log):
            lines = log.read_text("utf-8", "replace").splitlines() if log.is_file() else []
            return [event for event in map(resumed._json, lines) if isinstance(event, dict)]
        runs = [path for path in self.runtime.glob("runs/*.json") if ID.fullmatch(path.stem) and path.stem not in self.ids]
        for path in sorted(runs, key=lambda path: path.stat().st_mtime_ns):
            told = [path.stem] + [str(event.get("job_id")) for event in events(path.with_suffix("") / "events.jsonl")]
            for name in told:
                if ID.fullmatch(name):
                    self.ids.setdefault(name, f"<ID {len(self.ids) + 1}>")

    def order(self, name):
        name = ID.sub(lambda found: self.ids.get(found[0], "<ID>"), name)
        # Two runs of one second are sorted by a random word.
        return RUNS.sub(lambda found: ", ".join(sorted(re.findall(RUN, found[0]))), name)

    def shown(self, lines):
        for name in ("flow.log", "work/log"):
            log = self.root / name
            lines += [f"{name.split('.')[0]} {line}" for line in log.read_text("utf-8").splitlines()] if log.exists() else []
        out, known = [], {}
        for line in steps.without_ids(lines):
            if steps.is_supervision(line):
                continue
            # A long value that the line of this name before had too is not told again.
            key, _, value = views.times(self.masked(line), 0).partition(": ")
            is_known = len(line) > 160 and re.fullmatch(r" *\w+", key) and known.get(key) == value
            known[key] = value or known.get(key)
            out.append(f"{key}: as before" if is_known else line)
        return in_order(out) if self.run.get("clock") else out

    def masked(self, text):
        # The Controller can start in the same tick as a process of the scene.
        text = re.sub(r'^( *controller_process: .*"start_ticks": )\d+', r"\1<N>", text)
        text = re.sub(r"^( *controller_runtime: )\{.*", r"\1<RUNTIME>", steps.settled(super().masked(self.order(text))))
        text = re.sub(r"^( *controller_settings: )(\{.*)", lambda found: found[1] + in_short(found[2]), text)
        text = re.sub(r"^( *controller_source_tree_digest: ).*", r"\1<RUNTIME>", text)
        text = re.sub(r"\b20(?!26-01-02|[3-9]|1)\d\d-\d\d-\d\d \d\d:\d\d:\d\d\b", "<LOCAL TIME>", text)
        text = re.sub(r"\b((?:wall|job|worker) )\d+ s\b", r"\1<AGE>", text)
        text = re.sub(r"\b[0-9a-f]{32}\b", "<TOKEN>", re.sub(r'("decided_ns": )\d+', r"\1<N>", text))
        return re.sub(r'((?:event_seq|(?<=\W)seq)"?: )\d+', r"\1<N>", text)

    def end(self):
        """Ends what the jobs of this scene left: it has the random mark of the scene, or the random id of a job."""
        jobs = [path.stem for path in self.runtime.glob("jobs/*.json") if ID.fullmatch(path.stem)]
        marks = [mark.encode("ascii") for mark in [self.names["$mark"], *jobs]]
        for number in filter(str.isdigit, os.listdir("/proc")):
            try:
                words = Path(f"/proc/{number}/environ").read_bytes() + Path(f"/proc/{number}/cmdline").read_bytes()
                if any(mark in words for mark in marks):
                    os.kill(int(number), signal.SIGKILL)
            except OSError:
                pass
        super().end()


def in_order(lines):
    """The display of a run, without its times. It reads three logs, of which none waits for another, so each is shown alone."""
    kinds = ["run", "job", "worker"]
    shown = re.compile(r"(stderr )\d\d:\d\d:\d\d ((run|job|worker) .*)")
    out, block = [], []
    for line in [*lines, ""]:
        if found := shown.fullmatch(line):
            if not re.search(r"^job +job \S+ worker (STARTING|RUNNING|ENDING|ENDED)", found[2]):
                block.append((kinds.index(found[3]), found[1] + found[2]))
        else:
            out += [text for _kind, text in sorted(block, key=lambda item: item[0])] + [line]
            block = []
    return out[:-1]


def in_short(block):
    """The settings of a record: what is not as the Controller has it, and a digest of the rest."""
    block = json.loads(block)
    kept = {key: block["values"][key] for key, source in block["sources"].items() if source not in ("file", "default")}
    text = json.dumps([block["values"], block["sources"]], sort_keys=True)
    return json.dumps({"path": block["path"], "not from the file": kept, "digest": hashlib.sha256(text.encode()).hexdigest()[:16]})


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(views.main, sys.argv[1:], Scene)
