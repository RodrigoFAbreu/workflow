#!/usr/bin/env python3
"""The cases of what a hub is told of merges and releases (`c24h-merge-*`).

    merge_notice_wrappers.py SCENE [--pythonpath DIR] -- PROGRAM [ARG ...]

It is `cli_lifecycle_wrappers.py`, whose docstring has the fields of SCENE, with a GitHub that merges. A run also has

    branch   ACTIONs of `trunk_wrappers.py`: `repo` is then a clone of the bare repository `origin.git`, with the Workflow of
             the scene, and `git` and `gh` of PATH are the recording programs of `release_wrappers.py`. GitHub is the model of
             `branch_wrappers.py`, whose pull requests are in `forge.json`

and a call can have, beside its "args",

    act      ACTIONs that happen before it, in the remote and at GitHub
    on       rules for the recording programs, for this command alone, as in `merge_notice_rules.py`

`asleep.py` succeeds once the command of the call sleeps: a Ctrl-C then comes in its pause, however slow the machine is.
Files below `repo/.git` are not shown. The output has the refs of the two repositories and the pull requests at the end.
"""
import json
import marshal
import os
import re
import shutil
import sys

import contract_wrappers as base
import cli_lifecycle_wrappers as lifecycles
import cli_target_wrappers as views
import functional_wrappers as shared
import job_resume_wrappers as resumed
import release_wrappers as release
import trunk_wrappers as trunk

#: The main thread of the command sleeps, and nothing woke it, for half a second.
ASLEEP = r'''
import sys, time


def look():
    pid = open("work/side").read().strip()
    state = open(f"/proc/{pid}/task/{pid}/stat").read().rsplit(")", 1)[1].split()[0]
    switches = [line for line in open(f"/proc/{pid}/task/{pid}/status") if "ctxt_switches" in line]
    children = open(f"/proc/{pid}/task/{pid}/children").read()
    return state, switches, children


first = look()
for _ in range(10):
    time.sleep(0.05)
    if look() != first or first[0] != "S" or first[2]:
        sys.exit(1)
'''


class Scene(lifecycles.Scene):
    trunk = None

    def build(self, command):
        super().build(command)
        shared.act(self.root, {"write": "asleep.py", "text": ASLEEP})
        if "branch" in self.run:
            self.branch(self.run["branch"])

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
        for name, (data, mode) in kept.items():
            if name not in ("git", "gh"):
                (root / "bin" / name).write_bytes(data)
                (root / "bin" / name).chmod(mode & 0o777)
        for name in ("tool", "sleep"):
            (root / "bin" / name).unlink()
        self.control([])

    def act(self, actions):
        for action in actions:
            self.trunk.act(action)

    def control(self, rules):
        scene = self.trunk
        (self.root / "control").write_bytes(marshal.dumps({
            "real": scene.real, "root": str(self.root), "log": str(self.root / "calls.log"), "env": self.env({}),
            "names": scene.names, "on": scene.fill(rules) + scene.RULES, "stop": None, "builds": 0,
            "module": "merge_notice_rules", "watch": None}))

    def command(self, program, pythonpath, call):
        if self.trunk is not None:
            self.act(call.get("act", []))
            (self.root / "calls.log").unlink(missing_ok=True)
            self.control(call.get("on", []))
        done = super().command(program, pythonpath, call)
        if self.trunk is not None and (self.root / "failed").exists():
            raise SystemExit(f"setup: {(self.root / 'failed').read_text('utf-8')}")
        return done

    def alive(self):
        if self.trunk is None:
            return super().alive()
        kinds = ("HEAD ", "ref ", "status ", "has ")
        # Not `state` of `branch_wrappers.py`: it reads every file of the runtime folder as text, and here that has the
        # Controller's own program, of some hundred megabytes.
        state = super(trunk.branch_wrappers.Scene, self.trunk).state()
        return super().alive() + [
            line for line in state
            if line.split(": ", 1)[0] in ("repo", "origin.git") and line.split(": ", 1)[-1].startswith(kinds)
        ] + [f"pull request {json.dumps(pr, sort_keys=True, ensure_ascii=False)}" for pr in self.trunk.load()["prs"]]

    def shown(self, lines):
        return super().shown([line for line in lines if not re.match(r"(made|changed|gone) repo/\.git/", line)])

    def masked(self, text):
        text = super().masked(text)
        if self.trunk is not None:
            names = {value: name for name, value in self.trunk.names.items() if re.fullmatch(r"[0-9a-f]{40}", value)}
            text = re.sub(r"\b[0-9a-f]{40}\b", lambda found: f"${names[found[0]]}" if found[0] in names else found[0], text)
        return text


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(views.main, sys.argv[1:], Scene)
