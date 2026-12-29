#!/usr/bin/env python3
"""The cases of `workflow_contract` and `protocol` (`c8-*`): the wrapper, and the scene they run in.

1. `contract(name, *args, **options)` and `protocol(name, *args, **options)` run
   `controller.workflow_contract.<name>` and `controller.protocol.<name>`, as the Rust ops
   `contract.call` and `protocol.call` do.

2. `contract_wrappers.py SCENE -- COMMAND [ARG ...]` builds the repositories of
   `gitops_wrappers.py` and runs COMMAND (one side) once per call of SCENE. It prints each call's
   frame and every `git` process that the call started. The private directory is `<PRIVATE>`, the
   interpreter `<PYTHON>`, the scene's directory `<ROOT>` and the home that holds it `<HOME>`; a private
   directory that stays is shown.

SCENE is {"setup": [ACTION, ...], "calls": [CALL, ...]}: the actions of `gitops_wrappers.py`, and
    {"install": DIR, "scripts": {PATH: TEXT}, "managed": {...}, "unlisted": [PATH, ...]}
        writes the scripts and an installation record with their digests; "managed" replaces
        entries of the record; `$fake` as a TEXT is FAKE, below
    {"chmod": PATH, "mode": "000"}

CALL is {"call": NAME, "args": [...], "options": {...}} and optionally "before", "replies", "race",
"git" and "texts" as explained there, "record": false (do not show the Git calls), "env" (variables
of the side) and "answer", what FAKE prints:
    {"out", "err", "exit"}: texts and an exit status; "out" may be a document, which is written as
    JSON; without "answer", FAKE reports how it was started
"python" says what `python3` is on a PATH without the real one: a script, or null for none; "folders"
of the scene then come first on that PATH.
NAME is "protocol.<function>" or "contract.<function>". In "args", "options" and "answer":
    {"document": OPERATION, "edit": [[PATH, VALUE] or [PATH], ...], "json": true}
        DOCUMENTS[OPERATION], edited as in `policy_wrappers.py`; with "json" its text
    {"repeat": TEXT, "times": N}
`$root` is the scene's directory.
"""
import copy
import dataclasses
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import git_settings
import gitops_wrappers as gitops

#: A Workflow script that answers from `answer.json` beside the repository, or reports how it runs.
FAKE = '''import json, os, sys
answer = os.path.join(os.path.dirname(os.getcwd()), "answer.json")
if os.path.exists(answer):
    with open(answer, encoding="utf-8") as handle:
        answer = json.load(handle)
    sys.stdout.buffer.write(bytes.fromhex(answer["out"]))
    sys.stderr.buffer.write(bytes.fromhex(answer["err"]))
    sys.stdout.flush(), sys.stderr.flush()
    sys.exit(answer["exit"])
here = os.path.dirname(os.path.abspath(sys.argv[0]))
private = os.environ["WORKFLOW_CONTROLLER_QUERY_DIR"]
tree = []
for folder, folders, files in os.walk(private):
    folders.sort()
    for name in sorted(files + [name for name in folders if os.path.islink(os.path.join(folder, name))]):
        full = os.path.join(folder, name)
        what = "-> " + os.readlink(full) if os.path.islink(full) else oct(os.stat(full).st_mode & 0o700)
        tree.append(os.path.relpath(full, private) + " " + what)
keep = ("PYTHON", "GIT_", "WORKFLOW_", "BASH", "ENV", "SHELLOPTS")
OF_THE_HARNESS = ("GIT_AUTHOR_", "GIT_COMMITTER_", "GIT_CEILING_")
flags = {name: getattr(sys.flags, name) for name in
         ("dont_write_bytecode", "ignore_environment", "no_user_site", "safe_path", "isolated")}
print(json.dumps({
    "argv": sys.argv, "cwd": os.getcwd(), "executable": sys.executable, "flags": flags,
    "path": sys.path[0], "stdin": sys.stdin.read(), "session": os.getsid(0) == os.getpid(),
    "PATH": os.environ["PATH"].split(":")[0], "private": tree, "mode": oct(os.stat(private).st_mode & 0o777),
    "env": {name: value for name, value in sorted(os.environ.items())
            if name.startswith(keep) and not name.startswith(OF_THE_HARNESS)}}, indent=1))
'''

