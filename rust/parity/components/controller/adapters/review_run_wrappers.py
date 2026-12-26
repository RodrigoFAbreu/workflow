#!/usr/bin/env python3
r"""The cases of the bounded run of a reviewer, of what is read after it, and of the Claude reviewer (`c17b-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `review_run.run` does. An
   outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is a function of the module, or
       "constants"
       "sh"            runs a script with /bin/sh in the scene; its output is the answer
       "run"           `run_bounded` of {"command", "cwd", "env", "timeout", "stdin", "until_id"}; the last one holds
                       the input open until a message with that id came
       "answered", "is_limit_error", "file_url_path", "sessions_in"
                       the function with a leading underscore
       "end_readings"  of a harness, by name
       "claude_attempt", "claude_run"
                       with the fields of the context, "prompt" and for the second "command", "cwd", "tools" and
                       "keep_verdict". Without "env" it is the reviewer's own, less the ownership tag: no case makes
                       a side look for a tag in `/proc`
       "check_functional_settings"
                       of a sandbox with the given places. "derived" replaces what it derives; with "write" the
                       answer is what it derives
   A layout is {"runtime_root", "job_id"}. A path is a text or {"hex": BYTES}. In an answer, a byte of a path that is
   not UTF-8 shows as the text `\udcXX`.

2. `review_run_wrappers.py SCENE -- COMMAND [ARG ...]` makes the files of SCENE in an empty directory, runs COMMAND
   (one side) there once with all calls, and prints each call, cut to 300 characters, and its outcome.

SCENE is {"files": [ACTION, ...], "umask": "022", "calls": [CALL, ...]} with the texts and actions of
`functional_wrappers.py`. In a text, `$root` is the scene's directory, in the output <ROOT>. A folder "home" is `$home`, in the output <HOME>: the
harness takes a case with that name between slashes for one that names a folder of this machine.
"""
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from unittest import mock

import functional_run_wrappers as scenes
import functional_wrappers as shared

CONSTANTS = ("CLAUDE_PINNED_VERSION", "CLAUDE_DEFAULT_MODEL", "CLAUDE_DEFAULT_EFFORT", "CLAUDE_EFFORTS", "CLAUDE_TOOLS",
             "CLAUDE_CREDENTIAL_FILE", "CLAUDE_FIXED_ENV", "CLAUDE_STATE_ENTRIES", "CLAUDE_STARTUP_LOADED",
             "CLAUDE_SYSTEM_LAYER_DIR", "CLAUDE_SYSTEM_LAYER_ENTRIES", "CLAUDE_FORBIDDEN_HOME_ENTRIES", "LIMIT_ERRORS")


# ------------------------------------------------------------------ the wrapper

def path(value):
    return Path(scenes.path(value))


def layout(review, value):
    return review.JobLayout(path(value["runtime_root"]), value["job_id"])


def shown_reasoning(review, value):
    return {"failed": value.text} if isinstance(value, review.UsageReadingFailed) else value


def shown_run(run):
    return {"exit_code": run.exit_code, "timed_out": run.timed_out, "stdout": run.stdout.decode("utf-8", "replace"),
            "stderr": run.stderr.decode("utf-8", "replace"), "leads_its_group": run.pid == run.pgid}


def failure(exc):
    """The outcome of a call that raised `exc`."""
    from controller.errors import ControllerError

    if isinstance(exc, ControllerError):
        return {"refused": {"class": type(exc).__name__, "code": exc.code, "message": exc.message,
                            "evidence": exc.evidence}}
    return {"raised": f"{type(exc).__name__}: {exc}"}


def attempt(review, name, given):
    env = given.get("env")
    if env is None:
        env = review.claude_environment(layout(review, given), path(given["binary"]), "", {})
        del env[review.OWNERSHIP_VAR]
    ctx = review.AttemptContext(
        layout=layout(review, given), binary=path(given["binary"]), env=env, model=given["model"],
        effort=given["effort"], timeout=given["timeout"], system_dir=path(given["system_dir"]))
    spawned = []

    def on_spawn(pid, pgid):
        spawned.append(pid == pgid)

    try:
        if name == "claude_attempt":
            done = review._claude_attempt(ctx, given["prompt"], on_spawn)
        else:
            done = review._claude_run(ctx, given["command"], given["prompt"], on_spawn, cwd=path(given["cwd"]),
                                      tools=given["tools"], keep_verdict=given["keep_verdict"])
    except Exception as exc:
        paid = [exc.figures, shown_reasoning(review, exc.reasoning)] if hasattr(exc, "figures") else None
        return {"spawned": sum(spawned), "failed": failure(exc), "paid": paid}
    run = shown_run(done.run)
    del run["stdout"]
    return {"spawned": sum(spawned), **run, "verdict": done.verdict, "limit_error": done.limit_error,
            "limit_detail": done.limit_detail, "subagents": done.subagents, "readings": done.readings,
            "failure": done.failure, "first_readings": done.first_readings, "figures": done.figures,
            "reasoning": shown_reasoning(review, done.reasoning)}


