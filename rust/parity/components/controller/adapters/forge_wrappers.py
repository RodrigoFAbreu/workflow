#!/usr/bin/env python3
"""The cases of `forge` and `checkpoint_claims` (`c5-*`): the wrapper and the scene they run in.

1. `call(NAME, *args, **options)` runs `controller.<NAME>`, as the Rust op `forge.call` does. NAME
   is "forge.<function or GhForge method>" or "checkpoint_claims.<function>".

2. `forge_wrappers.py SCENE -- COMMAND [ARG ...]` runs COMMAND (one side) once per call of SCENE and
   prints the frame, every `gh` and `git` process with its arguments, changed environment variables
   and standard input, and what changed in the repositories.

PATH holds one directory with two recording programs, so no real `gh` can ever be found. `git` is
the one of `gitops_wrappers.py`, whose docstring has the setup, the actions and the replies of
`git`. `$root` in any string is the scene's directory. Two more actions:
    {"fifo": PATH}, {"sparse": PATH, "size": BYTES}

CALL is {"call": NAME, "args": [...], "options": {...}} and optionally:
    before    actions to run first
    git       the scripted answers of `git`; null: the real one, which is also used after the last
    program   "missing", "denied", "no-shebang" or "bad-interpreter": what stands for `gh`
    gh        the scripted answers of `gh`, in order; a call without one is an error of the case:
              {"out" or "out_hex", "err" or "err_hex", "exit", "signal", "hang": seconds}, and
              "vanish": true to remove `gh` afterwards. Instead of "out", JSON made from RECORDS:
              {"like": NAME, "with": {...}, "drop": [KEY, ...]}        one record
              {"like": NAME, "each": [{...}, ...]} or {..., "times": N} a list of them
"""
import dataclasses
import difflib
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

import git_settings
import gitops_wrappers as gitops

FAILED = 97
OID = "a" * 40
#: What `gh` prints for a sound answer.
RECORDS = {
    "pr": {"number": 7, "state": "OPEN", "isDraft": True, "headRefName": "milestone/wi-1", "headRefOid": OID,
           "baseRefName": "main", "isCrossRepository": False, "url": "https://github.com/owner/name/pull/7",
           "mergedAt": None, "mergeCommit": None, "title": "feat: a title", "body": "the body\n",
           "mergeStateStatus": "CLEAN"},
    "run": {"databaseId": 10, "workflowName": "Main", "status": "completed", "conclusion": "success",
            "attempt": 1, "url": "https://github.com/owner/name/actions/runs/10"},
    "release": {"tagName": "v1.0.0", "isDraft": False, "url": "https://github.com/owner/name/releases/tag/v1.0.0",
                "assets": [{"name": "pkg.whl", "size": 11}, {"name": "SHA256SUMS", "size": 4}]},
    "check": {"name": "build", "state": "SUCCESS", "bucket": "pass"},
    "repository": {"nameWithOwner": "owner/name", "url": "https://github.com/owner/name"},
}
FORGE_CONSTANTS = ("PR_FIELDS", "RELEASE_FIELDS", "CHECK_FIELDS", "RUN_FIELDS", "REPORT_QUERY_FIELDS",
                   "REPORT_QUERY_LIMIT", "PR_LIST_LIMIT", "pr_list_limit", "CHECK_BUCKETS", "PR_STATES",
                   "GH_EXIT_CHECKS_PENDING", "FORGES")
CLAIMS_CONSTANTS = ("CLAIMS_RELDIR", "WITNESS_SCHEMA_VERSION", "WITNESS_STATUSES", "OPEN_STATUSES",
                    "RESOLUTION_TIME_KEYS", "STATE_PATH", "INSTALLATION_RECORD_PATH",
                    "LIFECYCLE_MIN_RELEASE", "MAX_BYTES", "REMEDIES", "CAUSES")


# ------------------------------------------------------------------ the wrapper

def plain(value):
    """A result as JSON: a dataclass, or several, as dicts."""
    if isinstance(value, (list, tuple)):
        return [plain(item) for item in value]
    return dataclasses.asdict(value) if dataclasses.is_dataclass(value) else value


def constant(module, name):
    value = getattr(module, name)
    if name == "FORGES":
        return sorted(value)
    return value() if callable(value) else sorted(value) if isinstance(value, frozenset) else value


def call(name, *args, timeout=None, **options):
    from controller import gitrepo

    gitrepo.process_timeout_seconds = timeout
    module, name = name.split(".")
    return (forge_call if module == "forge" else claims_call)(name, args, options)