BASIS = {"work_item_id": "demo", "state_revision": 4, "state_identity": "sha256:aa", "phase": "PLANNING",
         "head": None, "checkpoints": {"CP1": "PENDING"}}
WORKER = {"role": "planner", "fresh_session": True, "independent_of": ["implementer"], "user_only": False}
ACTION = {"id": "plan.author", "arguments": {"work_item": "demo"}, "invocation": "/milestone-plan demo",
          "worker": WORKER, "allowed_results": ["progress", "no_progress"]}


def document(operation, result=None, error=None):
    head = {"protocol": {"name": "workflow-orchestration", "version": "1.0"}, "workflow_release": "2.12.0",
            "operation": operation, "ok": error is None}
    return {**head, **({"result": result} if error is None else {"error": error})}


DOCUMENTS = {
    "describe": document("describe", {
        "workflow_release": "2.12.0", "protocol_version": "1.0", "supported_protocol_majors": [1],
        "supported_governing_versions": ["2.1", "2.2"],
        "capabilities": {name: [name] for name in (
            "operations", "dispositions", "action_ids", "artifact_kinds", "external_result_kinds",
            "reserved_result_kinds", "error_codes")}}),
    "verify": document("verify", {"healthy": True, "checks": [
        {"id": "state_readable", "status": "pass", "detail": "read"},
        {"id": "gate_policy", "status": "warn", "detail": "look"}]}),
    "resolve-artifact": document("resolve-artifact", {
        "kind": "review_bundle", "path": "docs/bundle.md", "exists": True, "basis": BASIS}),
    "reconcile": document("reconcile", {
        "class": "progress", "from": {"phase": "PLANNING", "state_identity": "sha256:aa"},
        "to": {"phase": "PLAN_REVIEW", "state_identity": "sha256:bb"},
        "evidence": {"completed_checkpoints": ["CP1"], "started_checkpoints": [], "recorded_stage": None},
        "invalid_reasons": [], "basis": BASIS, "next": {"open": 1}}),
    "record-external-result": document("record-external-result", {
        "stage": "plan", "verdict": "APPROVE", "review_content_id": "sha256:cc", "round": 2,
        "bundle_id": None, "advisory": None, "basis": BASIS}),
    "refusal": document("next-action", None, {
        "code": "unknown_work_item", "message": "no such item", "retryable": False, "native": None}),
}


# ------------------------------------------------------------------ the wrappers

def plain(value):
    if dataclasses.is_dataclass(value):
        return {field.name: plain(getattr(value, field.name)) for field in dataclasses.fields(value)}
    if isinstance(value, (list, tuple)):
        return [plain(item) for item in value]
    if isinstance(value, dict):
        return {key: plain(item) for key, item in value.items()}
    return value


def contract(name, root, *args, timeout=60, context=None, executable_path=None, **options):
    from controller import workflow_contract

    context = {"query": "the query"} if context is None else context
    if name == "run_in_private_copy":
        sources, script, argv = args
        args = ({key: text.encode("utf-8") for key, text in sources.items()}, script, argv)
    if executable_path is not None:
        options["executable_path"] = Path(executable_path)
    done = getattr(workflow_contract, name)(Path(root), *args, timeout=timeout, context=context, **options)
    return {"returncode": done.returncode, "stdout": done.stdout.decode("utf-8", "replace"),
            "stderr": done.stderr.decode("utf-8", "replace"), "context": context}


