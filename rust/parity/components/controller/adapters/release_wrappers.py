#!/usr/bin/env python3
"""The cases of `release_txn` (`c15a-*`): the wrapper, and the scene that they run in.

1. `call(NAME, ROOT, REV, *args, **options)` runs `controller.release_txn.<NAME>` with the policy
   committed at REV of the repository ROOT, as the Rust op `release_txn.call` does. The names in
   ROOTLESS take neither ROOT nor REV.

2. `release_wrappers.py SCENE -- COMMAND [ARG ...]` runs COMMAND (one side) once per call of SCENE.
   It prints the frame, every process that the side started, in one order, and what changed in the
   repositories and in the releases.

PATH holds one directory with four recording programs and nothing else, so a real `gh` can never be
found. Nothing connects anywhere: the only remote is a bare repository of the scene.
    git     the real one, with its own error text hidden as in `gitops_wrappers.py`
    gh      a small model of `gh release`, whose releases lie in a file of the scene
    tool    the policy's build (`tool build VERSION COMMIT`) and verify (`tool verify ARTIFACT
            VERSION COMMIT TAG`) command. Each build has other bytes, as a real one can have
    sleep   returns at once

SCENE is {"setup": [ACTION, ...], "calls": [CALL, ...]}. An ACTION is one of `gitops_wrappers.py`
(whose `$NAME`s work here too; `$root` is the scene's directory) or:
    {"land": MESSAGE, "as": NAME}   a commit on the branch that `repo` is on, with a policy. Also:
        "version": V     the version_change policy, V in pyproject.toml; without it, the
                         conventional_commit one
        "edit": [...]    changes of the policy, as in `policy_wrappers.py`, which also stay
        "raw": TEXT      this text as the policy, for this commit only; null: no policy
        "files": {...}, "push": false
    {"tag": TAG, "at": COMMIT}   an annotated tag, pushed. Also "message", "light": true, "push": false
    {"release": TAG, "at": COMMIT}   a published release with good assets for COMMIT. Also
        "assets": {NAME: TEXT}, where the text {"sums": {NAME: TEXT}} is a checksums file, and
        "draft": true
    {"forget": TAG}   removes the release
A MESSAGE or TEXT may be made as in `policy_wrappers.py` ("join", "block", "repeat"), or {"hex": BYTES}.

CALL is {"call": NAME, "args": [...], "options": {...}} and optionally:
    before   actions to run first
    on       [RULE, ...]: what happens at some process. The first rule that fits counts. A RULE has
             "at", words that start with the program and must all be in its arguments; "nth": N, only
             the Nth such process; and
             "do": [ACTION, ...]                  run just before it
             "exit", "out", "err", "hang"         the answer, in place of the program's own
             "late": true                         the program runs first: its answer was lost
    without  a program that is not there
    quiet    true: do not print the processes

With "stops": {"call": CALL, "then": [CALL, ...]} in place of "calls", CALL runs once for each
process that it starts, each time in a new copy of the scene, and the side is killed after that
process. Then the calls of "then" run. Two stops that leave the same state are resumed once.

"variants": {NAME: [CALL, ...]} runs each list of calls in its own new copy of the scene.
"""
import copy
import dataclasses
import difflib
import hashlib
import json
import marshal
import os
import re
import shutil
import signal
import subprocess
import sys
import time
import traceback
from pathlib import Path

import gitops_wrappers as gitops
import release_recorder

REPOSITORY = "owner/name"
PROGRAMS = ("git", "gh", "tool", "sleep")
POLICY = {
    "schema_version": 1,
    "trunk": {"branch": "main", "remote": "origin"},
    "forge": {"kind": "github", "repository": REPOSITORY},
    "milestone_branches": {
        "enabled": False,
        "branch_format": "milestone/{work_item_id}",
        "pull_request": {"draft": True, "ready_requires_green_checks": True}},
    "release": {
        "enabled": True,
        "trigger": "conventional_commit",
        "change_types": {"feat": "minor", "fix": "patch", "docs": "none", "chore": "none"},
        "version_scheme": "semver",
        "tag_format": "v{version}",
        "abandoned_tags": [],
        "build": {"kind": "command", "argv": ["tool", "build", "{version}", "{commit}"], "env": {"BUILD_TAG": "{tag}"}},
        "verify": {"kind": "command", "argv": ["tool", "verify", "{artifact}", "{version}", "{commit}", "{tag}"]},
        "artifacts": {"paths": ["dist/pkg-{version}.txt"], "checksums": "SHA256SUMS"},
        "publication": {"kind": "github_release", "title": "Release {tag}", "notes": "pkg {tag}\n"}}}
