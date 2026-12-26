#!/usr/bin/env python3
r"""The cases of the review by a Codex worker (`c20c-role-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `codex_review_role.run` does. An
   outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is one of
       "constants"
       "sh"                a script with /bin/sh in the scene; its output is the answer
       "admit"             RUNTIME, BINARY: puts the digest of the build into the record
       "credential_names"  [PATH, ...]: which are named like a credential
       "armour"            [BYTES, ...]: which have the first line of an armoured key
       "collect"           ROOT, RUNTIME, [PATH, ...] and optionally the clone in RUNTIME and a name: reads the inputs, copies
                           them and keeps their manifest under the name
       "parse"             BYTES
       "compose"           VALUES, STATUS, SCOPE, BODY, MODEL and optionally the file for the verdict
       "after_check"       CLONE, RUNTIME, JOB, BRANCH, BASE (a commit or a repository at it), the name of a manifest or null
       "without_message"   RESULT: the result and the streams that the caller stores
       "recover"           RUNTIME, JOB, BLOCK, PATH
       "run"               an object: "root", "runtime", "operator", "stage", "work_item", "base" (as above; null: root),
                           "state_identity" (null: that of now), "timeout", "brief", "model", "effort", and "job", the id of the job (`job1`;
           see below); "launch", what the
                           worker does: "message" is its final message, "result" a RESULT, "spawned": false starts nothing;
                           "real": the arguments of a launch of `codex_worker_launch_wrappers.py` in place of "launch";
                           "progress": STEP by stage; "on_spawn": STEP;
                           "ctrl_c": true for a run that gets a SIGINT, for the Rust side. The answer has how it ended, the blocks for the
                           record with each callback of the start, and what was launched
   A STEP, and "launch" too, can have "sh", a script, then "error": [CLASS, TEXT], or "refuse", the evidence of a refusal.
   A RESULT has "failed", "returncode", "subtype", "result", "stdout", "stderr" and "diagnosis", each with a default.

2. `codex_review_role_wrappers.py SCENE SCRIPTS -- COMMAND [ARG ...]` makes the files of SCENE in an empty directory, runs
   COMMAND (one side) there once with all calls, and prints each call and its outcome. With "target": STAGE there is a
   repository `kept` with the Workflow of the archive SCRIPTS and a bundle of that stage. `sh fresh.sh` makes `target` from it
   and an empty runtime root `rt`. Each script of the Workflow runs `fault.py`, when there is one, before its own work.

   The id of a job is the ownership tag of its processes, and a kill by the tag reaches every process of the user. So in a
   scene with a real launch, `job1` of SCENE stands for an id of this run alone, and the output says `job1` again.
"""
import dataclasses
import hashlib
import io
import json
import os
import re
import signal
import subprocess
import sys
import tarfile
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import codex_sandbox_wrappers as sandboxes
import codex_tester_wrappers as tester
import functional_run_wrappers as scenes
import functional_wrappers as shared
import review_launch_wrappers as launches
import review_recorder_fixture as fixture

path = sandboxes.path
CONSTANTS = ("CAUSES", "MAX_INPUT_PATHS", "MAX_INPUT_BYTES", "MAX_INPUT_FILE_BYTES", "MAX_VERDICT_BYTES", "NOT_STARTED",
             "WORKER_FAILED", "REFUSED", "STATE_IDENTITY_CHANGED", "RELEASE_CHANGED", "RECORD_REFUSED", "RECORD_PENDING",
             "RECORDED", "NOT_RECORDED", "RECORD_INTERRUPTED", "OPERATOR_ABANDONED", "STAGES_IN_ORDER", "RECOVERY_PATHS",
             "REVIEW_SCOPES")
OP = "codex_review_role.run"
NOON = "2026-11-07T12:00:00Z"
#: The id of the job in a scene, and what it is in this run.
JOB = "job1"
THIS_JOB = [JOB]
ERRORS = {"KeyboardInterrupt": KeyboardInterrupt, "OSError": OSError, "ValueError": ValueError, "RuntimeError": RuntimeError}


# ------------------------------------------------------------------ the wrapper

def commit(value, root):
    value = str(value or root)
    return scenes.shell(f"git -C '{value}' rev-parse HEAD").strip() if value.startswith("/") else value


