#!/usr/bin/env python3
"""The cases of the lifecycle scenarios (`c24a1-*`): several commands in one target, between which a person acts.

    cli_scenario_wrappers.py SCENE [--pythonpath DIR] -- PROGRAM [ARG ...]

It is `cli_step_wrappers.py`, whose docstring has the fields of SCENE, and a run can have

    stages   a list of FLOWs. `flow.N.json` is the N-th one over the flow of the run, from 1. The call `{"sh": STAGE % N}`
             makes it what the Workflow answers from then on, counted from its first answer again: the act of a person
             that moved the target. What the Workflow was asked before is still shown at the end.
    tester   the script of the functional tester, which is Claude: the program of `c17d-codex` with the helpers of
             `job_functional_wrappers.py`, and `edit FILE`, which edits a file of the clone and restores it when the settings
             that the tester was given allow it. `claude` is then a native program whose digest is in the record of the
             verified builds, as after `verify-claude`; it starts the tester or the worker. `bwrap` and `socat` do nothing.
             `$root/tester/seen` is what the tester says of itself, and is shown at the end
    branch   ACTIONs of `trunk_wrappers.py`: `repo` is then a clone of the bare repository `origin.git`, with the Workflow of
             the scene, and `git` and `gh` of PATH are the recording programs of `release_wrappers.py`; GitHub is the model
             of `branch_wrappers.py`. A call `{"act": [ACTION, ...]}` is what a person does there between two commands.
             At the end the output has every `gh`, every `git` that moves a branch or talks to the remote, the branches of
             both repositories and the pull requests; the files below `repo/.git` are not shown. `$NAME` is a commit that an
             ACTION named. A call can have
                 kill   {"before" or "after": PATTERN, "nth": N}: the N-th `git` or `gh` of the command whose words match the
                        PATTERN of the shell sends SIGKILL to the command, before it does anything or after it did its work
    seen     false: a worker lives for some seconds and starts programs of its own. Which of them a look at the processes
             meets is not the same in two runs, and is not shown
    With "codex", what each program of Codex was started with is shown at the end: its words, its folder, its environment.

    `work/controller ARG ...` in the script of a "then" is the program in the same target: a second command while the first runs.

    hub      "up", a SignalHub on this machine that takes every event; "error", one that answers 500; "slow", one that never answers; "down", an address
             where nobody listens. The login for it is in the home folder. At the end it is told what the hub was sent, in
             order, whether the key is anywhere but in its own header, and how many files of the scene and lines of the output have the key: there must be none.
"""
import hashlib
import json
import marshal
import platform
import re
import shlex
import shutil
import socket
import struct
import sys
from pathlib import Path

import cli_step_wrappers as steps
import cli_target_wrappers as views
import contract_wrappers as base
import functional_wrappers as shared
import job_external_wrappers as external
import job_functional_wrappers as functional
import job_resume_wrappers as resumed
import notify_wrappers
import quick_git
import release_recorder
import release_wrappers as release
import trunk_wrappers
from git_settings import NO_TIDYING

#: A script of the case starts the Controller without the settings of such a script.
UNSET = f"unset {' '.join(NO_TIDYING)}"

KEY = "c24a1-made-up-key"
#: The file of a sandbox that names its folder for sockets.
SHORT = "TMPDIR"
# A scene can say what the Workflow answers when it is given the verdict of a review.
resumed.FLOW["record-external-result"] = external.FLOW["record-external-result"][0]["result"]
#: Makes the N-th stage the flow.
STAGE = "cat flow.log >> flow.before 2>/dev/null; rm -f flow.log; cp flow.%d.json flow.json"
REFUSED = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
#: The first lines of a tester: its settings and its clone, and whether they let it write a file.
TESTER = functional.HELPERS + r"""
last=; for word do [ "$last" = --settings ] && settings=$word; last=$word; done
clone=$("@PYTHON@" -c 'import json, sys; print(json.load(open(sys.argv[1]))["sandbox"]["filesystem"]["denyWrite"][0])' "$settings")
seen() { echo "$1" >> "$here/seen"; }
may() {
    "@PYTHON@" -c 'import json, os, sys
rules, path = json.load(open(sys.argv[1]))["sandbox"]["filesystem"], os.path.realpath(sys.argv[2])
below = lambda name: any(path == top or path.startswith(top + "/") for top in map(os.path.realpath, rules[name]))
sys.exit(below("denyWrite") or not below("allowWrite"))' "$settings" "$1"
}
edit() {
    if may "$clone/$1"; then cp "$clone/$1" "$TMPDIR/kept"; echo edited > "$clone/$1"; seen "$1 was edited: $(cat "$clone/$1")"; cp "$TMPDIR/kept" "$clone/$1"
    else seen "$1 was not edited: the settings refuse it"; fi
}
"""