#: The functions that need no context.
ROOTLESS = {"constants", "parse_checksums", "render_checksums", "write_checksums", "sha256_file", "run_command"}
CONSTANTS = ("STATES", "SUCCESS_STATES", "PUBLISHING_STATES", "TAGS_REFSPEC", "TAG_VISIBILITY_DELAYS")


# ------------------------------------------------------------------ the wrapper

def plain(value):
    """A result as JSON: dataclasses as dicts, paths as texts."""
    from controller import release_notes, release_txn

    if isinstance(value, (list, tuple)):
        return [plain(item) for item in value]
    if isinstance(value, release_txn.Classification):
        return {**dataclasses.asdict(value), "succeeded": value.succeeded, "publishes": value.publishes,
                "outputs": value.outputs()}
    if isinstance(value, release_notes.Resolution):
        return {**dataclasses.asdict(value), "summary": value.summary()}
    if dataclasses.is_dataclass(value):
        return dataclasses.asdict(value)
    if isinstance(value, subprocess.CompletedProcess):
        return [value.returncode, value.stdout.decode("utf-8"), value.stderr.decode("utf-8")]
    return str(value) if isinstance(value, Path) else value


def rootless(name, args):
    from controller import release_txn

    if name == "constants":
        found = {key: getattr(release_txn, key) for key in CONSTANTS}
        found = {key: sorted(value) if isinstance(value, frozenset) else value for key, value in found.items()}
        return {**found, "command_timeout_seconds": str(release_txn.command_timeout_seconds())}
    if name == "parse_checksums":
        return release_txn.parse_checksums(bytes.fromhex(args[0]["hex"]) if isinstance(args[0], dict)
                                           else args[0].encode("utf-8"))
    if name == "write_checksums":
        return release_txn.write_checksums(Path(args[0]), args[1], args[2])
    if name == "sha256_file":
        return release_txn.sha256_file(Path(args[0]))
    if name == "run_command":
        return release_txn.run_command(args[0], args[1], Path(args[2]))
    return getattr(release_txn, name)(*args)


def call(name, *args, timeout=None, **options):
    from controller import forge, release_txn, repo_policy

    release_txn.process_command_timeout_seconds = timeout
    if name in ROOTLESS:
        return plain(rootless(name, args))
    root, rev, *args = args
    ctx = release_txn.ReleaseContext(
        repo_root=Path(root), policy=repo_policy.read_committed_policy(Path(root), rev),
        forge=forge.GhForge(REPOSITORY), sleep=lambda seconds: subprocess.run(["sleep", repr(seconds)], check=True))
    for key in ("root", "artifacts_root"):
        if key in options:
            options[key] = Path(options[key])
    if "tagger" in options:
        options["tagger"] = tuple(options["tagger"])
    if name == "asset_set_problems":
        args = (Path(args[0]), *args[1:])
    if name == "range_notes":
        args = (tuple(args[0]), args[1])
    return plain(getattr(release_txn, name)(ctx, *args, **options))


# -------------------------------------------------------------------- the scene

def made(value):
    """A text of the scene."""
    if isinstance(value, dict) and value.keys() != {"hex"}:
        import policy_wrappers

        return policy_wrappers.made(value)
    return value


def artifact(version, commit, nonce="seed"):
    return f"pkg {version} built from {commit}\nnonce {nonce}\n"


def sums(files):
    return "".join(f"{hashlib.sha256(text.encode('utf-8')).hexdigest()}  {name}\n"
                   for name, text in sorted(files.items()))