def result_of(given):
    from controller import worker

    return worker.WorkerResult(
        outcome=worker.FAILURE if given.get("failed") else worker.SUCCESS, returncode=given.get("returncode", 0),
        session_id=None, is_error=False, subtype=given.get("subtype", "success"), terminal_reason=None, stop_reason=None,
        result=given.get("result", ""), num_turns=None, permission_denials=None, total_cost_usd=None, duration_ms=1,
        stdout=given.get("stdout", ""), stderr=given.get("stderr", ""), raw_json=None,
        stream_diagnosis=given.get("diagnosis"), owned_processes_seen=None)


def shown_result(result):
    fields = {field.name: getattr(result, field.name) for field in dataclasses.fields(result)}
    first = {"outcome": fields.pop("outcome"), "returncode": fields.pop("returncode")}
    return {**first, **fields, "duration_ms": "<TIME>"}


def shown_ending(ending):
    return {"code": ending.code, "cause": ending.cause, "worker": ending.worker and shown_result(ending.worker),
            "evidence": dict(ending.evidence)}


def scripted(step):
    from controller.errors import ControllerError, ReviewLaunchRefusedError

    step = step or {}
    if step.get("sh"):
        scenes.shell(step["sh"])
    if "error" in step:
        kind, text = step["error"]
        raise ControllerError(text) if kind == "ControllerError" else ERRORS[kind](*([text] if text else []))
    if step.get("refuse") is not None:
        raise ReviewLaunchRefusedError("refused", evidence=step["refuse"])


def stand_in(given, *, runtime_root, job_id, on_spawn):
    from controller import codex_worker_sandbox as ws

    if given.get("spawned") is not False:
        on_spawn(1, 1)
    if "message" in given:
        ws.WorkerLayout(runtime_root, job_id).last_message.write_bytes(shared.raw(given["message"]))
    scripted(given)
    return result_of(given.get("result") or {})


def real(given, task, **options):
    """`launch_codex_worker` with the programs of the case."""
    from controller import codex_worker as cw, codex_worker_sandbox as ws

    with sandboxes.interpreter(ws, given), mock.patch.dict(os.environ, given["inherited"]), \
            mock.patch.dict(ws.build.__kwdefaults__, package_parent=path(given["package_parent"])):
        return cw.launch_codex_worker(task, **options, binary_name=given["binary"], system_dir=path(given["system_dir"]),
                                      real_home=sandboxes.optional(given.get("real_home")))


def review_run(given):
    from controller import codex_review_role as role, protocol

    root = path(given["root"])
    identity = given.get("state_identity")
    if identity is None:
        identity = protocol.next_action(root, given["work_item"]).basis.state_identity
    events, asked = [], []

    def on_progress(block):
        events.append(block)
        scripted((given.get("progress") or {}).get(block["stage"]))

    def on_spawn(pid, pgid):
        events.append(f"spawned {str(pid == pgid).lower()}")
        scripted(given.get("on_spawn"))

    def launch(task, *, runtime_root, job_id, operator_home, cwd, timeout, model, effort, prompt, on_spawn):
        asked.append({"task": task, "prompt": prompt, "cwd": cwd, "timeout": timeout and float(timeout), "model": model,
                      "effort": effort})
        if given.get("real"):
            return real(given["real"], task, runtime_root=runtime_root, job_id=job_id, operator_home=operator_home, cwd=cwd,
                        timeout=timeout, model=model, effort=effort, prompt=prompt, on_spawn=on_spawn)
        return stand_in(given.get("launch") or {}, runtime_root=runtime_root, job_id=job_id, on_spawn=on_spawn)

    try:
        ending = role.run_review(
            SimpleNamespace(root=root), runtime_root=path(given["runtime"]), job_id=given.get("job", JOB),
            operator_home=path(given["operator"]), stage=given["stage"], work_item_id=given["work_item"],
            base=commit(given.get("base"), root), model=given["model"], effort=given["effort"], state_identity=identity,
            timeout=given["timeout"], brief=given.get("brief"), on_progress=on_progress, launch=launch,
            launch_options={"on_spawn": on_spawn}, clock=lambda: NOON)
        ended = {"ok": shown_ending(ending)}
    except (Exception, KeyboardInterrupt) as exc:
        ended = launches.failure(exc)
    return {"ended": ended, "events": events, "launched": asked}


