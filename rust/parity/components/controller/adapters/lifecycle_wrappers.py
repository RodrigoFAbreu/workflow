#!/usr/bin/env python3
"""The cases of whole lifecycles (`c24a2-*`): many commands, one after the other, in one target.

    lifecycle_wrappers.py SCENE [--pythonpath DIR] -- PROGRAM [ARG ...]

It is `cli_step_wrappers.py`, whose docstring has the fields of SCENE, and a run can also have

    branch   ACTIONs of `trunk_wrappers.py`: `repo` is then a clone of the bare repository `origin.git`, with the Workflow of
             the scene, and `git` and `gh` of PATH are the recording programs of `release_wrappers.py`. GitHub is the model of
             `branch_wrappers.py`, whose pull requests are in `forge.json`. `on` has rules for these programs; a rule with
             "signal": "INT" sends that signal to the command of the call before it answers, and "hang": SECONDS keeps the
             program there meanwhile
    stops    "before" or "after": each `step` is run until it is not killed any more. It is killed at each `git` and each `gh`
             that it starts before it has a job, before that program does anything or after it did everything, once for each
             such place; `lifecycle_stops.py` has what a place is. The output has one line for each kill and then the step that
             was not killed. A call with "stops": false runs once and is not killed
    real     {"policy": POLICY or null}: `repo` has the scripts of Workflow 2.29.22 and the item `wi-1` with a plan and its
             bundle, as `review_recorder_fixture.py` makes it, and POLICY as `docs/ai-workflow/GATE_POLICY.json`, not
             committed. The Workflow of the scene decides nothing then. `$root/effect NAME [ARG ...]` does what a worker or
             a person does, with the functions of that Workflow: the effects of `lifecycle_effects.py`
    hub      true: a SignalHub on this machine and a login for it. What it was sent is shown after each command

and a call can have, beside "args" or alone, in this order:

    act      ACTIONs that happen first: what a person does in the repository, in the remote and at GitHub
    on       rules for the recording programs, for this command alone
    during   [{"when": SCRIPT, "act": [ACTION, ...] or "then": SCRIPT or "INT"}, ...]: what happens while the command runs,
             one after the other, each once its script succeeds. With "follow": SCRIPT a `follow repo` of the same program
             starts then, writes to the file `follower`, and is killed by its pid once SCRIPT succeeds
    flow     what the Workflow answers from now on, by operation, as in the scene. The last answer of a list stays
    claude   the script of the workers from now on

A worker has `commit MESSAGE`, which commits every change at a time of its own, and `state JSON`, which writes the state of
the Workflow. After each command of a run with a branch the output has where HEAD is, and every `gh` and every `git` that
moves a branch or talks to the remote, also those of the worker; with "seen": "all" in the run, every process. The files below `repo/.git` are not shown: at the end the
output has the refs of both repositories and the pull requests instead. `$NAME` is the commit that an ACTION named, and
`$run` in the arguments of a command is the newest run. A record that a command wrote again is shown without its times.
"""
import json
import marshal
import os
import re
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path
from unittest import mock

import contract_wrappers as base
import cli_step_wrappers as steps
import cli_target_wrappers as views
import functional_wrappers as shared
import job_external_wrappers as external
import job_resume_wrappers as resumed
import lifecycle_effects as effects
import notify_wrappers
import quick_git
import git_settings
import release_recorder
import release_wrappers as release
import review_recorder_fixture as fixture
import trunk_wrappers as trunk

