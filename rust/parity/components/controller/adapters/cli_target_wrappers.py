#!/usr/bin/env python3
"""The cases of the commands that look at a target, and of `resume` and `milestone-binding` (`c23b-*`).

    cli_target_wrappers.py SCENE [--pythonpath DIR] -- PROGRAM [ARG ...]

It makes the scenes of `job_resume_wrappers.py`, whose docstring has the fields of SCENE, and runs whole commands of
PROGRAM in them, with `$root/rt` as the runtime root, `$root/home` as HOME, and in PATH first `$root/bin`, which has a
`workflow-manager` that answers `verify` and `status` with 0. `$key` is the key of the repository below
`rt/repositories`. A run has instead of "given":

    calls    a list of ARGS, the arguments of one command, or {"args": ARGS} with
                 env      more environment, null to take a variable away
                 stdout   "closed", nobody reads it; "full", it takes nothing; "file", it goes to `$root/out`
                 cwd      the folder of the command, below `$root`
                 runtime_dir  false: no --runtime-dir
                 stale    true: the index of the repository has other times than its files; else it has the same, so that no
                          command of Git writes it for that
                 when     a script; once it succeeds, `then` happens while the command runs
                 then     a script, or "INT", a Ctrl-C to the command
             or {"sh": SCRIPT}, whose output is shown
    flow     as there, and null as the `basis` of `next-action`: there is none
    policy   true: a policy is committed at HEAD; a list is its changes, as in `policy_wrappers.py`
    binding  fields of the binding record of `wi-1`, whose branch is then checked out; null fields stay null
    runtime  true: the parts of the output that say which program runs are shown
    clock    true: the output has the time of this run in lines without a date; the time of every line is `<TIME>`
    whole    false: nothing of the output but the exit code and stderr
    again    a text: the run is made again, at most three times, while its output has it

`rt/identity.json` is put back before each call, and what a command changed in the runtime root, the repository and the
home folder is shown after it. Times of today are `<NOW>`, and ages are `<AGE>`.
"""
import copy
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

import contract_wrappers as base
import functional_wrappers as shared
import job_external_wrappers as external
import job_resume_wrappers as resumed
import policy_wrappers
import release_wrappers

LIMIT = 90
IDENTITY = resumed.IDENTITY
#: What the Workflow lists that the Controller knows.
ACTIONS = ["plan.author", "plan.start", "plan.review.external", "plan.approve"]


def next_action(**changes):
    """An answer of `next-action`: the planning worker of `wi-1`."""
    return external.over({
        "row": "7", "disposition": "automatic", "alternatives": [], "satisfied_by": None, "basis": resumed.BASIS,
        "action": {"id": "plan.author", "arguments": {"work_item_id": "wi-1"}, "invocation": "/milestone-plan wi-1",
                   "worker": {"role": "planner", "fresh_session": False, "independent_of": [], "user_only": False},
                   "allowed_results": ["progress"]},
        "reason": {"code": "plan_needed", "remedy": None, "text": "the item needs a plan"},
        "snapshot": {"governing_workflow_version": "2.2"}}, changes)


resumed.FLOW["describe"]["capabilities"]["action_ids"] = ACTIONS
resumed.FLOW.update({"verify": {"healthy": True, "checks": [
    {"id": "state_valid", "status": "pass", "detail": "the state is valid"}]}, "next-action": next_action()})


#: `git worktree list -z` needs Git 2.36: the older form answers it, with its lines ended as `-z` ends them.
GIT = """#!/bin/sh
case "$*" in *"worktree list --porcelain -z") ;; *) exec GIT "$@" ;; esac
for word do shift; [ "$word" = -z ] || set -- "$@" "$word"; done
GIT "$@" | tr '\\n' '\\0'
"""