def collect(kept, root, runtime, paths, copy=None, name=None):
    from controller import codex_review_role as role

    loaded = role.collect_inputs(path(root), path(runtime), paths)
    answer = {"inputs": [[rel, f"{mode:o}", hashlib.sha256(data).hexdigest()] for rel, data, mode in loaded]}
    if copy is not None:
        kept[name] = role.copy_inputs(path(runtime), copy, loaded)
        entries = sorted(kept[name].items(), key=lambda entry: os.fsencode(entry[0]))
        answer["manifest"] = [[rel, entry["mode"], entry["sha256"]] for rel, entry in entries]
    return answer


def after_check(kept, clone, runtime, job, branch, base, name):
    from controller import codex_review_role as role, codex_worker_sandbox as ws, codex_worker_tree as tree

    prepared = tree.Prepared(path=path(clone), branch=branch, base=commit(base, clone), guard={})
    return role.after_check(prepared, ws.WorkerLayout(path(runtime), job), {} if name is None else kept[name])


def call(name, args, kept):
    from controller import codex_review_role as role, review

    if name == "sh":
        return scenes.shell(*args)
    if name == "admit":
        return tester.call(name, args, kept)
    if name == "constants":
        return {**{key: getattr(role, key) for key in CONSTANTS}, "STATUSES": review.STATUSES}
    if name == "credential_names":
        return [role._is_credential_name(os.fsdecode(shared.raw(rel))) for rel in args[0]]
    if name == "armour":
        return [role.ARMOUR.search(shared.raw(data)) is not None for data in args[0]]
    if name == "collect":
        return collect(kept, *args)
    if name == "parse":
        return role.parse_verdict(shared.raw(args[0]))
    if name == "compose":
        values, status, scope, body, model, *file = args
        composed = role.compose_verdict(values, status, scope, body, model=model, completed_at=NOON)
        for name in file:
            Path(name).write_text(composed, "utf-8")
        return composed
    if name == "after_check":
        return after_check(kept, *args)
    if name == "without_message":
        result = result_of(args[0])
        return {"result": shown_result(role.without_message(result)), "streams": role.without_message_streams(result)}
    if name == "recover":
        return shown_ending(role.recover(path(args[0]), *args[1:]))
    if name == "run":
        return review_run(*args)
    raise SystemExit(f"no call {name}")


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

FAULT = b'\nif Path("../fault.py").exists():\n    exec(Path("../fault.py").read_text())\n'


def with_fault(archive, target):
    """The scripts of the Workflow, each of which runs `fault.py` of the scene first."""
    with tarfile.open(archive) as old, tarfile.open(target, "w") as new:
        for member in old:
            data = old.extractfile(member).read()
            if member.name == "scripts/workflow_state.py":
                data += FAULT
            member.size = len(data)
            new.addfile(member, io.BytesIO(data))


def make_programs(root):
    """A `python3` and a clock, and Git without the settings of the machine."""
    (root / "bin").mkdir()
    (root / "tmp").mkdir()
    (root / "gitconfig").write_text("")
    (root / "bin/python3").symlink_to(sys.executable)
    (root / "bin/date").write_text("#!/bin/sh\nprintf '%s\\n' 2026-11-07T09:00:00Z\n")
    (root / "bin/date").chmod(0o755)
    os.environ.update(
        TMPDIR=str(root / "tmp"), PATH=str(root / "bin") + os.pathsep + os.environ["PATH"],
        GIT_CONFIG_GLOBAL=str(root / "gitconfig"), GIT_CONFIG_NOSYSTEM="1",
        GIT_AUTHOR_NAME="Recorder", GIT_COMMITTER_NAME="Recorder",
        GIT_AUTHOR_EMAIL="recorder@example.invalid", GIT_COMMITTER_EMAIL="recorder@example.invalid",
        GIT_AUTHOR_DATE="2026-11-07T09:00:00+00:00", GIT_COMMITTER_DATE="2026-11-07T09:00:00+00:00")