class Scene(gitops.Scene):
    """The repositories, the releases, and the policy of the next commit."""

    #: The wrapper with this scene, and its operation. `branch_wrappers.py` has another scene.
    MODULE, OP = "release_wrappers", "release_txn.call"
    #: A folder of the scene: `stops` then stops a side before the first process after each change in
    #: it, and after each process that can change something, instead of after every process.
    WATCH = None
    #: The rules of every call, after its own ones.
    RULES = []

    def __init__(self, root, real, names):
        super().__init__(root, real, names)
        self.policy = copy.deepcopy(POLICY)
        self.other = {"version_source": {"kind": "pyproject", "path": "pyproject.toml"}, "change_types": None}
        self.releases = self.root / "releases.json"
        self.assets = self.root / "assets"

    def act(self, action):
        if isinstance(action, list):
            return super().act(action)
        if "land" in action:
            return self.land(action)
        filled = self.fill(action)
        if "tag" in filled:
            kind = [] if filled.get("light") else ["-a", "--cleanup=verbatim", "-m", made(filled.get("message", "a tag\n"))]
            self.git("repo", "tag", *kind, filled["tag"], filled["at"])
            if filled.get("push", True):
                self.git("repo", "push", "-q", "origin", f"refs/tags/{filled['tag']}")
        elif "release" in filled:
            self.release(filled)
        elif "forget" in filled:
            self.save([entry for entry in self.read() if entry["tagName"] != filled["forget"]])
        else:
            super().act(action)

    def land(self, action):
        import policy_wrappers

        release, files = self.policy["release"], {".gitignore": "dist/\n"}
        for key in ("version_source", "change_types"):
            self.other[key] = release.pop(key, None) or self.other[key]
        if "version" in action:
            files["pyproject.toml"] = f'[project]\nname = "pkg"\nversion = "{action["version"]}"\n'
            release.update(trigger="version_change", version_source=self.other["version_source"])
        else:
            release.update(trigger="conventional_commit", change_types=self.other["change_types"])
        policy_wrappers.edited(self.policy, self.fill(action.get("edit", [])))
        files.update(action.get("files", {}))
        place = ".workflow-controller/policy.json"
        if action.get("raw", "") is None:
            super().act({"remove": f"repo/{place}"})
        else:
            files[place] = action.get("raw") or json.dumps(self.policy, indent=2) + "\n"
        for path, text in files.items():
            self.write({"write": f"repo/{path}", "text": text})
        self.git("repo", "add", "-A")
        message = made(self.fill(action["land"]))
        if isinstance(message, dict):
            # `git commit` would change a message that is not UTF-8.
            who = f"Parity <parity@example.invalid> {946684800 + 60 * len(self.names)} +0000"
            head = "\n".join([f"tree {self.git('repo', 'write-tree').strip()}",
                              f"parent {self.git('repo', 'rev-parse', 'HEAD').strip()}",
                              f"author {who}", f"committer {who}", "\n"])
            self.write({"write": "message", "hex": (head.encode("utf-8") + bytes.fromhex(message["hex"])).hex()})
            found = self.git("repo", "hash-object", "-t", "commit", "-w", str(self.root / "message")).strip()
            self.git("repo", "update-ref", "HEAD", found)
        else:
            self.write({"write": "message", "text": message + "\n"})
            self.git("repo", "commit", "-q", "--allow-empty", "--no-verify", "--cleanup=verbatim", "-F",
                     str(self.root / "message"))
        self.names[action["as"]] = self.git("repo", "rev-parse", "HEAD").strip()
        if action.get("push", True):
            self.git("repo", "push", "-q", "origin", "HEAD:refs/heads/main")

    def read(self):
        return json.loads(self.releases.read_text("utf-8")) if self.releases.exists() else []

    def save(self, releases):
        self.releases.write_text(json.dumps(releases), "utf-8")

    def release(self, action):
        tag = action["release"]
        assets = action.get("assets")
        if assets is None:
            assets = {f"pkg-{tag[1:]}.txt": artifact(tag[1:], action["at"])}
            assets["SHA256SUMS"] = sums(assets)
        folder = self.assets / tag
        shutil.rmtree(folder, ignore_errors=True)
        folder.mkdir(parents=True)
        for name, text in assets.items():
            text = sums(text["sums"]) if isinstance(text, dict) else text
            (folder / name).write_text(text, "utf-8")
        self.save([*self.read(), {"tagName": tag, "isDraft": action.get("draft", False), "title": "seeded",
                                  "notes": "seeded", "assets": sorted(assets)}])

    def copy(self, root):
        shutil.copytree(self.root, root, symlinks=True)
        other = type(self)(root, self.real, {**self.names, "root": str(root)})
        other.policy, other.other = copy.deepcopy(self.policy), copy.deepcopy(self.other)
        return other

    def state(self):
        lines = super().state()
        # What a tag object says, next to the ref that names it.
        for folder in ("repo", "origin.git"):
            tags = self.git(folder, "for-each-ref", "--format=%(refname:short)%00%(objecttype)%00%(*objectname)%00"
                            "%(taggername) %(taggeremail)%00%(contents)%01", "refs/tags", check=False)
            for tag in tags.split("\x01"):
                if tag.strip("\n"):
                    lines.append(f"{folder}: tag {json.dumps(tag.lstrip(chr(10)).split(chr(0)), ensure_ascii=False)}")
        for entry in self.read():
            folder = self.assets / entry["tagName"]
            digests = {name: hashlib.sha256((folder / name).read_bytes()).hexdigest()[:16] for name in entry["assets"]}
            lines.append(f"release {json.dumps({**entry, 'assets': digests}, ensure_ascii=False)}")
        return lines