class Scene(resumed.Scene):
    def build(self, command):
        root = self.root
        for name in resumed.BASES:
            resumed.BASES[name]["controller_generation"] = 1
        self.names["$key"] = hashlib.sha256(str(root / "repo/.git").encode("utf-8")).hexdigest()
        shared.act(root, {"write": "bin/workflow-manager", "text": '#!/bin/sh\necho "$1" >> "$HOME/../manager.log"\nexit 0\n',
                          "mode": "755"})
        for name in ("claude", "codex", "gh"):
            shared.act(root, {"write": f"bin/{name}", "text": f'#!/bin/sh\necho "{name} $*" >> {root}/started\nexit 9\n',
                              "mode": "755"})
        (root / "home").mkdir()
        super().build(command)
        self.write_flow()
        if self.run.get("policy") or "binding" in self.run:
            self.policy()

    def write_flow(self):
        """An answer with null as its `basis` has none: it is for no work item."""
        path = self.root / "flow.json"
        flow = json.loads(path.read_text("utf-8"))
        for answer in flow["next-action"]:
            if "result" in answer and answer["result"]["basis"] is None:
                del answer["result"]["basis"]
        path.write_text(json.dumps(flow), "utf-8")

    def policy(self):
        """Commits a policy; a binding's branch starts there."""
        policy = copy.deepcopy(release_wrappers.POLICY)
        edits = self.run.get("policy")
        if isinstance(edits, list):
            policy = policy_wrappers.edited(policy, edits)
        raw = json.dumps(policy, indent=2) + "\n"
        shared.act(self.root, {"write": "repo/.workflow-controller/policy.json", "text": raw})
        external.shell(self.repo, "git add -A && git commit -q -m Policy")
        self.names["$head"] = head = external.shell(self.repo, "git rev-parse HEAD").strip()
        if "binding" not in self.run:
            return
        shared.act(self.root, {"write": "bin/git", "text": GIT.replace("GIT", shutil.which("git")), "mode": "755"})
        external.shell(self.repo, "git switch -q -c milestone/wi-1")
        record = {
            "schema_version": 1, "work_item_id": "wi-1",
            "repository": {"root_common_dir": str(self.repo / ".git"), "worktree_root": str(self.repo), "remote": "origin",
                           "forge_repository": release_wrappers.REPOSITORY},
            "policy": {"sha256": resumed._sha256(raw.encode("utf-8")), "raw": raw, "snapshot": policy},
            "trunk": "main", "branch": "milestone/wi-1", "branch_point": head, "workflow_base_commit": head,
            "binding_generation": 1, "state": "BRANCH_BOUND", "pr": None, "superseded_prs": [], "merged_head": None,
            "last_observation": None, "updated_at": "2026-01-02T03:00:00Z"}
        self.write({"rt/repositories/$key/milestones/wi-1.json": {**record, **(self.run["binding"] or {})}})

    def env(self, more):
        env = {"PATH": f"{self.root}/bin:{os.environ['PATH']}", "HOME": str(self.root / "home"), "TZ": "UTC",
               "TMPDIR": str(self.root / "tmp"), "LC_ALL": "C.UTF-8", **more}
        return {name: self.fill(value) for name, value in env.items() if value is not None}

    def command(self, program, pythonpath, call):
        """Runs one command; returns its exit code and its two outputs."""
        python = {"PYTHONPATH": pythonpath, "PYTHONPYCACHEPREFIX": str(self.root.parent / "compiled")} if pythonpath else {}
        out, reader = subprocess.PIPE, None
        if call.get("stdout") == "full":
            out = os.open("/dev/full", os.O_WRONLY)
        elif call.get("stdout") == "closed":
            reader, out = os.pipe()
            os.close(reader)
        elif call.get("stdout") == "file":
            out = os.open(self.root / "out", os.O_WRONLY | os.O_CREAT | os.O_TRUNC)
        place = ["--runtime-dir", str(self.runtime)] if call.get("runtime_dir", True) else []
        words = [*program, *place, *(self.fill(word) for word in call["args"])]
        side = subprocess.Popen(words, cwd=self.root / call.get("cwd", "."), env=self.env({**python, **call.get("env", {})}),
                                stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.PIPE)
        if out != subprocess.PIPE:
            os.close(out)
        self.begun(side)
        try:
            if "when" in call:
                self.wait_for(self.fill(call["when"]), side)
                if call["then"] == "INT":
                    side.send_signal(signal.SIGINT)
                else:
                    external.shell(self.root, self.fill(call["then"]))
            answer, errors = side.communicate(timeout=LIMIT)
        except subprocess.TimeoutExpired:
            side.kill()
            raise SystemExit(f"{self.run.get('note')}: {call['args']} did not end: {side.communicate()}") from None
        if call.get("stdout") == "file":
            answer = (self.root / "out").read_bytes()
        return side.returncode, answer or b"", errors

    def begun(self, side):
        """The command of a call was started."""

    def order(self, name):
        """Where a file is shown."""
        return name

    def shown(self, lines):
        """The lines of the run that are the same each time."""
        return lines

    def wait_for(self, script, side):
        end = time.monotonic() + LIMIT
        while subprocess.run(["/bin/sh", "-c", script], cwd=self.root, capture_output=True).returncode:
            if side.poll() is not None or time.monotonic() > end:
                side.kill()
                raise SystemExit(f"{self.run.get('note')}: {script!r} never succeeded: {side.communicate()}")
            time.sleep(0.02)

    def masked(self, text):
        text = super().masked(text.replace(self.names["$key"], "<KEY>")).replace(self.names["$digest"], "<SCRIPT>")
        return text.replace("<ROOT>/home", "<HOME>")