KEY = "c24a2-made-up"
#: When the target of a real Workflow was made, and its commits.
BUILT = "2026-11-07T08:00:00Z"
#: `effect NAME [ARG ...]`: one effect of `lifecycle_effects.py` in the repository. Each has a minute of its own, which is
#: the argument NOW and the date of its commits.
EFFECT = """#!/bin/sh
here=$(cd "${0%/*}" && pwd)
n=$(($(cat "$here/effects/n" 2>/dev/null || echo 0) + 1)); echo $n > "$here/effects/n"
now=$(printf '2026-11-07T%02d:%02d:00Z' $((10 + n / 60)) $((n % 60)))
name=$1; shift
for word do shift; [ "$word" = NOW ] && word=$now; set -- "$@" "$word"; done
cd "$here/repo" && PYTHONDONTWRITEBYTECODE=1 GIT_AUTHOR_DATE=$now GIT_COMMITTER_DATE=$now exec @PYTHON@ -B -E -s "$here/effects/$name.py" "$@"
"""
#: The Git commands of a side that are shown.
MOVES = ("push", "fetch", "pull", "ls-remote", "switch", "checkout", "merge", "rebase", "reset", "branch", "commit", "tag")
HELPERS = """state() { printf '%s\\n' "$1" > docs/ai-workflow/WORKFLOW_STATE.json; }
commit() { git add -A && GIT_AUTHOR_DATE="$((946700000 + 60 * n)) +0000" GIT_COMMITTER_DATE="$((946700000 + 60 * n)) +0000" \\
    GIT_AUTHOR_NAME=Nobody GIT_AUTHOR_EMAIL=nobody@example.invalid GIT_COMMITTER_NAME=Nobody \\
    GIT_COMMITTER_EMAIL=nobody@example.invalid git commit -q --allow-empty --no-verify --cleanup=verbatim -m "$1"; }
"""


