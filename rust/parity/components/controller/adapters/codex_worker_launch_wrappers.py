#!/usr/bin/env python3
r"""The cases of the run of a Codex worker and of the rendering of its command (`c19c-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `codex_worker_launch.run` does. An
   outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is one of
       "launch"          `launch_codex_worker` with the arguments of "build" in `codex_sandbox_wrappers.py` and "task",
                         "timeout" (null for none) and "on_spawn", which is that of `review_launch_wrappers.py`, and
                         optionally "prompt", "cwd" and "workflow_metadata". The answer has how it ended, how often it called
                         back, the fields of the result and, as "diagnosis.*", those of its diagnosis
       "classify"        {"exit", "timed_out", "out", "err"}, {"limit", "limit_error", "limit_detail"}, MESSAGE, TIMEOUT
       "render"          `render_command`: NAME, ARGUMENTS, COMMANDS FOLDER
       "constants"
       and the calls of `codex_tester_wrappers.py`

2. `codex_worker_launch_wrappers.py SCENE -- COMMAND [ARG ...]` makes the files of SCENE in an empty directory, runs COMMAND
   (one side) there once with all calls, and prints each call, cut to 300 characters, and its outcome.

SCENE is that of `codex_sandbox_wrappers.py`. "given" has arguments that every "launch" gets unless it has its own.
"commands": FOLDER is a folder beside SCENE that is copied to `commands` first. Calls that are made here:
    ["render_each", [ARGUMENTS, ...]]           renders every command of `commands` with each text
    ["render_spelled", NAME, [WORD, ...], [SPELLING, ...]]
                                                renders NAME with each word in each spelling, in which `{n}` is the word
    ["render_random", SEED, COUNT]              makes COUNT folders of two commands each and renders both
A prompt with more than 500 characters shows as its digest. The duration of a run is masked. The processes of a run are found
by a tag in `/proc`, so a case gives `$root` as the outer tag: no two runs then have the same.
"""
import dataclasses
import hashlib
import json
import os
import random
import re
import shutil
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import codex_sandbox_wrappers as sandboxes
import codex_tester_wrappers as tester
import functional_run_wrappers as scenes
import functional_wrappers as shared
import review_launch_wrappers as launches

path = sandboxes.path
SUBTYPES = ("SUCCESS", "TIMEOUT", "SIGNAL", "LIMIT", "EXIT", "NO_MESSAGE", "BREACH")


# ------------------------------------------------------------------ the wrapper

def launch(given):
    from controller import codex_worker as cw, codex_worker_sandbox as ws

    root = path(given["root"])
    options = {key: given[key] for key in ("prompt", "workflow_metadata") if key in given}

    def started(on_spawn, out):
        result = cw.launch_codex_worker(
            given["task"], runtime_root=root, job_id=given["job"], operator_home=path(given["operator"]),
            cwd=sandboxes.optional(given.get("cwd")) or ws.WorkerLayout(root, given["job"]).worktree,
            timeout=given["timeout"], on_spawn=on_spawn, binary_name=given["binary"], system_dir=path(given["system_dir"]),
            real_home=sandboxes.optional(given.get("real_home")), **given["launch"], **options)
        fields = {field.name: getattr(result, field.name) for field in dataclasses.fields(result)}
        diagnosis = fields.pop("stream_diagnosis")
        out.update(fields)
        out.update({f"diagnosis.{key}": value for key, value in diagnosis.items()})
        return out

    # A launch does not choose the interpreter of the stand-ins, the folder of the package and our own environment.
    with sandboxes.interpreter(ws, given), mock.patch.dict(os.environ, given["inherited"]), \
            mock.patch.dict(ws.build.__kwdefaults__, package_parent=path(given["package_parent"])):
        return launches.launched(given, started)[1]


def classify(ran, scan, message, timeout):
    from controller import codex_worker, review

    ran = review.RunResult(exit_code=ran["exit"], timed_out=ran.get("timed_out", False), pid=1, pgid=1,
                           stdout=shared.raw(ran.get("out", "")), stderr=shared.raw(ran.get("err", "")))
    scan = SimpleNamespace(**{"limit": False, "limit_error": False, "limit_detail": None, **scan})
    return codex_worker.classify(ran, scan, message, timeout)


def call(name, args, kept):
    from controller import codex_worker, command_files

    if name == "launch":
        return launch(args[0])
    if name == "classify":
        return classify(*args)
    if name == "render":
        return dataclasses.asdict(command_files.render_command(args[0], args[1], path(args[2])))
    if name == "constants":
        return {f"SUBTYPE_{key}": getattr(codex_worker, f"SUBTYPE_{key}") for key in SUBTYPES}
    return tester.call(name, args, kept)


def run(requests):
    out, kept = [], {}
    for name, *args in requests:
        try:
            answer = {"ok": call(name, args, kept)}
        except (Exception, KeyboardInterrupt) as exc:
            answer = launches.failure(exc)
        out.append(scenes.clean(answer))
    return out


# -------------------------------------------------------------------- the scene