def forge_call(name, args, options):
    from controller import forge

    forge.process_pr_list_limit = options.pop("pr_list_limit", None)
    if name == "constants":
        return {key: constant(forge, key) for key in FORGE_CONSTANTS}
    if name == "same_text":
        return forge.same_text(*args)
    if name == "vet_gh":
        return forge.vet_gh(args[0], Path(args[1]))
    if name == "adapter_for":
        adapter = forge.adapter_for(*args)
        return {"kind": adapter.kind, "repository": adapter.implementation("owner/name").repository,
                "capabilities": dataclasses.asdict(adapter.capabilities)}
    root = options.pop("vet_root", None)
    gh = forge.GhForge(options.pop("repository", "owner/name"), gh=options.pop("gh", "gh"),
                       vet_root=None if root is None else Path(root))
    if name in ("create_release", "upload_assets"):
        args = (args[0], [Path(file) for file in args[1]], *args[2:])
    if name == "download_assets":
        args = (args[0], Path(args[1]))
    return plain(getattr(gh, name)(*args, **options))


class Managed:
    """The one attribute of a `ManagedRepo` that `check` reads."""

    def __init__(self, root):
        self.root = Path(root)


def claims_call(name, args, options):
    from controller import checkpoint_claims, gitrepo

    if name == "constants":
        return {key: constant(checkpoint_claims, key) for key in CLAIMS_CONSTANTS}
    if name == "check":
        return checkpoint_claims.check(Managed(args[0]), args[1], gitrepo.subprocess_runner(), **options)
    if name in ("claim_path", "witness_path"):
        return str(getattr(checkpoint_claims, name)(Path(args[0]), args[1]))
    return getattr(checkpoint_claims, name)(*args, **options)


# -------------------------------------------------------------------- the scene

class Scene(gitops.Scene):
    def act(self, action):
        filled = self.fill(action)
        if isinstance(filled, dict) and "fifo" in filled:
            os.mkfifo(self.path(filled["fifo"]))
        elif isinstance(filled, dict) and "sparse" in filled:
            with open(self.path(filled["sparse"]), "wb") as handle:
                handle.truncate(filled["size"])
        else:
            super().act(action)

    def state(self):
        """The repositories, and what lies in the claims directory's place."""
        found = []
        for folder, folders, files in os.walk(self.root / "repo" / ".git" / "ai-workflow"):
            found += [f"claims: {os.path.relpath(os.path.join(folder, name), self.root)}"
                      for name in sorted(folders + files)]
        return super().state() + sorted(found)


# ------------------------------------------------------------- the recording gh

SHIM = """#!{python} -I
import sys
sys.dont_write_bytecode = True
sys.path.insert(0, {folder!r})
import forge_wrappers
sys.exit(forge_wrappers.gh({control!r}, sys.argv[1:]))
"""


def printed(reply):
    """The standard output of a scripted answer."""
    if "out_hex" in reply:
        return bytes.fromhex(reply["out_hex"])
    if "like" not in reply:
        return reply.get("out", "").encode("utf-8")
    base = RECORDS[reply["like"]]
    if "times" in reply:
        value = [base] * reply["times"]
    elif "each" in reply:
        value = [{**base, **changes} for changes in reply["each"]]
    else:
        value = {key: item for key, item in {**base, **reply.get("with", {})}.items()
                 if key not in reply.get("drop", [])}
    return json.dumps(value).encode("utf-8") + b"\n"


def gh(control, argv):
    """What the recording `gh` does: write the call down, then give the next scripted answer."""
    plan = json.loads(Path(control).read_text("utf-8"))
    log = Path(plan["log"])
    done = len(log.read_text("utf-8").splitlines()) if log.exists() else 0
    null = os.path.samestat(os.fstat(0), os.stat(os.devnull))
    entry = {"argv": argv, "stdin": "null" if null else repr(sys.stdin.buffer.read()), "cwd": os.getcwd(),
             "env": {name: value for name, value in os.environ.items() if plan["env"].get(name) != value},
             "gone": sorted(plan["env"].keys() - os.environ.keys()), "scripted": done < len(plan["replies"])}
    with open(log, "a", encoding="utf-8") as handle:
        handle.write(json.dumps(entry) + "\n")
    if not entry["scripted"]:
        return FAILED
    reply = plan["replies"][done]
    if reply.get("vanish"):
        os.unlink(sys.argv[0])
    time.sleep(reply.get("hang", 0))
    error = bytes.fromhex(reply["err_hex"]) if "err_hex" in reply else reply.get("err", "").encode("utf-8")
    for stream, data in ((sys.stdout, printed(reply)), (sys.stderr, error)):
        stream.buffer.write(data)
        stream.buffer.flush()
    if "signal" in reply:
        os.kill(os.getpid(), reply["signal"])
    return reply.get("exit", 0)


# --------------------------------------------------------------------- one case

def install(scene, spec):
    """`bin/git` and `bin/gh` for one call."""
    gitops.install(scene, {})
    kind, target = spec.get("program", "recorded"), scene.root / "bin" / "gh"
    if kind == "missing":
        return
    texts = {"recorded": SHIM.format(python=sys.executable, folder=str(Path(__file__).resolve().parent),
                                     control=str(scene.root / "gh.json")),
             "denied": "#!/bin/sh\n", "no-shebang": "echo ran\n", "bad-interpreter": "#!/no/such/file\n"}
    target.write_text(texts[kind], "utf-8")
    target.chmod(0o644 if kind == "denied" else 0o755)


