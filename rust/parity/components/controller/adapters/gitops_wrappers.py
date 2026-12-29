#!/usr/bin/env python3
"""The Git boundary's cases (`c4-*`): the wrapper that they call, and the scene that they run in.

1. `call(name, *args, **options)` runs `controller.gitrepo.<name>`, as the Rust op
   `gitrepo.call` does.

2. `gitops_wrappers.py SCENE -- COMMAND [ARG ...]` builds repositories and runs COMMAND (one
   side: `py_call.py ... gitops_wrappers.call`, or the Rust shim) once per call of SCENE. It
   prints each call's frame, every `git` process the call started, and what changed in the
   repositories. A case starts both its argvs with it, so its stdout is what is compared.

A `git` that stands first on PATH records each call and then runs the real one. It writes down
the arguments, the environment variables that differ from the side's own, and what standard input
is. Git's own error texts change between releases, so a failing real call gets the text "<stderr
of git SUBCOMMAND>" instead (unless the call says `texts`); exact texts come from scripted replies.

SCENE is {"setup": [ACTION, ...], "calls": [CALL, ...]}. The setup starts from `origin.git` (bare)
and its clone `repo`, whose remote `origin` is `../origin.git`. `$NAME` in any string is the
commit that an action stored as NAME; `$base` is the first one. Everything is below one private
directory, `<ROOT>` in the output, and Git never sees a remote that is not a path there.

ACTION, one of:
    ["git", DIR, ARG, ...]                        run the real Git in DIR; it must succeed
    {"commit": DIR, "as": NAME, "files": {PATH: TEXT}, "message": TEXT}
    {"write": PATH, "text": TEXT, "mode": "755"}  also {"hex": BYTES}; PATH may be {"hex": BYTES}
    {"remove": PATH}, {"mkdir": PATH}, {"link": PATH, "to": TARGET}

CALL is {"call": NAME, "args": [...], "options": {...}} and optionally:
    before    actions to run first
    replies   scripted answers of `git`, used in order before the real one:
              {"out" or "out_hex", "err" or "err_hex", "exit", "signal", "hang": seconds};
              null: the real one
    race      {"at": SUBCOMMAND, "do": [ACTION, ...]}: run just before that Git call
    git       "missing", "denied", "no-shebang" or "bad-interpreter": what PATH holds instead
    texts     true: keep Git's own error texts
"""
import dataclasses
import difflib
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

from git_settings import NO_TIDYING

FAILED = 97
CONSTANTS = ("QUIET_READ_OPTIONS", "DELETED_MARKER", "LANDING_CONFIG", "LANDING_FETCH_CONFIG",
             "LANDING_REF_PREFIX", "NO_COMMIT_GRAPH")
#: The functions whose first argument is not a repository.
ROOTLESS = {"parse_trailers", "status_path", "check_landing_refspec"}


# ------------------------------------------------------------------ the wrapper

def call(name, *args, timeout=None, env=None, **options):
    from controller import gitrepo

    gitrepo.process_timeout_seconds = timeout
    if name == "constants":
        return {"DEFAULT_TIMEOUT_SECONDS": str(gitrepo.timeout_seconds()),
                **{key: getattr(gitrepo, key) for key in CONSTANTS}}
    if env is not None:
        options["runner"] = gitrepo.subprocess_runner({**os.environ, **env})
    if name not in ROOTLESS:
        args = (Path(args[0]), *args[1:])
    if name == "landing_fetch":
        args = (args[0], Path(args[1]), *args[2:])
    result = getattr(gitrepo, name)(*args, **options)
    if isinstance(result, gitrepo.HeadState):
        return {**dataclasses.asdict(result), "detached": result.detached}
    return str(result) if isinstance(result, Path) else result


# -------------------------------------------------------------------- the scene

def named(path):
    return bytes.fromhex(path["hex"]) if isinstance(path, dict) else os.fsencode(path)