#: The Git commands that are shown.
MOVES = ("push", "fetch", "pull", "ls-remote", "switch", "checkout", "merge", "rebase", "reset", "branch", "commit", "tag")
#: `git` and `gh`: the recording program, and the kill of the command that the call asks for.
KILLS = """#!/bin/sh
here=@ROOT@/work
stop() { while [ ! -s "$here/side" ]; do sleep 0.01; done; kill -9 "$(cat "$here/side")"; }
if [ -e "$here/kill" ]; then
    . "$here/kill"
    # A pattern names the words of a command without the options of a read, which only Python writes there.
    words="@NAME@ $*"
    read_options="git --no-optional-locks -c core.fsmonitor= -c core.hooksPath=/dev/null -c log.showSignature=false "
    case $words in "$read_options"*) words="git ${words#"$read_options"}" ;; esac
    case $words in $pattern)
        n=$(($(cat "$here/kills" 2>/dev/null || echo 0) + 1)); echo $n > "$here/kills"
        if [ $n = $nth ]; then
            rm "$here/kill"
            [ $when = after ] && { "$here/programs/@NAME@" "$@"; }
            stop; exit 1
        fi ;;
    esac
fi
exec "$here/programs/@NAME@" "$@"
"""


def native(script):
    """An ELF program for this machine that runs `/bin/sh SCRIPT ARG ...` with its own arguments."""
    if platform.machine() != "x86_64":
        raise SystemExit(f"the native program of the scene is for x86_64, not {platform.machine()}")
    base, head = 0x400000, 64 + 56
    code_size = 48
    shell = base + head + code_size
    text = b"/bin/sh\0" + str(script).encode("utf-8") + b"\0"
    # The words on the stack become `/bin/sh SCRIPT ARG ...`: the number of them and the name of the program are the first two.
    code = (b"\x48\x8b\x0c\x24" b"\x48\x8d\x54\xcc\x10"  # rcx = argc, rdx = the environment
            + b"\xb8" + struct.pack("<I", shell) + b"\x48\x89\x04\x24" b"\x89\xc7"  # the shell
            + b"\xb8" + struct.pack("<I", shell + 8) + b"\x48\x89\x44\x24\x08"  # the script
            + b"\x48\x89\xe6" b"\xb8\x3b\0\0\0" b"\x0f\x05"  # execve
            + b"\xb8\x3c\0\0\0" b"\x0f\x05")  # exit
    assert len(code) <= code_size
    body = code.ljust(code_size, b"\x90") + text
    size = head + len(body)
    return (b"\x7fELF\x02\x01\x01".ljust(16, b"\0") + struct.pack("<HHIQQQIHHHHHH", 2, 62, 1, base + head, 64, 0, 0, 64, 56, 1, 0, 0, 0)
            + struct.pack("<IIQQQQQQ", 1, 5, 0, base, base, size, size, 0x1000) + body)