def shown(entry):
    return " ".join([f"{k}={v}" for k, v in sorted(entry["env"].items())] + [f"-{k}" for k in entry["gone"]])


def processes(log, program, root, command):
    """One line per recorded process, after a line for each change of its environment."""
    out, last = [], None
    for line in log.read_text("utf-8").splitlines() if log.exists() else []:
        entry = json.loads(line)
        if not entry.get("scripted", True):
            raise SystemExit(f"no scripted answer for gh {entry['argv']}")
        env = shown(entry) if program == "gh" else git_settings.line(entry)
        if env != last:
            out.append(f"   env {env or 'unchanged'}")
            last = env
        where = "" if entry["cwd"] == str(root) else f" (in {entry['cwd']})"
        argv, remark = (entry["argv"], "") if program == "gh" else git_settings.settled(entry, git_settings.is_port(command))
        out.append(f"   {program} {json.dumps(argv, ensure_ascii=False)} stdin={entry['stdin']}{where}{remark}")
    return out


def perform(scene, spec, command, out):
    """One call: its frame, its processes and the changes of the repositories."""
    known = set(scene.names)
    for action in spec.get("before", []):
        scene.act(action)
    out += [f"{name} = {commit}" for name, commit in scene.names.items() if name not in known]
    out.append(f"== {spec['call']} {json.dumps(spec.get('args', []), ensure_ascii=False)}")
    if spec.get("options"):
        out.append(f"   {json.dumps(spec['options'], ensure_ascii=False)}")
    spec = {**spec, **{key: scene.fill(spec[key]) for key in ("args", "options", "gh", "git") if key in spec}}
    install(scene, spec)
    claims = spec["call"].startswith("checkpoint_claims.")
    before = scene.state() if claims else []
    # The prompt variables are set the other way round, so that the record shows a side setting them. All of
    # the scene is the temporary directory, so that where the harness itself runs does not matter.
    env = {**os.environ, "PYTHONPYCACHEPREFIX": str(scene.root / "bin-cache"), "PATH": str(scene.root / "bin"),
           "TMPDIR": str(scene.root), "GIT_TERMINAL_PROMPT": "1", "GH_PROMPT_DISABLED": "0"}
    env.pop("PYTHONDONTWRITEBYTECODE", None)
    logs = {name: scene.root / f"{name}.jsonl" for name in ("git", "gh")}
    for log in logs.values():
        log.unlink(missing_ok=True)
    (scene.root / "control.json").write_text(json.dumps({
        "real": scene.real, "root": str(scene.root), "log": str(logs["git"]), "env": env, "names": scene.names,
        "replies": spec.get("git", []), "race": None, "texts": False}), "utf-8")
    (scene.root / "gh.json").write_text(json.dumps({
        "log": str(logs["gh"]), "env": env, "replies": spec.get("gh", [])}), "utf-8")
    names = set(os.listdir(scene.root))
    request = {"op": "forge.call", "args": [spec["call"], *spec.get("args", [])], "kwargs": spec.get("options", {})}
    done = subprocess.run(command, input=json.dumps(request).encode("utf-8"), cwd=scene.root, env=env,
                          capture_output=True, timeout=90)
    if done.returncode or done.stderr:
        sys.stderr.write(done.stderr.decode("utf-8", "replace"))
        raise SystemExit(f"{spec['call']}: the side exited {done.returncode}")
    tag, _, payload = done.stdout.partition(b"\n")
    out.append(tag.decode() + " " + git_settings.of_answer(gitops.readable(payload), git_settings.is_port(command)))
    out += processes(logs["git"], "git", scene.root, command) + processes(logs["gh"], "gh", scene.root, command)
    used = len(logs["gh"].read_text("utf-8").splitlines()) if logs["gh"].exists() else 0
    left = len(spec.get("gh", [])) - used
    if left:
        out.append(f"   {left} answers of gh not used")
    out += [f"   new {name}" for name in sorted(set(os.listdir(scene.root)) - names)
            if name not in ("git.jsonl", "gh.jsonl", "bin-cache")]
    if claims:
        changes = list(difflib.unified_diff(before, scene.state(), n=0, lineterm=""))[2:]
        out += ["   " + line for line in changes if not line.startswith("@@")]


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    root.mkdir(parents=True)
    scene = Scene(root, shutil.which("git"), {"root": str(root)})
    scene.start()
    for action in spec.get("setup", []):
        scene.act(action)
    out = [f"{name} = {commit}" for name, commit in scene.names.items() if name != "root"]
    for call_spec in spec["calls"]:
        perform(scene, call_spec, argv[2:], out)
    text = ("\n".join(out) + "\n").replace(str(root), "<ROOT>")
    text = re.sub(r"(.)\1{999,}", lambda found: f"<{len(found[0])} times {found[1]}>", text)
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