class Scene:
    """The directory with the repositories, and the real Git."""

    def __init__(self, root, real, names):
        self.root, self.real, self.names = Path(root), real, names
        self.seen = []  # the state after the last call

    def fill(self, value):
        if isinstance(value, str):
            return re.sub(r"\$([a-z]\w*)", lambda found: self.names[found[1]], value)
        if isinstance(value, list):
            return [self.fill(item) for item in value]
        if isinstance(value, dict):
            return {self.fill(key): self.fill(item) for key, item in value.items()}
        return value

    def git(self, folder, *args, check=True, more=None):
        # The mark lets a filter of a case tell these calls from the ones it is there to see.
        env = {**os.environ, **NO_TIDYING, "GIT_OPTIONAL_LOCKS": "0", "SCENE_ITSELF": "1"}
        # One minute per stored commit, so that equal trees still give different commits.
        env["GIT_AUTHOR_DATE"] = env["GIT_COMMITTER_DATE"] = f"{946684800 + 60 * len(self.names)} +0000"
        env.update(more or {})
        done = subprocess.run([self.real, "-C", str(self.root / folder), *args], env=env,
                              stdin=subprocess.DEVNULL, capture_output=True, timeout=60)
        if check and done.returncode:
            raise SystemExit(f"setup: git {args} in {folder}: {done.stderr.decode('utf-8', 'replace')}")
        return done.stdout.decode("utf-8", "backslashreplace")

    def act(self, action):
        action = self.fill(action)
        if isinstance(action, list):
            self.git(*action[1:])
        elif "commit" in action:
            folder = action["commit"]
            for path, content in action.get("files", {}).items():
                self.write({"write": f"{folder}/{path}", "text": content})
            self.git(folder, "add", "-A")
            self.git(folder, "commit", "-q", "--allow-empty", "--no-verify", "--cleanup=verbatim",
                     "-m", action.get("message", f"change {action['as']}\n"))
            self.names[action["as"]] = self.git(folder, "rev-parse", "HEAD").strip()
        elif "write" in action:
            self.write(action)
        elif "remove" in action:
            if os.path.lexists(self.path(action["remove"])):
                os.unlink(self.path(action["remove"]))
        elif "mkdir" in action:
            os.makedirs(self.path(action["mkdir"]))
        elif "link" in action:
            os.symlink(action["to"], self.path(action["link"]))
        else:
            raise SystemExit(f"setup: unknown action {action}")

    def path(self, path):
        return os.path.join(os.fsencode(self.root), named(path))

    def write(self, action):
        target = self.path(action["write"])
        os.makedirs(os.path.dirname(target), exist_ok=True)
        data = bytes.fromhex(action["hex"]) if "hex" in action else action["text"].encode("utf-8")
        with open(target, "wb") as handle:
            handle.write(data)
        if "mode" in action:
            os.chmod(target, int(action["mode"], 8))

    def start(self):
        self.git(".", "init", "-q", "--bare", "--initial-branch=main", "origin.git")
        # A push starts the tidying of the receiving repository, and Git gives that side none of NO_TIDYING.
        self.git("origin.git", "config", "receive.autogc", "false")
        self.git(".", "init", "-q", "--initial-branch=main", "repo")
        # For the fetches and merges of the program under test, which gets none of NO_TIDYING.
        self.git("repo", "config", "maintenance.auto", "false")
        self.git("repo", "config", "gc.auto", "0")
        self.git("repo", "remote", "add", "origin", "../origin.git")
        # Git 2.48 and later would add `refs/remotes/origin/HEAD` on a fetch.
        self.git("repo", "config", "remote.origin.followRemoteHEAD", "never")
        self.act({"commit": "repo", "as": "base", "files": {"README.md": "fixture\n"},
                  "message": "Initial commit\n"})
        self.git("repo", "push", "-q", "origin", "main")
        self.git("repo", "fetch", "-q", "origin")

    def state(self):
        """One line per fact of each repository: HEAD, refs, index, status, worktree files."""
        lines = []
        for folder in sorted(path.name for path in self.root.iterdir() if path.is_dir()):
            if folder in ("bin", "tmp"):
                lines += [f"{folder}: {name}" for name in os.listdir(self.root / folder) if folder == "tmp"]
                continue
            top = self.root / folder
            bare = (top / "HEAD").is_file()
            if not bare and not (top / ".git").exists():
                continue
            facts = [f"HEAD {self.git(folder, 'rev-parse', '--symbolic-full-name', 'HEAD', check=False).strip()}"]
            # Not checked: a case may have broken the configuration on purpose.
            facts += self.git(folder, "for-each-ref", "--format=ref %(refname) %(objectname)", check=False).splitlines()
            if not bare:
                for args, label in ((("ls-files", "--stage", "-z"), "index"),
                                    (("status", "--porcelain", "-z", "--ignored", "-uall"), "status")):
                    fields = self.git(folder, "-c", "core.fsmonitor=false", *args, check=False).split("\0")
                    facts += [f"{label} {field!r}" for field in fields if field]
                facts += self.files(top)
                marks = ("MERGE_HEAD", "FETCH_HEAD", "index.lock")
                facts += [f"has .git/{name}" for name in marks if (top / ".git" / name).exists()]
            lines += [f"{folder}: {fact}" for fact in facts]
        return lines

    @staticmethod
    def files(top):
        found = []
        for folder, folders, files in os.walk(os.fsencode(top)):
            folders[:] = [name for name in folders if name != b".git"]
            for name in files:
                full = os.path.join(folder, name)
                shown = os.path.relpath(full, os.fsencode(top))
                if os.path.islink(full):
                    found.append(f"file {shown!r} -> {os.readlink(full)!r}")
                else:
                    with open(full, "rb") as handle:
                        digest = hashlib.sha256(handle.read()).hexdigest()[:16]
                    found.append(f"file {shown!r} {'x' if os.stat(full).st_mode & 0o100 else '-'} {digest}")
        return sorted(found)


