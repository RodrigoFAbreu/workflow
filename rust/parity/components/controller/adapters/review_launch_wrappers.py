#!/usr/bin/env python3
r"""The cases of the launch of a review and of the functional tester (`c17d-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `review_launch.run` does. An
   outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is a function of the module, or
       "harnesses"     the fields of the registered harnesses
       "sh"            runs a script with /bin/sh in the scene; its output is the answer
       "launch_review", "launch_functional"
                       with the keyword arguments of the function, "harness", "binary" and "round" for its longer
                       names, and
                         "on_spawn": {"sh": SCRIPT, "error": TEXT, "interrupt": true}, what happens at the start;
                         "identities": the answers of the reader of the state, each a text, null, {"error": TEXT} or
                           {"interrupt": true};
                         "composed": the answer of the composing command, which is not run then;
                         "repo", "head": what the tester's candidate is captured from;
                         "probe": {} for a host that is fit, {"refused": TEXT, "facts": {...}}, or "real"
                       The answer has how it ended, how often it called back, and the facts in their order
       "settle_functional"
                       with the result of the last launch
       "retain_pending_verdict"
                       with the runtime root, the job and how often it is called
       "claude_selection_error"
                       an error is shown as if it was raised
   A layout is {"runtime_root", "job_id"}. A path is a text or {"hex": BYTES}. `sys.executable` is `python3`, which the
   port looks up on PATH.

2. `review_launch_wrappers.py SCENE -- COMMAND [ARG ...]` makes the files of SCENE in an empty directory, runs COMMAND
   (one side) there once with all calls, and prints each call, cut to 300 characters, and its outcome.

SCENE is {"files": [ACTION, ...], "env": {NAME: VALUE or null}, "umask": "022", "calls": [CALL, ...]} with the texts and
actions of `functional_wrappers.py`. In a text, `$root` is the scene's directory, in the output <ROOT>. The processes of
a run are found by a tag in `/proc`, so a case gives `$root` as the outer tag: no two runs then have the same.
"""
import dataclasses
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from unittest import mock

import functional_run_wrappers as scenes
import functional_wrappers as shared
import review_run_wrappers as runs


# ------------------------------------------------------------------ the wrapper

def path(value):
    return None if value is None else Path(scenes.path(value))


def scripted(value):
    if isinstance(value, dict) and value.get("interrupt"):
        raise KeyboardInterrupt
    if isinstance(value, dict) and "error" in value:
        raise ValueError(value["error"])


def failure(exc):
    if isinstance(exc, KeyboardInterrupt):
        return {"raised": "KeyboardInterrupt: "}
    return runs.failure(exc)


def shown(value):
    """A fact of a result as the port has it."""
    from controller import review

    if isinstance(value, review.VerdictCheck):
        return {"status": value.status, "mismatches": [
            {"label": item.label, "expected": item.expected, "found": list(item.found)} for item in value.mismatches]}
    return value


def launched(given, launch):
    out, spawned = {}, []

    def on_spawn(pid, pgid):
        spawned.append(pid == pgid)
        what = given.get("on_spawn") or {}
        if "sh" in what:
            scenes.shell(what["sh"])
        scripted(what)

    try:
        assert launch(on_spawn, out) is out
        ended = {"ok": None}
    except (Exception, KeyboardInterrupt) as exc:
        ended = failure(exc)
    return out, {"ended": ended, "spawned": sum(spawned), "out": [[key, shown(value)] for key, value in out.items()]}


def launch_review(review, given):
    identities = given.get("identities")
    left = iter(identities or [])

    def identity():
        found = next(left, None)
        scripted(found)
        return found

    composed = given.get("composed")
    return launched(given, lambda on_spawn, out: review.launch_review(
        worktree=path(given["worktree"]), runtime_root=path(given["runtime_root"]), job_id=given["job_id"],
        harness_name=given["harness"], binary_name=given["binary"], operator_home=path(given["operator_home"]),
        stage=given["stage"], manifest=given["manifest"], bundle_dir=given["bundle_dir"], model=given["model"],
        effort=given["effort"], timeout=given["timeout"], feedback_dir=path(given.get("feedback_dir")),
        state_identity=None if identities is None else identity, brief=given.get("brief"),
        changes_path=given.get("changes_path"), external_round=given.get("round"),
        compose=None if composed is None else lambda env: composed, system_dir=path(given["system_dir"]),
        inherited_env=given["inherited_env"], on_spawn=on_spawn, out=out))