class Scene(steps.Scene):
    trunk, during, servers, told = None, (), None, 0
    #: How the followers of the command ended, and how to start one.
    watched, start = (), None

    def build(self, command):
        super().build(command)
        if self.run.get("branch") is not None:
            self.branch(self.run["branch"])
        if self.run.get("real") is not None:
            self.real(self.run["real"])
        if "claude" in self.run:
            self.worker(self.run["claude"])
        if self.run.get("hub"):
            self.servers = notify_wrappers.Servers({"hub": ["hub"] * 50}).__enter__()
            self.write({"home/.config/signalhub/url": f"http://127.0.0.1:{self.servers.ports['hub']}\n"})
            shared.act(self.root, {"write": "home/.config/signalhub/api-key", "text": KEY + "\n", "mode": "600"})

    def end(self):
        if self.servers is not None:
            self.servers.__exit__()
        super().end()

    def requests(self):
        """What the hub was sent since the last time."""
        if self.servers is None:
            return []
        entries = [entry for entry in self.servers.log["hub"] if isinstance(entry, list)]
        fresh, self.told = entries[self.told:], len(entries)
        out = []
        for first, headers, body in fresh:
            known = "with the key" if headers.get("authorization") == f"Bearer {KEY}" else "WITHOUT THE KEY"
            out += [f"hub {first} {known} {headers.get('idempotency-key', '')}", f"hub {body}"]
        return out

    def branch(self, actions):
        root = self.root
        kept = {path.name: (path.read_bytes(), path.stat().st_mode) for path in (root / "bin").iterdir()}
        shutil.rmtree(root / "repo")
        (root / "runtime").symlink_to("rt")
        self.trunk = scene = trunk.Scene(root, shutil.which("git"), {"root": str(root)})
        scene.start()
        for key, value in (("user.name", "Nobody"), ("user.email", "nobody@example.invalid"), ("maintenance.auto", "false"),
                           ("gc.auto", "0")):
            scene.git("repo", "config", key, value)
        installed = {"schema_version": 1, "workflow_version": "2.12.0", "profile": "runtime",
                     "managed": {resumed.SCRIPT: {"sha256": self.names["$digest"]}}}
        self.write({"repo/.workflow-manager/installation.json": installed, "repo/.git/info/exclude": ".workflow-manager/\n"})
        scene.act({"commit": "repo", "as": "workflow", "message": "Workflow\n", "files": {
            resumed.SCRIPT: resumed.WORKFLOW, trunk.branch_wrappers.STATE: json.dumps({
                "schema_version": 1, "active_work_item_id": None, "work_items": {}}) + "\n"}})
        scene.git("repo", "push", "-q", "origin", "main")
        self.act(actions)
        release.install(scene, None, str(root.parent / "compiled"))
        for name in ("tool", "sleep"):
            (root / "bin" / name).unlink()
        for name, (data, mode) in kept.items():
            if name not in release.PROGRAMS:
                (root / "bin" / name).write_bytes(data)
                (root / "bin" / name).chmod(mode & 0o777)
        quick_git.install(root, scene.real, MOVES, bool(self.run.get("stops")))
        self.control()
        self.names["$head"] = external.shell(root, "git -C repo rev-parse HEAD").strip()

    def real(self, stated):
        """The repository becomes one with the scripts of Workflow 2.29.22, whose item `wi-1` has a plan and its bundle."""
        root = self.root
        shutil.rmtree(root / "repo")
        with mock.patch.dict(os.environ, {"GIT_AUTHOR_DATE": BUILT, "GIT_COMMITTER_DATE": BUILT, "PYTHONDONTWRITEBYTECODE": "1"}):
            fixture.build(root / "repo", Path(__file__).resolve().parent.parent / "fixtures/workflow-2.29.22-scripts.tar.gz", "plan")
        if stated.get("policy") is not None:
            self.write({"repo/docs/ai-workflow/GATE_POLICY.json": stated["policy"]})
        for name, code in effects.EFFECTS.items():
            shared.act(root, {"write": f"effects/{name}.py", "text": effects.PRELUDE + code})
        shared.act(root, {"write": "effect", "text": EFFECT.replace("@PYTHON@", sys.executable), "mode": "755"})
        self.names["$head"] = external.shell(root, "git -C repo rev-parse HEAD").strip()

    def control(self, rules=None, kill=None):
        scene, own = self.trunk, self.env({})
        rules = self.run.get("on", []) if rules is None else rules
        every = [{"at": [program], "every": True} for program in ("git", "gh")] if kill else []
        quick_git.loud(self.root, self.run.get("seen") == "all", rules)
        (self.root / "control").write_bytes(marshal.dumps({
            "real": scene.real, "root": str(self.root), "log": str(self.root / "calls.log"), "env": own, "names": scene.names,
            "on": every + scene.fill(rules) + scene.RULES, "stop": None, "builds": 0, "kill": kill,
            "module": "lifecycle_stops" if kill or any("signal" in rule for rule in rules) else scene.MODULE,
            "watch": None}))

    def act(self, actions):
        for action in actions:
            self.trunk.act(action)
        self.names.update({f"${name}": value for name, value in self.trunk.names.items() if name != "root"})

    def started(self):
        log = self.root / "work/log"
        return log.read_bytes() if log.exists() else b""

    def worker(self, script):
        shared.act(self.root, {"write": "work/run", "text": steps.COUNT + HELPERS + self.fill(script)})

    def flow(self, stated):
        """The answers from now on: those that were given before stand for what was asked so far."""
        path, log = self.root / "flow.json", self.root / "flow.log"
        flow = json.loads(path.read_text("utf-8"))
        asked = [json.loads(line)["asked"] for line in log.read_text("utf-8").splitlines()] if log.exists() else []
        for name, answers in self.fill(stated).items():
            answers = [answer if answer.keys() & {"error", "raw"} else
                       {**answer, "result": external.over(resumed.FLOW[name], answer.get("result", {}))} for answer in answers]
            for answer in answers:
                if "result" in answer and answer["result"].get("basis", 0) is None:
                    del answer["result"]["basis"]
            flow[name] = [answers[0]] * asked.count(name) + answers
        path.write_text(json.dumps(flow), "utf-8")

    def aside(self, call):
        """What a call does before its command; the lines that it shows."""
        out = []
        if "act" in call:
            self.act(call["act"])
            out.append(f"$ act {json.dumps(call['act'], ensure_ascii=False)}")
        if "flow" in call:
            self.flow(call["flow"])
        if "claude" in call:
            self.worker(call["claude"])
        if "sh" in call:
            out += [f"$ {call['sh']}", *external.shell(self.root, self.fill(call["sh"])).splitlines()]
        return out

    def command(self, program, pythonpath, call):
        runs = sorted(self.runtime.glob("runs/*.json"), key=lambda path: path.stat().st_mtime_ns)
        self.names["$run"] = runs[-1].stem if runs else "none"
        self.watched, self.start = [], (program, pythonpath)
        return super().command(program, pythonpath, call)

    def follow(self, seen, side):
        """Starts a follower beside the command `side`, and kills it when it has SEEN enough."""
        program, pythonpath = self.start
        python = {"PYTHONPATH": pythonpath, "PYTHONPYCACHEPREFIX": str(self.root.parent / "compiled")} if pythonpath else {}
        with open(self.root / "follower", "wb") as out:
            follower = subprocess.Popen([*program, "--runtime-dir", str(self.runtime), "follow", "repo"], cwd=self.root,
                                        env=self.env(python), stdin=subprocess.DEVNULL, stdout=out, stderr=out)
        try:
            self.wait_for(self.fill(seen), side)
            alive = follower.poll() is None and side.poll() is None
        finally:
            follower.kill()
            status = follower.wait()
        self.watched.append(f"a follower {'beside' if alive else 'NOT BESIDE'} the running command was killed: {status}")

    def begun(self, side):
        super().begun(side)
        (self.root / "controller.pid").write_text(str(side.pid), "ascii")
        for stage in self.during:
            self.wait_for(self.fill(stage["when"]), side)
            if "act" in stage:
                self.act(stage["act"])
            elif "follow" in stage:
                self.follow(stage["follow"], side)
            elif stage["then"] == "INT":
                side.send_signal(signal.SIGINT)
            else:
                external.shell(self.root, self.fill(stage["then"]))

    def moved(self):
        """The processes of the last command that are shown, and where it left HEAD."""
        if self.trunk is None:
            return []
        log, out = self.root / "calls.log", []
        for entry in release_recorder.read_log(log):
            words = entry["argv"]
            if self.run.get("seen") == "all" or entry["program"] == "gh" or release.gitops.subcommand(words) in MOVES:
                words = git_settings.without_read_options(words)
                out.append(f"   {entry['program']} {json.dumps(words, ensure_ascii=False)}")
        log.unlink(missing_ok=True)
        head = self.trunk.git("repo", "rev-parse", "--abbrev-ref", "HEAD", check=False).strip()
        return [*out, f"HEAD {head} {self.trunk.git('repo', 'rev-parse', 'HEAD', check=False).strip()}"]

    def shown(self, lines):
        # Every number that is also the number of a process is masked; the settings have none, but can have an equal one.
        return super().shown([re.sub(r"(?<=^   controller_settings: )\{.*", lambda found: found[0].encode("utf-8").hex(), line)
                              for line in lines])

    def masked(self, text):
        text = re.sub(r"(?<=^   controller_settings: )(?:[0-9a-f]{2})+$", lambda found: bytes.fromhex(found[0]).decode("utf-8"), text)
        # A job of these scenes can take a second or two.
        text = re.sub(r'(?<="wall_seconds": )\d+', "<AGE>", super().masked(text))
        # What `telemetry` adds up of the times of the jobs.
        text = re.sub(r'(?<="job_seconds": )\{[^{}]*\}|(?<="worker_seconds": )\{[^{}]*\}', "<TIME>", text)
        if self.run.get("stops"):
            # Two jobs that are more than two minutes apart are not added up, and the kills take their time.
            text = re.sub(r'(?m)^(\s*spend\.repository: .*)$', lambda line: re.sub(r'(?<="charged": )[\d.]+', "<SUM>", line[1]), text)
        if self.servers is not None:
            text = self.servers.blanked(text)
        if self.trunk is not None:
            names = {value: name for name, value in self.trunk.names.items() if re.fullmatch(r"[0-9a-f]{40}", value)}
            text = re.sub(r"\b[0-9a-f]{40}\b", lambda found: f"${names[found[0]]}" if found[0] in names else found[0], text)
        return text