# ------------------------------------------------------------ the recording git

SHIM = """#!{python} -I
import runpy, sys
sys.path.insert(0, {folder!r})
sys.argv[1:1] = ["--shim", {control!r}]
runpy.run_path({script!r}, run_name="__main__")
"""


def subcommand(argv):
    """The Git command among the arguments: the first that is no `-C DIR` or `-c SETTING`."""
    rest = list(argv)
    while rest[:1] == ["--no-optional-locks"] or len(rest) > 1 and rest[0] in ("-C", "-c"):
        rest = rest[1 if rest[0] == "--no-optional-locks" else 2:]
    return rest[0] if rest else ""


def shim(control, argv):
    """What the recording `git` does: write the call down, then answer it."""
    plan = json.loads(Path(control).read_text("utf-8"))
    log = Path(plan["log"])
    done = len(log.read_text("utf-8").splitlines()) if log.exists() else 0
    kind = "null" if os.path.samestat(os.fstat(0), os.stat(os.devnull)) else "other"
    stdin = None
    if kind == "other":
        stdin = sys.stdin.buffer.read()
    base = plan["env"]
    env = {name: value for name, value in os.environ.items() if base.get(name) != value}
    # The port adds its settings behind those that the caller gave; the log judges only what was added.
    theirs = base.get("GIT_CONFIG_PARAMETERS")
    if theirs and env.get("GIT_CONFIG_PARAMETERS", "").startswith(theirs + " "):
        env["GIT_CONFIG_PARAMETERS"] = env["GIT_CONFIG_PARAMETERS"][len(theirs) + 1:]
    gone = sorted(base.keys() - os.environ.keys())
    entry = {"argv": argv, "env": env, "gone": gone, "stdin": kind if stdin is None else repr(stdin),
             "cwd": os.getcwd()}
    with open(log, "a", encoding="utf-8") as handle:
        handle.write(json.dumps(entry) + "\n")

    race = plan.get("race")
    if race and race["at"] == subcommand(argv):
        scene = Scene(plan["root"], plan["real"], plan["names"])
        scene_env = dict(os.environ)
        os.environ.update(base)
        for action in race["do"]:
            scene.act(action)
        os.environ.clear()
        os.environ.update(scene_env)

    reply = plan["replies"][done] if done < len(plan["replies"]) else None
    if reply is not None:
        time.sleep(reply.get("hang", 0))
        for stream, name in ((sys.stdout, "out"), (sys.stderr, "err")):
            hexed = reply.get(name + "_hex")
            stream.buffer.write(bytes.fromhex(hexed) if hexed is not None else reply.get(name, "").encode("utf-8"))
            stream.buffer.flush()
        if "signal" in reply:
            os.kill(os.getpid(), reply["signal"])
        return reply.get("exit", 0)
    ran = subprocess.run(["git", *argv], executable=plan["real"], capture_output=True, timeout=60,
                         **({"stdin": subprocess.DEVNULL} if stdin is None else {"input": stdin}))
    sys.stdout.buffer.write(ran.stdout)
    hidden = ran.returncode and ran.stderr and not plan["texts"]
    sys.stderr.buffer.write(b"<stderr of git %s>\n" % subcommand(argv).encode() if hidden else ran.stderr)
    return ran.returncode


# --------------------------------------------------------------------- one case

def install(scene, call_spec):
    """`bin/git` for one call."""
    folder = scene.root / "bin"
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir()
    kind, target = call_spec.get("git", "recorded"), folder / "git"
    if kind == "missing":
        return
    texts = {"recorded": SHIM.format(python=sys.executable, control=str(scene.root / "control.json"),
                                     script=str(Path(__file__).resolve()), folder=str(Path(__file__).resolve().parent)),
             "denied": "#!/bin/sh\n", "no-shebang": "echo ran\n", "bad-interpreter": "#!/no/such/file\n"}
    target.write_text(texts[kind], "utf-8")
    target.chmod(0o644 if kind == "denied" else 0o755)