def build_target(root, scripts, stage):
    make_programs(root)
    with_fault(scripts, root / "scripts.tar")
    fixture.build(root / "kept", root / "scripts.tar", stage)
    (root / "fresh.sh").write_text("cd \"${0%/*}\"; rm -rf target rt fault.py; cp -a kept target; mkdir -m 700 rt\n")


def has_real_launch(calls):
    return any(isinstance(arg, dict) and arg.get("real") for name, *args in calls if name == "run" for arg in args)


def shown(root, text):
    text = text.replace(THIS_JOB[0], JOB)
    text = text.replace(str(root / "bin/python3"), "<PYTHON>").replace(str(root), "<ROOT>")
    text = re.sub(r"workflow-controller-query-\w+", "<PRIVATE>", text.replace(sys.executable, "<PYTHON>"))
    text = re.sub(r"(rt/worker/job1/tmp)\w+", r"\1<RANDOM>", text)
    text = re.sub(r"\bfatal: (?:\([^()\"]*\)|[^()\"])*", "fatal: <GIT>", text)
    return re.sub(r"\.[0-9a-f]{16}\.tmp\b", ".<RANDOM>.tmp", shared.shortened(text))


def lines_of(kind, value):
    if isinstance(value, dict) and "ended" in value:
        [(kind, ended)] = value["ended"].items()
        yield from lines_of(f"ended {kind}", ended)
        yield from (f"event {json.dumps(event)}" for event in value["events"])
        for asked in value.get("launched", ()):
            yield from (f"launched {key} {json.dumps(item)}" for key, item in asked.items())
    elif isinstance(value, dict):
        for key, item in value.items():
            if key == "evidence" and isinstance(item, dict):
                yield from (f"{kind} evidence {name} {json.dumps(fact)}" for name, fact in item.items())
            else:
                yield f"{kind} {key} {json.dumps(item)}"
    elif isinstance(value, str):
        yield from (f"{kind} {json.dumps(line)}" for line in value.split("\n"))
    else:
        yield f"{kind} {json.dumps(value)}"


def main(argv, op=OP, merged=("run",)):
    if len(argv) < 4 or argv[2] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    os.umask(0o022)
    root = Path(os.environ["HOME"]).resolve() / "scene"
    root.mkdir()
    # Made after the texts are, so that a repeated text can hold it.
    spec = json.loads(json.dumps(shared.made(spec)).replace("$root", str(root)))
    if op == OP and has_real_launch(spec["calls"]):
        THIS_JOB[0] = f"{JOB}-{hashlib.sha256(str(root).encode('utf-8', 'surrogateescape')).hexdigest()[:8]}"
        spec = json.loads(json.dumps(spec).replace(JOB, THIS_JOB[0]))
        spec["given"] = {**spec.get("given", {}), "job": THIS_JOB[0]}
    if "target" in spec:
        build_target(root, argv[1], spec["target"])
    elif op != OP:
        make_programs(root)
    for action in sandboxes.expanded(spec.get("files", [])):
        shared.act(root, action)
    calls = [[name, {**spec.get("given", {}), **args[0]}] if name in merged else [name, *args]
             for name, *args in sandboxes.expanded(spec["calls"])]
    env = {**os.environ, **spec.get("env", {})}
    # A side inherits an ignored SIGINT, but not a handler: a Ctrl-C of a case must reach it also in a background job.
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    request = {"op": op, "args": [calls], "kwargs": {}}
    done = subprocess.run(argv[3:], input=json.dumps(request).encode("utf-8"), cwd=root, env=env, capture_output=True,
                          timeout=300)
    # So that the harness can remove what a case made unreadable.
    subprocess.run(["/bin/chmod", "-R", "u+rwX", str(root)], check=True)
    tag, _, payload = done.stdout.partition(b"\n")
    if done.returncode or done.stderr or tag != b"#json":
        sys.stderr.write((done.stdout + done.stderr).decode("utf-8", "replace") + f"the side exited {done.returncode}\n")
        return 3
    for asked, answer in zip(spec["calls"], json.loads(payload), strict=True):
        [(kind, value)] = answer.items()
        print("== " + shown(root, json.dumps(asked))[:400].rstrip())
        print(shown(root, "\n".join(lines_of(kind, value))))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