def protocol(name, *args, **options):
    from controller import protocol as client, workflow_contract

    if name == "constants":
        names = ("PROTOCOL_MAJOR", "SCRIPT_KEY", "INSTALLATION_RECORD", "NATIVE_EXECUTABLE_KEY",
                 "KNOWN_ERROR_CODES", "KNOWN_ACTION_IDS", "UNKNOWN_VALUE", "VERDICT_KINDS", "RESULT_KINDS",
                 "EXTERNAL_RESULT_OUTCOMES")
        found = {key: getattr(client, key) for key in names}
        return {**{key: sorted(value) if isinstance(value, frozenset) else value for key, value in found.items()},
                "QUERY_TIMEOUT_SECONDS": str(workflow_contract.query_timeout_seconds()),
                "PRIVATE_EXECUTABLE_VAR": workflow_contract.PRIVATE_EXECUTABLE_VAR,
                "OWNERSHIP_VAR": workflow_contract._OWNERSHIP_VAR}
    if name in ("qualifying_script_keys", "protocol_script_listed", "managed_word", "parse_decision"):
        return plain(getattr(client, name)(*args))
    args = [Path(args[0]), *args[1:]]
    if name == "reconcile":
        args[1] = Path(args[1])
    if name == "record_external_result":
        args[3] = Path(args[3])
    result = getattr(client, name)(*args, **options)
    if name == "script_set":
        return {"sources": {key: hashlib.sha256(data).hexdigest() for key, data in result.sources.items()},
                "digests": dict(result.digests)}
    if name == "verify":
        return {**plain(result), "warnings": [check.id for check in result.warnings],
                "advisories": [check.id for check in result.advisories]}
    return plain(result)


# -------------------------------------------------------------------- the scene

def edited(value, edits):
    for path, *new in edits:
        *parents, last = path
        place = value
        for key in parents:
            place = place[key]
        if last == "+":
            place.append(new[0])
        elif new:
            place[last] = new[0]
        else:
            del place[last]
    return value


def made(value):
    if isinstance(value, list):
        return [made(item) for item in value]
    if not isinstance(value, dict):
        return value
    if "document" in value:
        found = edited(copy.deepcopy(DOCUMENTS[value["document"]]), made(value.get("edit", [])))
        return json.dumps(found, ensure_ascii=False) if value.get("json") else found
    if "repeat" in value:
        return value["repeat"] * value["times"]
    return {key: made(item) for key, item in value.items()}


def act(scene, action):
    if "install" in action:
        folder, managed = action["install"], {}
        for path, text in action["scripts"].items():
            text = FAKE if text == "$fake" else text
            scene.write({"write": f"{folder}/{path}", "text": text, "mode": "644"})
            if path not in action.get("unlisted", []):
                managed[path] = {"sha256": hashlib.sha256(text.encode("utf-8")).hexdigest()}
        record = {"workflow_version": "2.12.0", "managed": {**managed, **action.get("managed", {})}}
        scene.write({"write": f"{folder}/.workflow-manager/installation.json", "text": json.dumps(record)})
    elif "chmod" in action:
        os.chmod(scene.path(action["chmod"]), int(action["mode"], 8))
    else:
        scene.act(action)


def set_answer(scene, answer):
    target = scene.root / "answer.json"
    target.unlink(missing_ok=True)
    if answer is None:
        return
    out = made(answer.get("out", ""))
    out = out if isinstance(out, str) else json.dumps(out, ensure_ascii=False)
    data = bytes.fromhex(answer["out_hex"]) if "out_hex" in answer else out.encode("utf-8")
    target.write_text(json.dumps({"out": data.hex(), "err": made(answer.get("err", "")).encode("utf-8").hex(),
                                  "exit": answer.get("exit", 0)}), "utf-8")