# -------------------------------------------------------- the recording programs

#: Reading a policy checks some twenty names with Git. Those calls write nothing, depend on nothing and
#: belong to the `c7-policy-*` cases, so they are not recorded.
SHIM = """#!/bin/sh
[ {program} = git ] && [ "$1" = check-ref-format ] && exec {real} "$@"
exec {python} -ISc 'import sys
sys.pycache_prefix = "{cache}"
sys.path.insert(0, "{folder}")
import release_recorder
sys.exit(release_recorder.record("{control}", "{program}", sys.argv[1:]))' "$@"
"""


def show(out="", err="", status=0):
    return out.encode("utf-8"), err.encode("utf-8"), status


def run_gh(scene, argv):
    """The answer of `gh release ...`, and its effect. Only what `forge` sends is known."""
    if argv[-2:] != ["--repo", REPOSITORY] or argv[0] != "release":
        return show(err=f"the model of gh does not know {argv}\n", status=gitops.FAILED)
    verb, tag, *rest = argv[1:-2]
    releases = scene.read()
    found = next((entry for entry in releases if entry["tagName"] == tag), None)
    folder = scene.assets / tag
    if verb == "create":
        at = rest.index("--verify-tag")
        flags = rest[at:]
        if flags[1] != "--title" or flags[3] != "--notes" or len(flags) != 5:
            return show(err=f"the model of gh does not know {argv}\n", status=gitops.FAILED)
        tags = scene.git("origin.git", "tag", "-l", tag)
        if not tags.strip() or found:
            return show(err=f"no tag {tag}, or a release with that name\n", status=1)
        found = {"tagName": tag, "isDraft": False, "title": flags[2], "notes": flags[4], "assets": []}
        releases.append(found)
        rest = rest[:at]
    elif found is None:
        return show(err="release not found\n", status=1)
    url = f"https://github.com/{REPOSITORY}/releases/tag/{tag}"
    if verb == "view":
        assets = [{"name": name, "size": (folder / name).stat().st_size} for name in found["assets"]]
        return show(json.dumps({"tagName": tag, "isDraft": found["isDraft"], "assets": assets, "url": url}) + "\n")
    if verb == "download":
        for name in found["assets"]:
            if os.path.lexists(os.path.join(rest[1], name)):
                return show(err="already exists\n", status=1)
            shutil.copyfile(folder / name, os.path.join(rest[1], name))
        return show()
    if verb in ("create", "upload"):
        folder.mkdir(parents=True, exist_ok=True)
        for file in rest:
            name = os.path.basename(file)
            if name in found["assets"]:
                return show(err="asset under the same name already exists\n", status=1)
            shutil.copyfile(file, folder / name)
            found["assets"].append(name)
    elif verb == "edit" and rest == ["--draft=false"]:
        found["isDraft"] = False
    else:
        return show(err=f"the model of gh does not know {argv}\n", status=gitops.FAILED)
    scene.save(releases)
    return show(url + "\n")


