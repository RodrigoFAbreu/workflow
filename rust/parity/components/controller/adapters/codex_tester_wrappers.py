#!/usr/bin/env python3
r"""The cases of the functional tester as Codex and of the commands that verify a build (`c18c-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `codex_tester.run` does. An
   outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is one of
       "launch"          `launch_codex_functional` with the arguments of "build" in `codex_sandbox_wrappers.py` and "repo",
                         "item", "timeout" and "on_spawn", which is that of `review_launch_wrappers.py`. The answer is as
                         there
       "settle"          `review.settle_functional` with the result of the last launch
       "run_tester"      the same arguments. Between the bridge and the run, "change" gives the bridge another "recorded"
                         (binary), "model", "effort", "config" or "roots" or one more "argument", and "before" is a script
       "classify"        {"exit", "timed_out", "out", "err"}, {"limit", "limit_error", "limit_detail"}, MESSAGE, TIMEOUT
       "selection_error" OPERATOR HOME, BINARY, RUNTIME ROOT. A reason is shown as if it was raised
       "admit"           RUNTIME ROOT, BINARY: puts the digest of the build into the record
       "verify_claude"   {"binary", "force", "root", "built_in": {VERSION: DIGEST}} and what "verify_build" in
                         `build_wrappers.py` takes
       "verify_codex"    {"binary", "force", "root"} and what "verify_build" in `codex_build_wrappers.py` takes
                         The answer of a command has how it ended, the line of a refusal, the output and what was started
       "homes"           the operator's homes of Claude and of Codex
       and the calls of `functional_run_wrappers.py`

2. `codex_tester_wrappers.py SCENE -- COMMAND [ARG ...]` makes the files of SCENE in an empty directory, runs COMMAND
   (one side) there once with all calls, and prints each call, cut to 300 characters, and its outcome.

SCENE is that of `codex_build_wrappers.py`, with "composed" as in `codex_sandbox_wrappers.py`. "given" has arguments that
every "launch", "run_tester", "verify_claude" and "verify_codex" gets unless it has its own. "launches" has the answers of a
`claude`, {NAME: ANSWER}, which a "verify_claude" names. The processes of a run are
found by a tag in `/proc`, so a case gives `$root` as the outer tag: no two runs then have the same.
"""
import contextlib
import dataclasses
import io
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import build_wrappers as claude
import codex_build_wrappers as builds
import codex_sandbox_wrappers as sandboxes
import functional_run_wrappers as scenes
import functional_wrappers as shared
import review_launch_wrappers as launches

path = sandboxes.path
STARTED = ("command", "version", "launch", "model", "effort", "timeout")
IDENTITY = SimpleNamespace(version="9.9.9")


# ------------------------------------------------------------------ the wrapper

def candidate(given):
    from controller import functional_review as fr

    found = fr.capture_candidate(path(given["repo"]), "HEAD", branch="main")
    return found, fr.candidate_flows(found)


@contextlib.contextmanager
def stand_ins(given):
    """A launch does not choose the interpreter of the stand-ins and the folder of the package."""
    from controller import codex_sandbox as cs

    with sandboxes.interpreter(cs, given), \
            mock.patch.dict(cs.build.__kwdefaults__, package_parent=path(given["package_parent"])):
        yield


def launch(given):
    from controller import codex_tester

    found, flows = candidate(given)
    with stand_ins(given):
        return launches.launched(given, lambda on_spawn, out: codex_tester.launch_codex_functional(
            candidate=found, flows=flows, runtime_root=path(given["root"]), job_id=given["job"], work_item_id=given["item"],
            operator_home=path(given["operator"]), timeout=given["timeout"], binary_name=given["binary"],
            system_dir=path(given["system_dir"]), inherited_env=given["inherited"], on_spawn=on_spawn, out=out,
            real_home=sandboxes.optional(given.get("real_home")), **given["launch"]))


def run_tester(given):
    from controller import codex_bridge, codex_tester

    found, flows = candidate(given)
    with stand_ins(given):
        bridge = codex_bridge.build_bridge(found, work_item_id=given["item"], **sandboxes.bridge_options(given))
    change = dict(given.get("change", {}))
    names = {"recorded": "binary", "config": "config_text"}
    if "argument" in change:
        change["argv"] = (*bridge.built.argv, change.pop("argument"))
    if "roots" in change:
        change["roots"] = [Path(root) for root in change["roots"]]
    change = {names.get(name, name): value for name, value in change.items()}
    bridge = dataclasses.replace(bridge, built=dataclasses.replace(bridge.built, **change))
    if "before" in given:
        scenes.shell(given["before"])

    def started(on_spawn, out):
        out.update(codex_tester.run_tester(
            bridge, flows, binary=path(given["binary"]), operator_home=path(given["operator"]), timeout=given["timeout"],
            system_dir=path(given["system_dir"]), on_spawn=on_spawn))
        return out

    return launches.launched(given, started)[1]


def classify(ran, scan, message, timeout):
    from controller import codex_tester, review

    ran = review.RunResult(exit_code=ran["exit"], timed_out=ran.get("timed_out", False), pid=1, pgid=1,
                           stdout=shared.raw(ran.get("out", "")), stderr=shared.raw(ran.get("err", "")))
    scan = SimpleNamespace(**{"limit": False, "limit_error": False, "limit_detail": None, **scan})
    return codex_tester.classify(ran, scan, message, timeout)