def settings(review, given):
    from controller import functional_review as fr

    box = fr.Sandbox(
        runtime_root=path(given["base"]), job_id="job", work_item_id="item-1", base=path(given["base"]), candidate=None,
        writable=tuple(given.get("writable", [])), refused=(), git_state={}, refs={}, tmp_dir=path(given["tmp"]),
        operator_home=path(given["operator_home"]), account_file=path(given["account_file"]))
    if "write" in given:
        return box.settings()
    if "derived" not in given:
        return review.check_functional_settings(box)
    with mock.patch.object(fr.Sandbox, "settings", return_value=given["derived"]):
        return review.check_functional_settings(box)


def call(name, args):
    from controller import review

    if name == "sh":
        return scenes.shell(*args)
    if name == "constants":
        found = {key: getattr(review, key) for key in CONSTANTS}
        return {key: sorted(value) if isinstance(value, frozenset) else value for key, value in found.items()}
    if name == "run":
        given = args[0]
        until = given.get("until_id")
        return shown_run(review.run_bounded(
            given["command"], cwd=path(given["cwd"]), env=given["env"], timeout=given["timeout"],
            stdin_text=given.get("stdin"),
            hold_open_until=until and (lambda output: review._answered(output, until))))
    if name == "answered":
        return review._answered(shared.raw(args[0]), args[1])
    if name in ("is_limit_error", "file_url_path"):
        return getattr(review, f"_{name}")(*args)
    if name == "sessions_in":
        return review._sessions_in(path(args[0]))
    if name == "scan_rollouts":
        return vars(review.scan_rollouts(path(args[0])))
    if name == "end_readings":
        return review.HARNESSES[args[0]].end_readings(path(args[1]))
    if name in ("claude_argv", "functional_argv"):
        binary, model, effort, *flags = args
        flags = {"flags": flags[0]} if flags else {}
        return getattr(review, name)(binary=path(binary), model=model, effort=effort, **flags)
    if name in ("check_claude_argv", "check_functional_argv"):
        command, model, effort, *flags = args
        flags = {"flags": [scenes.path(flag) for flag in flags[0]]} if flags else {}
        return getattr(review, name)([scenes.path(item) for item in command], model=model, effort=effort, **flags)
    if name == "claude_environment":
        found = review.claude_environment(layout(review, args[0]), path(args[1]), args[2], args[3])
        return sorted(found.items())
    if name == "build_claude_home":
        return review.build_claude_home(layout(review, args[0]), path(args[1]))
    if name == "check_claude_home":
        return review.check_claude_home(layout(review, args[0]))
    if name == "check_claude_outside_layers":
        return review.check_claude_outside_layers(path(args[0]))
    if name == "parse_claude_stream":
        return vars(review.parse_claude_stream(shared.raw(args[0])))
    if name == "check_claude_init":
        init, model, *tools = args
        return review.check_claude_init(init, model=model, **({"tools": tools[0]} if tools else {}))
    if name in ("claude_attempt", "claude_run"):
        return attempt(review, name, args[0])
    if name == "result_reasoning":
        return shown_reasoning(review, review.result_reasoning(*args))
    if name == "check_functional_settings":
        return settings(review, args[0])
    if name in ("result_figures", "add_figures"):
        return getattr(review, name)(*args)
    raise SystemExit(f"no call {name}")


def run(requests):
    out = []
    for name, *args in requests:
        try:
            answer = {"ok": call(name, args)}
        except Exception as exc:
            answer = failure(exc)
        out.append(scenes.clean(answer))
    return out


# -------------------------------------------------------------------- the scene

def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    os.umask(int(spec.get("umask", "022"), 8))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    root.mkdir()
    # Made after the texts are, so that a repeated text can hold it.
    spec = json.loads(json.dumps(shared.made(spec)).replace("$root", str(root)).replace("$home", "home"))
    for action in spec.get("files", []):
        shared.act(root, action)
    request = {"op": "review_run.run", "args": [spec["calls"]], "kwargs": {}}
    done = subprocess.run(argv[2:], input=json.dumps(request).encode("utf-8"), cwd=root, capture_output=True,
                          timeout=100)
    # So that the harness can remove what a case made unreadable.
    subprocess.run(["/bin/chmod", "-R", "u+rwX", str(root)], check=True)
    tag, _, payload = done.stdout.partition(b"\n")
    if done.returncode or done.stderr or tag != b"#json":
        sys.stderr.write((done.stdout + done.stderr).decode("utf-8", "replace") + f"the side exited {done.returncode}\n")
        return 3
    for request, answer in zip(spec["calls"], json.loads(payload), strict=True):
        [(kind, value)] = answer.items()
        lines = value.split("\n") if isinstance(value, str) else [value]
        request = shared.shortened(json.dumps(request)).replace(str(root), "<ROOT>")
        text = shared.shortened("\n".join(f"{kind} {json.dumps(item)}" for item in lines))
        text = text.replace(str(root), "<ROOT>")
        # The time of the reading.
        text = re.sub(r'("observed_at": )\{"__float__": "[^"]*"\}', r'\1"<TIME>"', text)
        text = re.sub(r"\.[0-9a-f]{16}\.tmp\b", ".<RANDOM>.tmp", text)
        print(f"== {request[:300].rstrip()}\n{text}".replace("/home/", "/<HOME>/"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