def perform(scene, call, command, out):
    for action in call.get("before", []):
        act(scene, action)
    set_answer(scene, call.get("answer"))
    root, record = scene.root, call.get("record", True)
    if record or call.keys() & {"replies", "race", "git", "python"}:
        gitops.install(scene, call)
    else:
        shutil.rmtree(root / "bin", ignore_errors=True)
    path = [str(root / "bin")]
    if "python" in call:
        path = [str(root / folder) for folder in call.get("folders", [])] + path
        if call["python"] is not None:
            scene.write({"write": "bin/python3", "text": call["python"], "mode": "755"})
    elif "git" in call:
        os.symlink(shutil.which("python3"), root / "bin" / "python3")  # the Rust side looks for it
    else:
        path.append(os.environ["PATH"])
    env = {**os.environ, "PYTHONPYCACHEPREFIX": str(root / "bin-cache"), "TMPDIR": str(root / "tmp"),
           "PATH": os.pathsep.join(path), **scene.fill(call.get("env", {}))}
    env.pop("PYTHONDONTWRITEBYTECODE", None)
    log = root / "calls.jsonl"
    log.unlink(missing_ok=True)
    (root / "control.json").write_text(json.dumps({
        "real": scene.real, "root": str(root), "log": str(log), "env": env, "names": scene.names,
        "replies": call.get("replies", []), "race": call.get("race"), "texts": call.get("texts", False)}), "utf-8")
    module, name = call["call"].split(".")
    args, options = scene.fill(made(call.get("args", []))), scene.fill(made(call.get("options", {})))
    request = {"op": f"{module}.call", "args": [name, *args], "kwargs": options}
    # Each side is told what to run by the same request; the Python side has one function per module.
    side = [part.replace("contract_wrappers.MODULE", f"contract_wrappers.{module}") for part in command]
    done = subprocess.run(side, input=json.dumps(request).encode("utf-8"), cwd=root, env=env,
                          capture_output=True, timeout=110)
    if done.returncode or done.stderr:
        sys.stderr.write(done.stderr.decode("utf-8", "replace"))
        raise SystemExit(f"{call['call']}: the side exited {done.returncode}")
    tag, _, payload = done.stdout.partition(b"\n")
    out.append(f"== {json.dumps({key: call[key] for key in call if key != 'before'}, ensure_ascii=False)}")
    answer = git_settings.of_scripts(git_settings.of_answer(gitops.readable(payload), git_settings.is_port(command)))
    out.append(f"{tag.decode()} {answer}")
    last = None
    for line in log.read_text("utf-8").splitlines() if log.exists() else []:
        entry = json.loads(line)
        is_script = "GIT_ALLOW_PROTOCOL" in entry["env"]
        changed = git_settings.line(entry, git_settings.OF_SCRIPTS if is_script else git_settings.SHOWN)
        if not record:
            break
        if changed != last:
            out.append(f"   env {changed or 'unchanged'}")
            last = changed
        # A script of the Workflow starts Git itself; what it gets is above, in its variables.
        argv, remark = (entry["argv"], "") if is_script else git_settings.settled(entry, git_settings.is_port(command))
        out.append(f"   git {json.dumps(argv, ensure_ascii=False)} stdin={entry['stdin']} "
                   f"(in {entry['cwd']}){remark}")
    out += [f"   left behind: {name}" for name in sorted(os.listdir(root / "tmp"))]


def interpreters():
    """Every name that a side may use for the interpreter, the longest first."""
    found = {sys.executable, os.path.realpath(sys.executable), shutil.which("python3") or sys.executable}
    asked = subprocess.run([shutil.which("python3") or sys.executable, "-I", "-c", "import sys; print(sys.executable)"],
                           capture_output=True, text=True, timeout=60, check=True)
    return sorted(found | {asked.stdout.strip()}, key=len, reverse=True)


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    (root / "tmp").mkdir(parents=True)
    scene = gitops.Scene(root, shutil.which("git"), {"root": str(root)})
    scene.start()
    out = []
    for action in spec.get("setup", []):
        act(scene, action)
    for call in spec["calls"]:
        perform(scene, call, argv[2:], out)
    text = "\n".join(out) + "\n"
    text = re.sub(re.escape(str(root / "tmp")) + r"/workflow-controller-query-\w{8}", "<PRIVATE>", text)
    text = re.sub(r"workflow-controller-query-\w{8}", "<PRIVATE NAME>", text)
    for name in [str(root / "bin" / "python3"), *interpreters()]:
        text = text.replace(name, "<PYTHON>")
    text = text.replace(str(root), "<ROOT>").replace(str(root.parent), "<HOME>")
    text = re.sub(r"(.)\1{999,}", lambda found: f"<{len(found[0])} times {found[1]}>", text)
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