def settle(scene, stale):
    """Whether Git writes the index when it reads it does not depend on how fast the scene was made."""
    for path in scene.repo.rglob("*") if scene.repo.is_dir() else ():
        if ".git" not in path.relative_to(scene.repo).parts and path.is_file() and not path.is_symlink():
            os.utime(path, (1767000000, 1767000000))
    subprocess.run(["git", "-C", str(scene.repo), "update-index", "-q", "--refresh"], capture_output=True, env=scene.env({}))
    if stale:
        os.utime(scene.repo / "src.txt", (1767000009, 1767000009))


def snapshot(scene):
    """Every file of the scene that a command could change."""
    found = {}
    for top in ("rt", "repo", "home"):
        for path in sorted((scene.root / top).rglob("*")):
            name = os.fsencode(path.relative_to(scene.root)).decode("utf-8", "backslashreplace")
            if re.match(r"(repo/)?rt/((source|binary)(/|$)|identity\.json$)", name) or path.is_dir() and not path.is_symlink():
                continue
            info = path.lstat()
            data = path.read_bytes() if path.is_file() and info.st_mode & 0o400 else None
            found[name] = (data, f"{info.st_mode & 0o7777:o}", info.st_mtime_ns)
    return found


def later(files, start):
    """Waits until the second of the last write of this run is over. Records hold whole seconds: whether a time in them changes
    would otherwise depend on how fast the commands are."""
    last = max((written // 10**9 for name, (_, _, written) in files.items() if name.startswith("rt/")), default=0)
    while start < last and int(time.time()) <= last:
        time.sleep(0.02)


def changed(before, after, order):
    out = []
    for name in sorted(before.keys() | after.keys(), key=order):
        old, new = before.get(name), after.get(name)
        if old == new or name.endswith(".lock"):
            continue
        if new is None:
            out.append(f"gone {name}")
            continue
        out.append(f"{'made' if old is None else 'changed'} {name} {new[1]}")
        text = (new[0] or b"").decode("utf-8", "backslashreplace")
        if name.startswith("home/") or not name.startswith("rt/"):
            continue
        record = resumed._json(text)
        if isinstance(record, dict):
            earlier = resumed._json(old[0].decode("utf-8", "replace")) if old and old[0] else None
            out += resumed.changes(earlier if isinstance(earlier, dict) else {}, record, "   ")
        else:
            out += [f"   {line}" for line in text.splitlines()]
    return out


RUNTIME = re.compile(r'"controller": \{"runtime_kind": .*?"generation": [^,}]*\}')


def times(text, start):
    """Times that this run made."""
    def stamp(found):
        at = datetime.fromisoformat(found[0].replace("Z", "+00:00"))
        return "<NOW>" if at.timestamp() >= start else found[0]
    text = re.sub(r"\b\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|\+00:00)", stamp, text)
    text = re.sub(r"\b\d{8}T\d{6}Z(?=-[0-9a-f]{8}\b)", "<NOW>", text)
    text = re.sub(r"\b1[78]\d{8}(?:\.\d+)?\b", lambda found: "<NOW>" if float(found[0]) >= start else found[0], text)
    return re.sub(r"(?<=\bage )\d+ (?:s|min|h|d)\b|(?<=\belapsed )\d+(?::\d\d)+|(?<=\belapsed )\d+(?: min| s)?|(?<=last event )\d+s|"
                  r'(?<="job_seconds": )\d{6,}|(?<="wall_seconds": )\d{6,}|(?<=\bwall )\d{6,}|(?<="age_seconds": )\d+', "<AGE>", text)


def perform(root, common, stated, program, pythonpath, scene_of=Scene):
    out, start = [f"== {stated['note']}"], int(time.time()) - 1
    scene = scene_of(root, common, stated, None)
    try:
        for process in scene.processes.values():
            process.ticks = resumed._ticks(process)
        identity = scene.runtime / "identity.json"
        kept = identity.read_bytes() if identity.exists() else None
        for call in scene.run["calls"]:
            call = {"args": call} if isinstance(call, list) else call
            if "sh" in call:
                out += [f"$ {call['sh']}", *external.shell(scene.root, scene.fill(call["sh"])).splitlines()]
                continue
            if kept is not None:
                identity.write_bytes(kept)
            elif identity.exists():
                identity.unlink()
            settle(scene, call.get("stale"))
            before = snapshot(scene)
            later(before, start)
            status, answer, errors = scene.command(program, pythonpath, call)
            how = "".join(f" ({key} {call[key]})" for key in ("cwd", "stdout", "env", "then") if call.get(key, "file") != "file")
            out.append(f"$ {' '.join(call['args'])}{how}")
            answer, errors = (resumed_text(data) for data in (answer, errors))
            if not scene.run.get("runtime"):
                answer = RUNTIME.sub('"controller": "<RUNTIME>"', answer)
                answer = re.sub(r'(?m)^controller: .*$|(?<="controller": ")workflow-controller [^"]*', "<RUNTIME>", answer)
            if scene.run.get("clock"):
                answer = re.sub(r"(?m)^\d\d:\d\d:\d\d ", "<TIME> ", answer)
            out += answer.splitlines() if scene.run.get("whole", True) else []
            # Rust prints no traceback for a Ctrl-C (D-034).
            errors = re.sub(r"(?m)^Traceback \(most recent call last\):\n(?:[ \t].*\n)+KeyboardInterrupt\n", "", errors)
            errors = re.sub(r"(?m)^Traceback \(most recent call last\):\n(?:[ \t].*\n)+(?:[a-z_]+\.)*(?=[A-Z])", "", errors)
            out += [f"stderr {line}" for line in errors.splitlines()]
            out.append(f"exit {status}")
            out += changed(before, snapshot(scene), scene.order)
        out += scene.alive()
        started = scene.root / "started"
        out += [f"started {line}" for line in started.read_text("utf-8").splitlines()] if started.exists() else []
        return [times(scene.masked(line), start) for line in scene.shown(out)]
    finally:
        scene.end()


def resumed_text(data):
    return data.decode("utf-8", "backslashreplace")


def main(argv, scene_of=Scene):
    pythonpath = None
    if argv[1:2] == ["--pythonpath"]:
        pythonpath = argv[2]
        del argv[1:3]
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    os.umask(0o022)
    signal.signal(signal.SIGINT, signal.default_int_handler)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    lines = []
    for stated in spec["runs"]:
        for _ in range(4):
            shown = perform(root, spec.get("common", {}), stated, argv[2:], pythonpath, scene_of)
            if "again" not in stated or not any(stated["again"] in line for line in shown):
                break
        lines += shown
    text = shared.shortened("\n".join(line.rstrip() for line in lines) + "\n")
    text = re.sub(r"workflow-controller-query-\w{8}", "<PRIVATE NAME>", text)
    text = re.sub(r"[\0-\x09\x0b-\x1f\x7f]", lambda found: f"\\x{ord(found[0]):02x}", text)
    text = resumed.without_random(text)
    for name in base.interpreters():
        text = text.replace(name, "<PYTHON>")
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