def command(function, given, asked):
    """Runs a command and shows how `main` would report its refusal."""
    from controller.errors import ControllerError

    args = SimpleNamespace(force=given.get("force", False), claude_binary=given.get("binary"),
                           codex_binary=given.get("binary"))
    output, error = io.StringIO(), None
    with contextlib.redirect_stdout(output):
        try:
            ended = {"ok": function(args, path(given["root"]), IDENTITY)}
        except (Exception, KeyboardInterrupt) as exc:
            ended = launches.failure(exc)
            error = exc.message if isinstance(exc, ControllerError) else None
    return {"ended": ended, "error": error, "output": output.getvalue(), "runs": list(asked)}


def verify_claude(given):
    from controller import claude_build as cb, cli, functional_review as fr

    real = cb.verify_build
    options = {key: given[key] for key in ("model", "effort", "timeout", "probes") if key in given}

    def verify_build(binary, **kwargs):
        return real(binary, run=claude.runner(given, scenes.shell), **kwargs, **options)

    builtin = given.get("built_in", fr.VERIFIED_NATIVE_BUILDS)
    claude.CALLS.clear()
    with scenes.roots_of(fr, given.get("tmp_roots", ["/tmp"])), mock.patch.object(cb, "verify_build", verify_build), \
            mock.patch.object(fr, "VERIFIED_NATIVE_BUILDS", builtin):
        return command(cli.cmd_verify_claude, given, claude.CALLS)


def verify_codex(given):
    from controller import cli, codex_verify as cv

    real, asked = cv.verify_build, []
    with builds.scripted(given, asked) as options:
        with mock.patch.object(cv, "verify_build", lambda binary, **kwargs: real(binary, **kwargs, **options)):
            return command(cli.cmd_verify_codex, given, asked)


def call(name, args, kept):
    from controller import cli, codex_build, codex_tester, review

    if name == "launch":
        kept["last"], answer = launch(args[0])
        return answer
    if name == "settle":
        return review.settle_functional(kept["last"]) or "settled"
    if name == "run_tester":
        return run_tester(args[0])
    if name == "classify":
        return classify(*args)
    if name == "selection_error":
        found = codex_tester.selection_error(path(args[0]), args[1], path(args[2]))
        if found is not None:
            raise found
        return None
    if name == "admit":
        digest = codex_build.build_digest(path(args[1]))
        codex_build.record_verified(path(args[0]), digest, {})
        return "admitted"
    if name in ("verify_claude", "verify_codex"):
        return globals()[name](args[0])
    if name == "homes":
        return [cli._claude_home(), cli._codex_home()]
    return scenes.call(name, args, kept)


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

def expanded(spec):
    given = spec.get("given", {})
    calls = []
    for name, *args in builds.expanded(spec, ("verify_codex",)):
        if name in ("launch", "run_tester", "verify_claude"):
            args[0] = {**given, **args[0]}
        if name == "verify_claude":
            args[0]["launches"] = [spec["launches"][launch] for launch in args[0]["launches"]]
        calls.append([name, *args])
    return calls


def lines_of(kind, value):
    if isinstance(value, dict) and "output" in value:
        yield f"{kind} ended {json.dumps(value['ended'])}"
        yield f"  error: {json.dumps(value['error'])}"
        yield from (f"  | {line}" for line in value["output"].splitlines())
        # What the runs get is in the cases of the verification itself.
        for item in value["runs"]:
            yield f"  started {json.dumps({key: item[key] for key in STARTED if key in item})}"
    else:
        yield from launches.lines_of(kind, value)


def masked(text, root):
    text = builds.masked(text, root)
    text = re.sub(r'("observed_at": )\{"__float__": "[^"]*"\}', r'\1"<TIME>"', text)
    text = re.sub(r"\b\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\+00:00", "<TIME>", text)
    return re.sub(r"\bwcv-(?:[0-9a-f]{32}|[a-z0-9_]{8})\b", "wcv-<RANDOM>", text)


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    os.umask(int(spec.get("umask", "022"), 8))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    root.mkdir()
    # Made after the texts are, so that a repeated text can hold it.
    spec = json.loads(json.dumps(shared.made(spec)).replace("$root", str(root)))
    for action in sandboxes.expanded(spec.get("files", [])):
        shared.act(root, action)
    calls = expanded(spec)
    env = {**os.environ, **spec.get("env", {})}
    env = {key: value for key, value in env.items() if value is not None}
    request = {"op": "codex_tester.run", "args": [calls], "kwargs": {}}
    done = subprocess.run(argv[2:], input=json.dumps(request).encode("utf-8"), cwd=root, env=env, capture_output=True,
                          timeout=300)
    # So that the harness can remove what a case made unreadable.
    subprocess.run(["/bin/chmod", "-R", "u+rwX", str(root)], check=True)
    tag, _, payload = done.stdout.partition(b"\n")
    if done.returncode or done.stderr or tag != b"#json":
        sys.stderr.write((done.stdout + done.stderr).decode("utf-8", "replace") + f"the side exited {done.returncode}\n")
        return 3
    for request, answer in zip(spec["calls"], json.loads(payload), strict=True):
        [(kind, value)] = answer.items()
        request = shared.shortened(json.dumps(request)).replace(str(root), "<ROOT>")[:300].rstrip()
        print(masked(f"== {request}\n" + shared.shortened("\n".join(lines_of(kind, value))), root))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