def run_tool(argv, builds):
    if argv[0] == "build":
        _, version, commit = argv
        os.makedirs("dist", exist_ok=True)
        with open(f"dist/pkg-{version}.txt", "w", encoding="utf-8") as handle:
            handle.write(artifact(version, commit, f"{builds}"))
        return show(f"built {version}\n")
    if argv[0] == "verify":
        _, path, version, commit, tag = argv
        with open(path, encoding="utf-8") as handle:
            first = handle.readline().rstrip("\n")
        good = (os.path.basename(path) == f"pkg-{version}.txt" and tag == f"v{version}"
                and first == f"pkg {version} built from {commit}")
        return show() if good else show(f"{first}\n", "not the artifact of this commit\n", 1)
    return show(err=f"unknown command {argv}\n", status=2)


def answer(plan, rule, program, argv, earlier):
    """What a recording program prints, and its exit status, when more than the real Git is needed."""
    own = dict(os.environ)

    def scene():
        os.environ.clear()
        os.environ.update(plan["env"])
        return sys.modules[plan["module"]].Scene(plan["root"], plan["real"], plan["names"])

    for action in rule.get("do", []):
        try:
            scene().act(action)
        except BaseException as failed:
            Path(plan["root"], "failed").write_text(f"{action}: {failed}", "utf-8")
            raise
    os.environ.clear()
    os.environ.update(own)
    time.sleep(rule.get("hang", 0))
    answered = rule.keys() & {"exit", "out", "err"}
    out, err, status = b"", b"", 0
    if not answered or rule.get("late"):
        if program == "git":
            ran = subprocess.run(["git", *argv], executable=plan["real"], stdout=subprocess.PIPE,
                                 stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL, timeout=60)
            out, status = ran.stdout, ran.returncode
            err = b"<stderr of git %s>\n" % release_recorder.subcommand(argv).encode() if status else b""
        elif program == "gh":
            out, err, status = sys.modules[plan["module"]].run_gh(scene(), argv)
        elif program == "tool":
            out, err, status = run_tool(argv, plan["builds"] + sum(old["argv"][:1] == ["build"] for old in earlier))
    if answered:
        out, err, status = show(rule.get("out", ""), rule.get("err", ""), rule.get("exit", 0))
    return out, err, status


# --------------------------------------------------------------------- one call

def install(scene, without, cache):
    folder, written = scene.root / "bin", scene.root / "bin.new"
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir()
    written.mkdir()
    for program in PROGRAMS:
        if program != without:
            (written / program).write_text(SHIM.format(
                python=sys.executable, real=scene.real, folder=str(Path(__file__).resolve().parent),
                cache=cache, control=str(scene.root / "control"), program=program), "utf-8")
    # Several scenes run at once, each in a thread. A child that another thread starts holds what this
    # process has open for writing until its `exec`, and a program that is open for writing cannot be
    # started ("Text file busy"). So another process writes the programs that are started.
    subprocess.run(["install", "-m", "755", "-t", folder, *sorted(written.iterdir())], check=True)
    shutil.rmtree(written)