def readable(data):
    """A payload as text when that loses nothing and leaves no blank at the end of a line, else its repr."""
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        return repr(data)
    plain = all(c == "\n" or c.isprintable() for c in text)
    blank = any(not line or line.endswith(" ") for line in text.removesuffix("\n").split("\n"))
    return text if plain and not blank else repr(data)


def perform(scene, spec, command, out):
    """One call: its frame, its Git calls and the changes of the repositories."""
    known = set(scene.names)
    for action in spec.get("before", []):
        scene.act(action)
    out += [f"{name} = {commit}" for name, commit in scene.names.items() if name not in known]
    spec = {**spec, **{key: scene.fill(spec[key]) for key in ("args", "options", "replies") if key in spec}}
    install(scene, spec)
    before = scene.state() if spec.get("before") or not scene.seen else scene.seen
    only = "git" in spec
    # The prompt variable is set the other way round, so that the record shows the side setting it. The
    # cache keeps the Python side from compiling the Controller again for every call.
    env = {"PYTHONPYCACHEPREFIX": str(scene.root / "bin-cache"), **os.environ, "GIT_TERMINAL_PROMPT": "1",
           "TMPDIR": str(scene.root / "tmp"),
           "PATH": str(scene.root / "bin") + ("" if only else os.pathsep + os.environ["PATH"])}
    env.pop("PYTHONDONTWRITEBYTECODE", None)
    log = scene.root / "calls.jsonl"
    log.unlink(missing_ok=True)
    (scene.root / "control.json").write_text(json.dumps({
        "real": scene.real, "root": str(scene.root), "log": str(log), "env": env, "names": scene.names,
        "replies": spec.get("replies", []), "race": spec.get("race"), "texts": spec.get("texts", False)}), "utf-8")
    request = {"op": "gitrepo.call", "args": [spec["call"], *spec.get("args", [])], "kwargs": spec.get("options", {})}
    done = subprocess.run(command, input=json.dumps(request).encode("utf-8"), cwd=scene.root, env=env,
                          capture_output=True, timeout=90)
    if done.returncode or done.stderr:
        sys.stderr.write(done.stderr.decode("utf-8", "replace"))
        raise SystemExit(f"{spec['call']}: the side exited {done.returncode}")
    tag, _, payload = done.stdout.partition(b"\n")
    out.append(f"== {spec['call']} {json.dumps(spec.get('args', []), ensure_ascii=False)}")
    if spec.get("options"):
        out.append(f"   {json.dumps(spec['options'], ensure_ascii=False)}")
    import git_settings  # the recording `git`, which runs this file alone, has this folder on its path (`SHIM`)
    out.append(tag.decode() + " " + git_settings.of_answer(readable(payload), git_settings.is_port(command)))
    last = None
    for line in log.read_text("utf-8").splitlines() if log.exists() else []:
        entry = json.loads(line)
        env_line = git_settings.line(entry)
        if env_line != last:
            out.append(f"   env {env_line}")
            last = env_line
        where = "" if entry["cwd"] == str(scene.root) else f" (in {entry['cwd']})"
        argv, remark = git_settings.settled(entry, git_settings.is_port(command))
        out.append(f"   git {json.dumps(argv, ensure_ascii=False)} stdin={entry['stdin']}{where}{remark}")
    scene.seen = scene.state()
    changes = [line for line in difflib.unified_diff(before, scene.seen, n=0, lineterm="")][2:]
    out += ["   " + line for line in changes if not line.startswith("@@")]


def main(argv):
    if argv[:1] == ["--shim"]:
        return shim(argv[1], argv[2:])
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    (root / "tmp").mkdir(parents=True)
    scene = Scene(root, shutil.which("git"), {})
    scene.start()
    for action in spec.get("setup", []):
        scene.act(action)
    out = [f"{name} = {commit}" for name, commit in scene.names.items()]
    for call_spec in spec["calls"]:
        perform(scene, call_spec, argv[2:], out)
    text = "\n".join(out) + "\n"
    text = re.sub(r"trailer-parse-\w{8}", "trailer-parse-XXXXXXXX", text.replace(str(root), "<ROOT>"))
    text = re.sub(r"(.)\1{999,}", lambda found: f"<{len(found[0])} times {found[1]}>", text)
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["--shim"]:
        sys.exit(main(sys.argv[1:]))     # it stands for Git, whose exit code it gives
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