#: Pieces of a command file, more of them good than bad.
LINES = ["state_writer: true", "state_writer: 'false'", 'state_writer: "true"', "state_writer : true ", "state_writer: yes",
         "description: a: b", "description:", "argument-hint: \"[x]\"", "argument-hint: '\"'", "argument-hint: '",
         "argument-hint:\u00a0x\u2003", "disable-model-invocation: false", "disable-model-invocation: 'true'",
         " disable-model-invocation: true ", "disable-model-invocation: maybe", "review-subject: none",
         "review-subject: 'bundle'", "review-subject: other", "", " \t", "\x0b", "no colon", "b\u00e9: 1", ": 1", "a b: 1",
         "---", "--- ", " ---", "x-1_Y: 2", "$ARGUMENTS: 1"]
BODIES = ["B $ARGUMENTS.", "C $ARGUMENTS", "D", "E", "F", "$ARGUMENTS$ARGUMENTS", "$$ARGUMENTS", "$ARGUMENT", "none", "---",
          "workflow_state.validate_user_confirmation", "workflow_state.validate_confirmation", "\u2028$ARGUMENTS\x0c", ""]
ENDS = ["\n", "\n", "\n", "\n", "\r\n", "\r", "\x0b", "\u2028", "\x85", ""]
ARGUMENTS = ["", "", "", "", "x", "x", "$ARGUMENTS", "two", "/two", "run /two.", "two-x", "one", "approve-review", " ", "\u00e9 \n"]


def make_random(folder, chance):
    def text():
        end = "\n" if chance.random() < 0.8 else chance.choice(ENDS[:-1])
        lines = [chance.choice(["---"] * 12 + ["--- ", "\ufeff---", ""])]
        if chance.random() < 0.8:
            lines.append(chance.choice(LINES[:4]))
        lines += [chance.choice(LINES) for _ in range(chance.choice([0, 0, 1, 1, 2]))]
        lines += ["---"] * (chance.random() < 0.95) + [chance.choice(BODIES) for _ in range(chance.randrange(3))]
        return "".join(line + (end if chance.random() < 0.95 else chance.choice(ENDS)) for line in lines)

    folder.mkdir(parents=True)
    for name in ("one", "two"):
        data = text().encode("utf-8")
        (folder / f"{name}.md").write_bytes(data if chance.random() < 0.97 else data + b"\xff")


def expanded(spec, root):
    for name, *args in sandboxes.expanded(spec["calls"]):
        if name == "launch":
            yield [name, {**spec.get("given", {}), **args[0]}]
        elif name == "render_each":
            for file in sorted((root / "commands").glob("*.md")):
                yield from (["render", file.stem, text, f"{root}/commands"] for text in args[0])
        elif name == "render_spelled":
            for word in args[1]:
                yield from (["render", args[0], spelling.replace("{n}", word), f"{root}/commands"] for spelling in args[2])
        elif name == "render_random":
            chance = random.Random(args[0])
            for number in range(args[1]):
                make_random(root / "random" / str(number), chance)
                for command in ("one", "two"):
                    yield ["render", command, chance.choice(ARGUMENTS), f"{root}/random/{number}"]
        else:
            yield [name, *args]


def lines_of(kind, value):
    if isinstance(value, dict) and len(value.get("prompt") or "") > 500:
        digest = hashlib.sha256(value["prompt"].encode("utf-8")).hexdigest()
        value = {**value, "prompt": f"<{len(value['prompt'])} characters, {digest}>"}
    if isinstance(value, dict) and "ended" in value:
        value["out"] = [[key, "<TIME>" if key == "duration_ms" and type(item) is int and item >= 0 else item]
                        for key, item in value["out"]]
    return launches.lines_of(kind, value)


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    scene = Path(argv[0]).resolve()
    spec = json.loads(scene.read_text("utf-8"))
    os.umask(int(spec.get("umask", "022"), 8))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    root.mkdir()
    # Made after the texts are, so that a repeated text can hold it.
    spec = json.loads(json.dumps(shared.made(spec)).replace("$root", str(root)))
    if "commands" in spec:
        shutil.copytree(scene.parent / spec["commands"], root / "commands")
    for action in sandboxes.expanded(spec.get("files", [])):
        shared.act(root, action)
    calls = list(expanded(spec, root))
    env = {**os.environ, **spec.get("env", {})}
    env = {key: value for key, value in env.items() if value is not None}
    request = {"op": "codex_worker_launch.run", "args": [calls], "kwargs": {}}
    done = subprocess.run(argv[2:], input=json.dumps(request).encode("utf-8"), cwd=root, env=env, capture_output=True,
                          timeout=300)
    # So that the harness can remove what a case made unreadable.
    subprocess.run(["/bin/chmod", "-R", "u+rwX", str(root)], check=True)
    tag, _, payload = done.stdout.partition(b"\n")
    if done.returncode or done.stderr or tag != b"#json":
        sys.stderr.write((done.stdout + done.stderr).decode("utf-8", "replace") + f"the side exited {done.returncode}\n")
        return 3
    given = spec.get("given", {})
    for (name, *args), answer in zip(calls, json.loads(payload), strict=True):
        if name == "launch":
            args = [{key: item for key, item in args[0].items() if key not in given or given[key] != item}]
        [(kind, value)] = answer.items()
        request = shared.shortened(json.dumps([name, *args])).replace(str(root), "<ROOT>")[:300].rstrip()
        text = tester.masked(f"== {request}\n" + shared.shortened("\n".join(lines_of(kind, value))), root)
        # The mark of one launch of a job.
        print(re.sub(r":run-[0-9a-f]{16}\b", ":run-<RANDOM>", text))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