def start(scene, spec, command, stop=None):
    """Runs one call on a side: the finished process, and the processes that it started."""
    cache = str(Path(os.environ["HOME"]).resolve() / "cache")
    install(scene, spec.get("without"), cache)
    # The prompt variables are set the other way round, so that the record shows a side setting them.
    # The dates make a tag that the side creates the same on both sides.
    env = {**os.environ, "PYTHONPYCACHEPREFIX": cache, "PATH": str(scene.root / "bin"), "TMPDIR": str(scene.root / "tmp"),
           "GIT_TERMINAL_PROMPT": "1", "GH_PROMPT_DISABLED": "0", "GIT_COMMITTER_DATE": "1000000000 +0000"}
    # The name of a tagger must come from the side: the repository has another one.
    for name in ("PWD", "PYTHONDONTWRITEBYTECODE", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"):
        env.pop(name, None)
    log = scene.root / "calls.log"
    log.unlink(missing_ok=True)
    scene.builds = getattr(scene, "builds", 0) + 1
    (scene.root / "control").write_bytes(marshal.dumps({
        "real": scene.real, "root": str(scene.root), "log": str(log), "env": env, "names": scene.names,
        "on": scene.fill(spec.get("on", [])) + scene.RULES, "stop": stop, "builds": 100 * scene.builds,
        "module": scene.MODULE, "watch": scene.WATCH and str(scene.root / scene.WATCH)}))
    request = {"op": scene.OP, "args": [spec["call"], *scene.fill(spec.get("args", []))],
               "kwargs": scene.fill(spec.get("options", {}))}
    done = subprocess.run(command, input=json.dumps(request).encode("utf-8"), cwd=scene.root, env=env,
                          capture_output=True, timeout=90)
    if (scene.root / "failed").exists():
        raise SystemExit((scene.root / "failed").read_text("utf-8"))
    if done.returncode not in (0, -signal.SIGKILL if stop else 0) or done.stderr:
        sys.stderr.write(done.stderr.decode("utf-8", "replace"))
        raise SystemExit(f"{spec['call']}: the side exited {done.returncode}")
    return done, release_recorder.read_log(log)


def processes(entries, root):
    out, last = [], {}
    for entry in entries:
        env = " ".join([f"{k}={v}" for k, v in sorted(entry["env"].items())] + [f"-{k}" for k in entry["gone"]])
        if env != last.get(entry["program"]):
            out.append(f"   env of {entry['program']}: {env or 'unchanged'}")
            last[entry["program"]] = env
        where = "" if entry["cwd"] == str(root) else f" (in {entry['cwd']})"
        out.append(f"   {entry['program']} {json.dumps(entry['argv'], ensure_ascii=False)} stdin={entry['stdin']}{where}")
    return out


def act_all(scene, actions, out):
    known = set(scene.names)
    for action in actions:
        scene.act(action)
    out += [f"{name} = {commit}" for name, commit in scene.names.items() if name not in known]


def perform(scene, spec, command, out):
    """One call: its frame, its processes and the changes."""
    act_all(scene, spec.get("before", []), out)
    before = scene.state()
    done, entries = start(scene, spec, command)
    out.append(f"== {spec['call']} {json.dumps(spec.get('args', []), ensure_ascii=False)}")
    if spec.get("options"):
        out.append(f"   {json.dumps(spec['options'], ensure_ascii=False)}")
    tag, _, payload = done.stdout.partition(b"\n")
    out.append(tag.decode() + " " + gitops.readable(payload))
    if not spec.get("quiet"):
        out += processes(entries, scene.root)
    changes = list(difflib.unified_diff(before, scene.state(), n=0, lineterm=""))[2:]
    out += ["   " + line for line in changes if not line.startswith("@@")]


def masked(text, root):
    key = hashlib.sha256(str(Path(root) / "repo/.git").encode("utf-8")).hexdigest()  # of the bindings
    text = text.replace(str(root), "<ROOT>").replace(key, "<KEY>")
    return re.sub(r"(release-assets|release-publish|trailer-parse)-\w{8}", r"\1-XXXXXXXX", text)


def stopped(scene, spec, command, stop):
    """The copy of the scene after a stop at one process: what was left, or None and the answer of
    the side when nothing was stopped, because there were fewer processes."""
    place = scene.copy(Path(os.environ["HOME"]).resolve() / "-".join(["stop", *map(str, stop)]) / "scene")
    done, entries = start(place, spec, command, stop)
    if done.returncode == 0:
        return place, None, [masked(done.stdout.decode("utf-8", "replace"), place.root)], []
    last = processes(entries[-1:], place.root)[-1].strip()
    state = [masked(line, place.root) for line in place.state()]
    return place, last, [line for line in state if not line.startswith("tmp: ")], \
        [line for line in state if line.startswith("tmp: ")]


def stopping_points(scene, entries):
    """Where a call with these processes is stopped: [WHEN, NUMBER] of each."""
    if not scene.WATCH:
        return [["after", number] for number in range(1, len(entries) + 1)]
    points, last = [], None
    for number, entry in enumerate(entries, start=1):
        if number > 1 and entry["marks"] != last:
            points.append(["before", number])
        last = entry["marks"]
        if scene.changes(entry):
            points.append(["after", number])
    return points


def stop_everywhere(scene, stops, command, out):
    from concurrent.futures import ThreadPoolExecutor

    before = scene.state()
    _, entries = start(scene.copy(Path(os.environ["HOME"]).resolve() / "whole" / "scene"), stops["call"], command)
    points = stopping_points(scene, entries)
    with ThreadPoolExecutor(4) as pool:
        found = list(pool.map(lambda stop: stopped(scene, stops["call"], command, stop), points))
    seen = {}
    before = [masked(line, scene.root) for line in before]
    for (when, number), (place, last, state, left) in zip(points, found):
        if last is None:
            raise SystemExit(f"process {number} was not reached again: {state[0][:2000]}")
        out.append(f"== stopped {when} process {number}: {masked(last, place.root)}")
        out += [f"   left {line}" for line in left]
        key = "\n".join(state)
        if key in seen:
            out.append(f"   the state {seen[key]}")
            continue
        seen[key] = f"{when} process {number}"
        out += ["   " + line for line in list(difflib.unified_diff(before, state, n=0, lineterm=""))[2:]
                if not line.startswith("@@")]
        resumed = []
        for spec in stops["then"]:
            perform(place, {"quiet": True, **spec}, command, resumed)
        out += [masked(line, place.root) for line in resumed]


def vary(scene, variants, command, out):
    from concurrent.futures import ThreadPoolExecutor

    def one(number, calls):
        place = scene.copy(Path(os.environ["HOME"]).resolve() / f"variant-{number}" / "scene")
        lines = []
        for spec in calls:
            perform(place, spec, command, lines)
        return [masked(line, place.root) for line in lines]

    with ThreadPoolExecutor(4) as pool:
        for name, lines in zip(variants, pool.map(one, range(len(variants)), variants.values())):
            out += [f"==== {name}", *lines]


def main(argv, kind=Scene):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    (root / "tmp").mkdir(parents=True)
    scene = kind(root, shutil.which("git"), {"root": str(root)})
    scene.start()
    scene.git("repo", "config", "user.name", "Nobody")
    scene.git("repo", "config", "user.email", "nobody@example.invalid")
    out = [f"base = {scene.names['base']}"]
    act_all(scene, spec.get("setup", []), out)
    if "stops" in spec:
        stop_everywhere(scene, spec["stops"], argv[2:], out)
    vary(scene, spec.get("variants", {}), argv[2:], out)
    for call_spec in spec.get("calls", []):
        perform(scene, call_spec, argv[2:], out)
    text = masked("\n".join(out) + "\n", root)
    text = re.sub(r"(.)\1{999,}", lambda found: f"<{len(found[0])} times {found[1]}>", text)
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


def run_as_script(run, *args):
    try:
        sys.exit(run(*args))
    except SystemExit as stop:
        if isinstance(stop.code, str):
            sys.stderr.write(f"SETUP-FAILED: {stop.code}\n")
            sys.exit(gitops.FAILED)
        raise
    except Exception:
        # A broken scene is no result, also when it breaks in the same way on both sides.
        traceback.print_exc()
        sys.stderr.write("SETUP-FAILED\n")
        sys.exit(gitops.FAILED)


if __name__ == "__main__":
    run_as_script(main, sys.argv[1:])