class Scene(steps.Scene):
    servers = port = trunk = None

    def build(self, command):
        super().build(command)
        if "branch" in self.run:
            self.branch(self.run["branch"])
            self.run["calls"] = self.acted(self.run["calls"])
        if "tester" in self.run:
            self.tester(self.run["tester"])
        flow = json.loads((self.root / "flow.json").read_text("utf-8"))
        for number, stage in enumerate(self.run.get("stages") or [], 1):
            made = dict(flow)
            for name, answers in stage.items():
                made[name] = [answer if answer.keys() & {"error", "raw"} else
                              {**answer, "result": external.over(resumed.FLOW[name], answer.get("result", {}))} for answer in answers]
            for answer in made["next-action"]:
                if answer.get("result", {}).get("basis", 0) is None:
                    del answer["result"]["basis"]
            (self.root / f"flow.{number}.json").write_text(json.dumps(self.fill(made)), "utf-8")
        kind = self.run.get("hub")
        if kind:
            if kind == "down":
                with socket.socket() as free:
                    free.bind(("127.0.0.1", 0))
                    port = free.getsockname()[1]
            else:
                answers = {"up": ["hub"] * 40, "error": [[REFUSED]] * 40, "slow": [[{"wait": True}]] * 40}[kind]
                self.servers = notify_wrappers.Servers({"hub": answers}).__enter__()
                port = self.servers.ports["hub"]
            self.port = port
            shared.act(self.root, {"write": "home/.config/signalhub/url", "text": f"http://127.0.0.1:{port}\n"})
            shared.act(self.root, {"write": "home/.config/signalhub/api-key", "text": KEY + "\n", "mode": "600"})

    def branch(self, actions):
        root = self.root
        kept = {path.name: (path.read_bytes(), path.stat().st_mode) for path in (root / "bin").iterdir()}
        shutil.rmtree(root / "repo")
        (root / "runtime").symlink_to("rt")
        self.trunk = scene = trunk_wrappers.Scene(root, shutil.which("git"), {"root": str(root)})
        scene.start()
        for key, value in (("user.name", "Nobody"), ("user.email", "nobody@example.invalid"), ("maintenance.auto", "false"), ("gc.auto", "0")):
            scene.git("repo", "config", key, value)
        self.write({"repo/.git/info/exclude": ".workflow-manager/\n", "repo/.workflow-manager/installation.json": {
            "schema_version": 1, "workflow_version": "2.12.0", "profile": "runtime",
            "managed": {resumed.SCRIPT: {"sha256": self.names["$digest"]}}}})
        scene.act({"commit": "repo", "as": "workflow", "message": "Workflow\n", "files": {
            resumed.SCRIPT: resumed.WORKFLOW, trunk_wrappers.branch_wrappers.STATE: json.dumps({
                "schema_version": 1, "active_work_item_id": None, "work_items": {}}) + "\n"}})
        scene.git("repo", "push", "-q", "origin", "main")
        self.act(actions)
        release.install(scene, None, str(root.parent / "compiled"))
        quick_git.install(root, scene.real, MOVES)
        (root / "work/programs").mkdir(parents=True, exist_ok=True)
        for name in ("git", "gh"):
            (root / "bin" / name).rename(root / "work/programs" / name)
            shared.act(root, {"write": f"bin/{name}", "text": KILLS.replace("@ROOT@", str(root)).replace("@NAME@", name), "mode": "755"})
        for name in ("tool", "sleep"):
            (root / "bin" / name).unlink()
        for name, (data, mode) in kept.items():
            if name not in release.PROGRAMS:
                (root / "bin" / name).write_bytes(data)
                (root / "bin" / name).chmod(mode & 0o777)
        (root / "control").write_bytes(marshal.dumps({
            "real": scene.real, "root": str(root), "log": str(root / "calls.log"), "env": self.env({}), "names": scene.names,
            "on": scene.RULES, "stop": None, "builds": 0, "module": scene.MODULE, "watch": None}))
        self.names["$head"] = scene.git("repo", "rev-parse", "HEAD").strip()

    def act(self, actions):
        for action in actions:
            self.trunk.act(action)
        self.names.update({f"${name}": value for name, value in self.trunk.names.items() if name != "root"})

    def acted(self, calls):
        """The calls; what a person does before one is done when it is its turn."""
        for call in calls:
            if isinstance(call, dict) and "act" in call:
                self.act(call["act"])
                yield {"sh": f"true a person: {json.dumps(call['act'])}".replace("$", "").replace("`", "")}
            else:
                yield call

    def moved(self):
        """What the commands and the workers asked of Git and of GitHub, and how both stand at the end."""
        out = []
        for entry in release_recorder.read_log(self.root / "calls.log"):
            if entry["program"] == "gh" or release.gitops.subcommand(entry["argv"]) in MOVES:
                out.append(f"{entry['program']} {json.dumps(entry['argv'], ensure_ascii=False)}")
        for name in ("repo", "origin.git"):
            refs = self.trunk.git(name, "for-each-ref", "--format=%(refname) %(objectname)")
            out += [f"{name} {line}" for line in refs.splitlines()]
        out += [f"log {line}" for line in self.trunk.git("repo", "log", "--graph", "--format=%H %s", "--all").splitlines()]
        out.append(f"HEAD {self.trunk.git('repo', 'rev-parse', '--abbrev-ref', 'HEAD').strip()}")
        forge = json.loads((self.root / "forge.json").read_text("utf-8")) if (self.root / "forge.json").exists() else {}
        return [*out, *(f"forge {key}: {json.dumps(value, ensure_ascii=False)}" for key, value in forge.items())]

    def tester(self, script):
        root = self.root
        [program] = [action["text"] for action in json.loads(external.PROGRAMS.read_text("utf-8"))["files"]
                     if action.get("write") == "cbin/claude"]
        for name, text in (("tester/claude", program), ("tester/run", TESTER.replace("@PYTHON@", sys.executable) + functional.CLAUDE + self.fill(script)),
                           ("work/either", f'case ${{CLAUDE_CONFIG_DIR:-}} in {root}/rt/functional/*) exec /bin/sh {root}/tester/claude "$@" ;; esac\n'
                                           f'exec /bin/sh {root}/work/claude "$@"\n'),
                           ("home/.claude/.credentials.json", '{"claudeAiOauth": {"accessToken": "made-up"}}\n')):
            shared.act(root, {"write": name, "text": text, **({"mode": "600"} if name.startswith("home") else {})})
        for name in ("bwrap", "socat"):
            shared.act(root, {"write": f"bin/{name}", "text": "#!/bin/sh\nexit 0\n", "mode": "755"})
        (root / "bin/claude").unlink()
        (root / "bin/claude").write_bytes(native(root / "work/either"))
        (root / "bin/claude").chmod(0o755)
        digest = hashlib.sha256((root / "bin/claude").read_bytes()).hexdigest()
        shared.act(root, {"write": "rt/verified-claude-builds.json", "mode": "600", "json": {"schema_version": 1, "builds": {
            digest: {"version": "2.1.303", "verified_at": "2026-01-02T03:00:00Z", "controller_version": "1.35.1", "probes": {}}}}})
        if (self.repo / "docs/ACTIVE_MILESTONE.md").exists():
            # The checklist of the head is the one that counts.
            external.shell(self.repo, "git add docs/ACTIVE_MILESTONE.md && git commit -q -m Checklist")
            self.names["$head"] = external.shell(self.repo, "git rev-parse HEAD").strip()
        flow = json.loads((root / "flow.json").read_text("utf-8"))
        given = self.run.get("flow") or {}
        flow.update({name: answers for name, answers in functional.FLOW.items() if name not in given})
        # One answer for each flow of the checklist.
        [recorded] = functional.FLOW["record-external-result"]
        flow["record-external-result"] = [{"result": {**recorded["result"], "flow_id": f"flow-{number}"}} for number in (1, 2, 3)]
        (root / "flow.json").write_text(json.dumps(flow), "utf-8")

    def command(self, program, pythonpath, call):
        """As before; `work/controller ARG ...` is the same program in the same target, for what acts while a command runs."""
        python = {"PYTHONPATH": pythonpath, "PYTHONPYCACHEPREFIX": str(self.root.parent / "compiled")} if pythonpath else {}
        lines = [f"export {name}={shlex.quote(value)}" for name, value in self.env(python).items()]
        words = [*program, "--runtime-dir", str(self.runtime)]
        text = "\n".join(["#!/bin/sh", UNSET, *lines, f'exec {shlex.join(words)} "$@" < /dev/null']) + "\n"
        again = self.root / "work/controller"
        if not again.exists() or again.read_text("utf-8") != text:
            again.parent.mkdir(exist_ok=True)
            again.write_text(text, "utf-8")
            again.chmod(0o755)
        for name in ("kill", "kills", "side"):
            (self.root / "work" / name).unlink(missing_ok=True)
        if "kill" in call:
            [when] = call["kill"].keys() - {"nth"}
            text = f"when={when}; nth={call['kill'].get('nth', 1)}; pattern={shlex.quote(call['kill'][when])}\n"
            (self.root / "work/kill").write_text(text, "utf-8")
        return super().command(program, pythonpath, call)

    def shown(self, lines):
        before, log = self.root / "flow.before", self.root / "flow.log"
        if before.exists():
            log.write_text(before.read_text("utf-8") + (log.read_text("utf-8") if log.exists() else ""), "utf-8")
        lines = super().shown(self.without_sandboxes(lines))
        if self.trunk is not None:
            lines = [line for line in lines if not re.match(r"(?:made|changed|gone) repo/\.git/", line)]
            # The log of a branch grows with each step: what was shown is not told again.
            shown = set()
            lines = [line for line in lines if '"binding_generation"' not in line or "\"at\"" not in line or not (line in shown or shown.add(line))]
            lines += [self.masked(line) for line in self.moved()]
        log = self.root / "bin/log"
        if self.run.get("codex") and log.exists():
            # What each program of Codex was started with: its words, its folder and its whole environment.
            lines += [self.masked(f"codex {line}") for line in log.read_text("utf-8", "replace").splitlines()]
        seen = self.root / "tester/seen"
        lines += [f"tester {line}" for line in seen.read_text("utf-8").splitlines()] if seen.exists() else []
        if self.run.get("hub"):
            sent = [entry for entry in (self.servers.log["hub"] if self.servers else []) if isinstance(entry, list)]
            for first, headers, body in sent:
                known = "with the key" if headers.get("authorization") == f"Bearer {KEY}" else "WITHOUT THE KEY"
                if any(KEY in part for part in (first, body, *(value for name, value in headers.items() if name != "authorization"))):
                    known += " AND THE KEY IN ITS TEXT"
                kind = json.loads(body).get("metadata", {}).get("event_type") if body.lstrip().startswith("{") else None
                lines.append(f"hub {first} {known}: {kind}")
            keys = {headers.get("idempotency-key") for _first, headers, _body in sent}
            lines.append(f"hub {len(sent)} requests, {len(keys)} different keys of them")
            holds = [path for top in ("rt", "repo", "work") for path in sorted((self.root / top).rglob("*"))
                     if path.is_file() and KEY.encode() in path.read_bytes()]
            lines.append(f"the key is in {len(holds)} files and {sum(KEY in line for line in lines)} lines")
        return lines

    def without_sandboxes(self, lines):
        """Of a sandbox that is kept only the folders are told: its programs and its clone are not the same on both sides."""
        out, hidden = [], False
        for line in lines:
            if not line.startswith("   ") or not hidden:
                found = re.match(r"(?:made|changed|gone) (rt/functional/[^/]+/[^/ ]+)", line)
                hidden = found is not None
                if not hidden:
                    out.append(line)
                elif out[-1] != f"kept {found[1]}":
                    out.append(f"kept {found[1]}")
        return out

    def masked(self, text):
        # How long a job took, in whole seconds, is not the same in two runs.
        text = re.sub(r'("(?:wall|job|worker)_seconds": )\d+', r"\1<AGE>", super().masked(text))
        # When a wakeup of a worker is due.
        text = re.sub(r'("(?:scheduledFor|due_at_ms|scheduled_for)": ?)\d{13}', r"\1<NOW>", text)
        if not self.run.get("seen", True):
            text = re.sub(r'("owned_processes_seen": )\{"count": \d+, "sample": \[[^\]]*\]\}', r"\1<SEEN>", text)
            text = re.sub(r'("owned_processes_seen_count": )\d+', r"\1<N>", text)
        text = re.sub(r"\bwcf-(?:[0-9a-f]{32}|[a-z0-9_]{8})\b", "wcf-<RANDOM>", text)
        # The mark of one launch of a job.
        text = re.sub(r":run-[0-9a-f]{16}\b", ":run-<RANDOM>", text)
        if self.trunk is not None:
            names = {value: name for name, value in self.trunk.names.items() if re.fullmatch(r"[0-9a-f]{40}", value)}
            text = re.sub(r"\b[0-9a-f]{40}\b", lambda found: f"${names[found[0]]}" if found[0] in names else found[0], text)
        return text.replace(f"127.0.0.1:{self.port}", "<HUB>") if self.port else text

    def end(self):
        # The folder for the sockets of a kept sandbox is not in the scene.
        for record in self.runtime.glob("functional/*/" + SHORT):
            place = Path(record.read_text("utf-8"))
            if re.fullmatch(r"/tmp/wcf-[a-z0-9_]{8,32}", str(place)):
                shutil.rmtree(place, ignore_errors=True)
        if self.servers is not None:
            self.servers.__exit__()
        super().end()


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(views.main, sys.argv[1:], Scene)