def launch_functional(review, given):
    from controller import functional_review as fr

    candidate = fr.capture_candidate(path(given["repo"]), given["head"], branch="main")
    flows = fr.candidate_flows(candidate)
    told = given.get("probe") or {}

    def probe():
        if "refused" in told:
            raise fr.TesterUnavailable(told["refused"], evidence=dict(told.get("facts", {})))
        scripted(told)

    build = fr.build_sandbox

    def build_sandbox(*args, **kwargs):
        return build(*args, python="python3", package_parent=Path("/opt/pkg"), **kwargs)

    with scenes.roots_of(fr, given.get("tmp_roots")), mock.patch.object(fr, "build_sandbox", build_sandbox):
        return launched(given, lambda on_spawn, out: review.launch_functional(
            candidate=candidate, flows=flows, runtime_root=path(given["runtime_root"]), job_id=given["job_id"],
            work_item_id=given["work_item_id"], operator_home=path(given["operator_home"]), model=given["model"],
            effort=given["effort"], timeout=given["timeout"], binary_name=given["binary"],
            system_dir=path(given["system_dir"]), inherited_env=given["inherited_env"], on_spawn=on_spawn, out=out,
            probe=None if told == "real" else probe))


def call(name, args, kept):
    from controller import review

    if name == "sh":
        return scenes.shell(*args)
    if name == "harnesses":
        fields = ("name", "verdict_family", "display", "home_name", "credential_file", "credential_lock", "strip_paths",
                  "default_binary", "system_dir", "keeps_sessions")
        assert set(fields) < {field.name for field in dataclasses.fields(review.ReviewHarness)}
        return [{field: getattr(harness, field) for field in fields} for harness in review.HARNESSES.values()]
    if name == "harness":
        return review.harness(*args).name
    if name in ("launch_review", "launch_functional"):
        kept["last"], answer = globals()[name](review, args[0])
        return answer
    if name == "settle_functional":
        return review.settle_functional(kept["last"]) or "settled"
    if name == "compose_config":
        layout, binary, env, model, effort, timeout = args
        return review.compose_config(path(binary), runs.layout(review, layout), env, model=model, effort=effort,
                                     timeout=timeout)
    if name == "retain_verdict":
        return review._retain_verdict(path(args[0]), *args[1:])
    if name == "retain_pending_verdict":
        root, job, times = args
        held = {"verdicts": []}
        for _ in range(times):
            review.retain_pending_verdict(held, path(root), review.JobLayout(path(root), job))
        return held["verdicts"]
    if name == "retained_codex_homes":
        return review.retained_codex_homes(path(args[0]))
    if name == "sweep_retained":
        return review.sweep_retained(path(args[0]), now=args[1])
    if name == "local_origin_refs":
        return review._local_origin_refs(path(args[0]))
    if name == "claude_selection_error":
        found = review.claude_selection_error(args[0], path(args[1]))
        if found is not None:
            raise found
        return None
    if name == "retry_changed_status":
        return review.retry_changed_status(*args)
    raise SystemExit(f"no call {name}")


def run(requests):
    sys.executable = "python3"
    out, kept = [], {}
    for name, *args in requests:
        try:
            answer = {"ok": call(name, args, kept)}
        except (Exception, KeyboardInterrupt) as exc:
            answer = failure(exc)
        out.append(scenes.clean(answer))
    return out


# -------------------------------------------------------------------- the scene

def lines_of(kind, value):
    """An outcome by lines: a text by its own, the facts of a launch one each."""
    if isinstance(value, dict) and "ended" in value:
        yield f"{kind} ended {json.dumps(value['ended'])}, called back {value['spawned']}"
        yield from (f"  {key}: {json.dumps(item)}" for key, item in value["out"])
    else:
        yield from (f"{kind} {json.dumps(item)}" for item in (value.split("\n") if isinstance(value, str) else [value]))


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    os.umask(int(spec.get("umask", "022"), 8))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    root.mkdir()
    # Made after the texts are, so that a repeated text can hold it.
    spec = json.loads(json.dumps(shared.made(spec)).replace("$root", str(root)))
    for action in spec.get("files", []):
        shared.act(root, action)
    env = {**os.environ, **spec.get("env", {})}
    env = {key: value for key, value in env.items() if value is not None}
    request = {"op": "review_launch.run", "args": [spec["calls"]], "kwargs": {}}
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
        request = shared.shortened(json.dumps(request)).replace(str(root), "<ROOT>")
        text = shared.shortened("\n".join(lines_of(kind, value))).replace(str(root), "<ROOT>")
        text = text.replace(str(root.parent), "<HOME>")
        # The time of the reading.
        text = re.sub(r'("observed_at": )\{"__float__": "[^"]*"\}', r'\1"<TIME>"', text)
        text = re.sub(r"\bwcf-(?:[0-9a-f]{32}|[a-z0-9_]{8})\b", "wcf-<RANDOM>", text)
        # The mark of one launch of a job.
        text = re.sub(r":run-[0-9a-f]{16}\b", ":run-<RANDOM>", text)
        text = re.sub(r"\.[0-9a-f]{16}\.tmp\b", ".<RANDOM>.tmp", text)
        print(f"== {request[:300].rstrip()}\n{text}".replace("/home/", "/<HOME>/"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