def steady(lines):
    """Without the times of a record that was written again: whether they changed depends on the second of the two writes."""
    out, block = [], None
    for line in [*lines, ""]:
        if block is not None and line.startswith("   "):
            if not re.fullmatch(r'   [\w.]*\bat: "<NOW>"|   [\w.]*_at: "<NOW>"', line):
                block.append(line)
            continue
        if block is not None and len(block) > 1:
            out += block
        block = None
        if re.fullmatch(r"changed rt/\S+\.json \d+", line):
            block = [line]
        else:
            out.append(line)
    return out[:-1]


def perform(root, common, stated, program, pythonpath):
    out, start = [f"== {stated['note']}"], int(time.time()) - 1
    scene = Scene(root, common, stated, None)
    try:
        for process in scene.processes.values():
            process.ticks = resumed._ticks(process)
        identity = scene.runtime / "identity.json"
        kept = identity.read_bytes() if identity.exists() else None
        for call in scene.run["calls"]:
            call = {"args": call} if isinstance(call, list) else call
            out += scene.aside(call)
            if "args" not in call:
                continue
            if kept is not None:
                identity.write_bytes(kept)
            elif identity.exists():
                identity.unlink()
            views.settle(scene, call.get("stale"))
            before = views.snapshot(scene)
            views.later(before, start)
            scene.during = call.get("during", ())
            if "on" in call:
                scene.control(call["on"])
            stops = bool(scene.run.get("stops")) and call["args"][0] == "step" and call.get("stops", True)
            if not stops:
                status, answer, errors = scene.command(program, pythonpath, call)
            killed = []
            while stops:
                # Killed at each place once: the next attempt starts from what the one before left.
                kills, workers = scene.root / "kills", scene.started()
                skip = [json.loads(line) for line in kills.read_text("utf-8").splitlines()] if kills.exists() else []
                used, skip = len(skip), skip[len(skip) - len(killed):]
                jobs = scene.runtime / "jobs"
                # This runs `git` too, which is no place to kill the Controller.
                scene.control()
                views.settle(scene, call.get("stale"))
                scene.control(call.get("on"), {"where": scene.run["stops"], "skip": skip,
                                               "jobs": len(list(jobs.iterdir())) if jobs.is_dir() else 0})
                (scene.root / "calls.log").unlink(missing_ok=True)
                status, answer, errors = scene.command(program, pythonpath, call)
                places = kills.read_text("utf-8").splitlines()[used:] if kills.exists() else []
                assert len(places) == (status == -signal.SIGKILL), places
                if status != -signal.SIGKILL:
                    break
                place = json.loads(places[0])
                assert place not in skip and len(killed) < 200, place
                killed.append(f"killed {scene.run['stops']} {place[0]} {json.dumps(git_settings.without_read_options(place[1]))} at {json.dumps(place[3])}"
                              + ("" if scene.started() == workers else ", AND A WORKER WAS STARTED"))
            if "on" in call or killed:
                scene.control()
            out += killed
            how = "".join(f" ({key} {call[key] if isinstance(call[key], str) else json.dumps(call[key])})"
                          for key in ("cwd", "stdout", "env", "then", "during", "on") if call.get(key, "file") != "file")
            out.append(f"$ {' '.join(call['args'])}{how}")
            answer, errors = (views.resumed_text(data) for data in (answer, errors))
            answer = views.RUNTIME.sub('"controller": "<RUNTIME>"', answer)
            answer = re.sub(r'(?m)^controller: .*$|(?<="controller": ")workflow-controller [^"]*', "<RUNTIME>", answer)
            if scene.run.get("clock"):
                answer = re.sub(r"(?m)^\d\d:\d\d:\d\d ", "<TIME> ", answer)
            out += answer.splitlines() if scene.run.get("whole", True) else []
            # Rust prints no traceback for a Ctrl-C (D-034).
            errors = re.sub(r"(?m)^Traceback \(most recent call last\):\n(?:[ \t].*\n)+KeyboardInterrupt\n", "", errors)
            out += [f"stderr {line}" for line in errors.splitlines()]
            out.append(f"exit {status}")
            out += scene.watched
            after, index = views.snapshot(scene), "repo/.git/index"
            if index in before and index in after and before[index][:2] == after[index][:2]:
                # Git writes the index again now and then, with the same content.
                after[index] = before[index]
            found = views.changed(before, after, scene.order)
            hidden = False
            for line in found:
                if not line.startswith("   "):
                    hidden = scene.trunk is not None and re.match(r"(made|changed|gone) repo/\.git/", line) is not None
                if not hidden:
                    out.append(line)
            out += scene.moved()
            out += scene.requests()
        if (scene.root / "failed").exists():
            raise SystemExit(f"{stated['note']}: {(scene.root / 'failed').read_text('utf-8')}")
        out += scene.alive()
        started = scene.root / "started"
        out += [f"started {line}" for line in started.read_text("utf-8").splitlines()] if started.exists() else []
        if scene.trunk is not None:
            kinds = ("HEAD ", "ref ", "status ", "has ")
            # Its state would have every file of the runtime root as text, also the stored programs.
            (scene.root / "runtime").unlink()
            out += [line for line in scene.trunk.state() if line.startswith("pull request ") or
                    line.split(": ", 1)[0] in ("repo", "origin.git") and line.split(": ", 1)[-1].startswith(kinds)]
        return steady([views.times(scene.masked(line), start) for line in scene.shown(out)])
    except BaseException:
        # What a scene that could not go on had shown so far.
        sys.stderr.write("".join(f"{line}\n" for line in out))
        raise
    finally:
        scene.end()


def main(argv):
    views.perform = lambda root, common, stated, program, pythonpath, _scene: perform(root, common, stated, program, pythonpath)
    return views.main(argv, Scene)


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
