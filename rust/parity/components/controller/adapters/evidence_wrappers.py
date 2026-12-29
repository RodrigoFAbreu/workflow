#!/usr/bin/env python3
"""The cases of `evidence` (`c9-*`): the wrapper that they call, and the scene that they run in.

1. `call(NAME, *args)` runs `controller.evidence.<NAME>`, as the Rust op `evidence.call` does.
   `uncommitted_implementation_state` takes the item's id, phase and checkpoints in place of the
   item. A result that is a dict only by accident of its order is sorted: trailers and statuses.

2. `evidence_wrappers.py SCENE -- COMMAND [ARG ...]` builds the repositories of `gitops_wrappers.py`
   and runs COMMAND (one side) once per call of SCENE. It prints each call's frame and every `git`
   process that the call started.

SCENE is {"setup": [ACTION, ...], "calls": [CALL, ...]}: the actions of `gitops_wrappers.py`, and
    {"state": DIR, "as": NAME, "raw" or "hex" or "json": CONTENT}
        commits CONTENT as the state file of DIR; {"repeat": TEXT, "times": N} may stand in "raw"
    {"message": DIR, "as": NAME, "hex" or "text": MESSAGE, "encoding": NAME}
        an empty commit with exactly these bytes as its message; "encoding" is what it declares
CALL is {"call": NAME, "args": [...]} and optionally "before", "replies", "git" and "texts" as
explained there, and "env", variables of the side.
"""
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import git_settings
import gitops_wrappers as gitops

STATE = "docs/ai-workflow/WORKFLOW_STATE.json"


# ------------------------------------------------------------------ the wrapper

def call(name, *args):
    from controller import evidence

    if name == "constants":
        return {"_STATE_REL_PATH": evidence._STATE_REL_PATH,
                "MILESTONE_IMPLEMENT_PHASES": sorted(evidence.MILESTONE_IMPLEMENT_PHASES)}
    function = getattr(evidence, name)
    if name == "bundle_generation_record_role":
        return function(*args)
    root, *rest = args
    if name == "uncommitted_implementation_state":
        item, phase, checkpoints = rest
        rest = [SimpleNamespace(work_item_id=item, phase=phase, checkpoints=checkpoints)]
    found = function(Path(root), *rest)
    if name == "_run_git":
        return {key: getattr(found, key) for key in ("returncode", "stdout", "stderr")}
    if name == "committed_checkpoint_statuses" and found is not None:
        return sorted([*key, status] for key, status in found.items())
    if name == "commit_trailers" and found is not None:
        return dict(sorted(found.items()))
    return found


# -------------------------------------------------------------------- the scene

class Scene(gitops.Scene):
    def act(self, action):
        if isinstance(action, dict) and "state" in action:
            action = self.fill(action)
            content = action.get("raw", "")
            if isinstance(content, list):
                content = "".join(part["repeat"] * part["times"] if isinstance(part, dict) else part
                                  for part in content)
            if "json" in action:
                content = json.dumps(action["json"], ensure_ascii=False)
            place = {"write": f"{action['state']}/{STATE}"}
            self.write({**place, "hex": action["hex"]} if "hex" in action else {**place, "text": content})
            super().act({"commit": action["state"], "as": action["as"]})
        elif isinstance(action, dict) and "message" in action and "commit" not in action:
            action = self.fill(action)
            folder, encoding = action["message"], action.get("encoding")
            tree, parent = self.git(folder, "rev-parse", "HEAD^{tree}", "HEAD").split()
            person = f"Parity <parity@example.invalid> {946684800 + 60 * len(self.names)} +0000"
            head = f"tree {tree}\nparent {parent}\nauthor {person}\ncommitter {person}\n"
            head += f"encoding {encoding}\n\n" if encoding else "\n"
            message = bytes.fromhex(action["hex"]) if "hex" in action else action["text"].encode("utf-8")
            # The object itself, since `commit` and `commit-tree` change some messages.
            self.write({"write": "message", "hex": (head.encode("utf-8") + message).hex()})
            made = self.git(folder, "hash-object", "-t", "commit", "-w", "--no-filters", str(self.root / "message")).strip()
            self.git(folder, "reset", "-q", "--soft", made)
            self.names[action["as"]] = made
        else:
            super().act(action)


def perform(scene, spec, command, out):
    """One call: its frame and its Git calls."""
    for action in spec.get("before", []):
        scene.act(action)
    root = scene.root
    gitops.install(scene, spec)
    # With another `git` than the recording one, nothing else may be found on PATH.
    path = str(root / "bin") + ("" if "git" in spec else os.pathsep + os.environ["PATH"])
    env = {**os.environ, "PYTHONPYCACHEPREFIX": str(root / "bin-cache"), "TMPDIR": str(root / "tmp"), "PATH": path,
           **scene.fill(spec.get("env", {}))}
    env.pop("PYTHONDONTWRITEBYTECODE", None)
    log = root / "calls.jsonl"
    log.unlink(missing_ok=True)
    (root / "control.json").write_text(json.dumps({
        "real": scene.real, "root": str(root), "log": str(log), "env": env, "names": scene.names,
        "replies": scene.fill(spec.get("replies", [])), "race": None, "texts": spec.get("texts", False)}), "utf-8")
    request = {"op": "evidence.call", "args": [spec["call"], *scene.fill(spec.get("args", []))], "kwargs": {}}
    done = subprocess.run(command, input=json.dumps(request).encode("utf-8"), cwd=root, env=env,
                          capture_output=True, timeout=90)
    if done.returncode or done.stderr:
        sys.stderr.write(done.stderr.decode("utf-8", "replace"))
        raise SystemExit(f"{spec['call']}: the side exited {done.returncode}")
    tag, _, payload = done.stdout.partition(b"\n")
    out.append(f"== {spec['call']} {json.dumps(spec.get('args', []), ensure_ascii=False)}")
    out.append(tag.decode() + " " + git_settings.of_answer(gitops.readable(payload), git_settings.is_port(command)))
    for line in log.read_text("utf-8").splitlines() if log.exists() else []:
        entry = json.loads(line)
        changed = git_settings.line(entry)
        note = f" env {changed}" if changed else ""
        note += "" if entry["cwd"] == str(root) else f" (in {entry['cwd']})"
        argv, remark = git_settings.settled(entry, git_settings.is_port(command))
        out.append(f"   git {json.dumps(argv, ensure_ascii=False)} stdin={entry['stdin']}{note}{remark}")


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    (root / "tmp").mkdir(parents=True)
    scene = Scene(root, shutil.which("git"), {"root": str(root)})
    scene.start()
    for action in spec.get("setup", []):
        scene.act(action)
    out = []
    for call_spec in spec["calls"]:
        perform(scene, call_spec, argv[2:], out)
    out += [f"left behind: {name}" for name in sorted(os.listdir(root / "tmp"))]
    text = ("\n".join(out) + "\n").replace(str(root), "<ROOT>")
    for name, commit in scene.names.items():
        if name != "root":
            text = text.replace(commit, f"<{name}>")
    text = re.sub(r"(.)\1{999,}", lambda found: f"<{len(found[0])} times {found[1]}>", text)
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
