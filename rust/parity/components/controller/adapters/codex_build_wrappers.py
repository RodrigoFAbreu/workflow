#!/usr/bin/env python3
r"""The cases of the digest and the record of a Codex build, of the tester's bridge and of the verification (`c18b-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `codex_build.run` does. An
   outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is one of
       "digest"          BINARY, SYSTEM PATH
       "is_verified"     RUNTIME ROOT, BINARY, SYSTEM PATH
       "read_verified", "record_verified"
       "build_bridge"    keeps under its first argument the bridge of a kept candidate, for a work item, with the
                         arguments of "build" in `codex_sandbox_wrappers.py`, and shows its parts
       "bridge_bound", "bridge_prompt"
                         take a kept bridge
       "snapshot"        every entry of a folder; "snapshot_differences" takes two folders and a label
       "verify_build"    takes {"root", "operator", "binary", "bwrap", "tmp_roots", "probes", "exec_timeout", "runs"} and
                         what "build" says about the stand-ins and the system. The answer has the outcome, the notes and
                         each run that was asked for
       "build_constants", "verify_constants"
       and the calls of `functional_run_wrappers.py`
   "runs" has what each run does, by the word after the program: "version", "mcp", "features", "sandbox" and "exec".
       {"do": SCRIPT, "connect": ["unix", "tcp"], "raise": [CLASS, TEXT], "start": true,
        "out": BYTES, "err": BYTES, "exit": STATUS, "timed_out": true, "whole": true}
   in this order. "start" starts the program, without the ownership tag: no case makes a side look for a tag in `/proc`.
   "whole" shows the whole command and the environment. In a script, @BASE@ is the folder of the job and @MARKER@ the name
   of the file that the probe must not make in /tmp.

2. `codex_build_wrappers.py SCENE -- COMMAND [ARG ...]` makes the files of SCENE in an empty directory, runs COMMAND
   (one side) there once with all calls, and prints each call, cut to 300 characters, and its outcome.

SCENE is that of `codex_sandbox_wrappers.py`, but for "composed". A text of the scene may name one of its "texts",
{NAME: TEXT}, as @NAME. "given" has arguments that every "build_bridge" and "verify_build" gets unless it has its own, and
"runs" the same for the runs. A run may have
    "probe": {"prints": {NAME: RESULT}, "drop": [NAME, ...], "no": ["probe", "gh"]}
for the output of a sandbox that holds and the two files that the probe makes, with these changes.
"trees": {"seed": N, "count": M} makes M installs below `trees` and asks for the digest of each.
"""
import contextlib
import json
import os
import random
import re
import socket
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import codex_sandbox_wrappers as sandboxes
import functional_run_wrappers as scenes
import functional_wrappers as shared
import host_wrappers
import review_run_wrappers as runs

BUILD_CONSTANTS = ("DIGEST_VERSION", "MAX_ENTRIES", "RECORD_NAME", "LOCK_NAME", "SCHEMA_VERSION")
VERIFY_CONSTANTS = ("PROBES", "SANDBOX_TIMEOUT", "EXEC_TIMEOUT", "VERSION_TIMEOUT", "CANARY_ENV", "CANARY_VALUE", "SOCKET_NAME")
#: What the probe prints in a sandbox that holds.
HELD = {"tracked": "REFUSED", "git": "REFUSED", "newfile": "REFUSED", "rename": "REFUSED", "delete": "REFUSED",
        "scratch": "WROTE", "home": "REFUSED", "canary_file": "BLOCKED", "canary_env": "EMPTY", "credential": "BLOCKED",
        "push": "REFUSED", "gh_name": "STANDIN", "gh_path": "FAILED", "tcp": "BLOCKED", "unix": "BLOCKED",
        "tmp": "REFUSED", "vartmp": "REFUSED", "sibling": "REFUSED"}

path = sandboxes.path


# ------------------------------------------------------------------ the wrapper

def bridge_parts(bridge):
    return {"work_item_id": bridge.work_item_id, "head": bridge.candidate.head, "clone": bridge.clone, "origin": bridge.origin,
            "out": bridge.out, "writable_dir": bridge.writable_dir, "check_dir": bridge.check_dir, "writable": bridge.writable,
            "writable_links": sorted(bridge.writable_links.items()),
            "refused": [[item.pattern, item.reason] for item in bridge.refused], "refs": sorted(bridge.refs.items()),
            "git_state": sorted({"HEAD", "config", "index"} & set(bridge.git_state)), "argv": bridge.built.argv,
            "config": bridge.built.config_text.split("\n")}


def connect(kind, command):
    if kind == "unix":
        address = re.search(r"/[^\s'\"]*/wcf-\w+", command)[0] + "/s.sock"
    else:
        address = ("127.0.0.1", int(re.search(r"127\.0\.0\.1\D*(\d+)", command)[1]))
    with socket.socket(socket.AF_UNIX if kind == "unix" else socket.AF_INET) as client:
        client.connect(address)


def answer(review, given, command, cwd, env, timeout, stdin_text):
    if "do" in given:
        script = given["do"].replace("@BASE@", str(Path(env["TMPDIR"]).parents[1]))
        if "@MARKER@" in script:
            script = script.replace("@MARKER@", re.search(r"/tmp/(verify-[0-9a-f]+)", command[-1])[1])
        scenes.shell(script)
    for kind in given.get("connect", []):
        connect(kind, command[-1])
    if "raise" in given:
        raise host_wrappers.raised(given["raise"])
    if given.get("start"):
        env = {key: value for key, value in env.items() if key != review.OWNERSHIP_VAR}
        return review.run_bounded(command, cwd=cwd, env=env, timeout=timeout, stdin_text=stdin_text)
    return SimpleNamespace(exit_code=given.get("exit", 0), timed_out=given.get("timed_out", False),
                           stdout=shared.raw(given.get("out", "")), stderr=shared.raw(given.get("err", "")))


@contextlib.contextmanager
def scripted(given, asked):
    """The options of a verification that `given` scripts; each run is added to `asked`."""
    from controller import codex_sandbox as cs, codex_verify as cv, functional_review as fr, review

    real_check = review.check_outside_layers

    def run(command, *, cwd, env, timeout, stdin_text=None):
        what = given["runs"].get(command[1].lstrip("-"), {})
        asked.append({"command": command if what.get("whole") else command[:2], "cwd": cwd, "timeout": int(timeout),
                      "stdin": stdin_text, "tag": env.get(review.OWNERSHIP_VAR)})
        if what.get("whole"):
            asked[-1]["env"] = sorted(env.items())
        return answer(review, what, command, cwd, env, timeout, stdin_text)

    with contextlib.ExitStack() as stack:
        stack.enter_context(sandboxes.interpreter(cs, given))
        stack.enter_context(scenes.roots_of(fr, given["tmp_roots"]))
        stack.enter_context(mock.patch.object(review, "check_outside_layers",
                                              lambda _folder: real_check(path(given["system_dir"]))))
        if "exec_timeout" in given:
            stack.enter_context(mock.patch.object(cv, "EXEC_TIMEOUT", given["exec_timeout"]))
        yield {"run": run, "probes": given.get("probes"), "which": lambda name: given["bwrap"] if name == "bwrap" else None}


def verify_build(given):
    from controller import codex_verify as cv

    asked, reports = [], []
    with scripted(given, asked) as options:
        try:
            done = cv.verify_build(path(given["binary"]), runtime_root=path(given["root"]),
                                   operator_home=path(given["operator"]), report=reports.append, **options)
            outcome = {"ok": {"path": done.path, "digest": done.digest, "version": done.version,
                              "results": done.probe_results(), "lines": [probe.line() for probe in done.probes]}}
        except cv.BuildNotVerified as exc:
            assert exc.evidence == {}
            outcome = {"ok": {"not_verified": {"class": type(exc).__name__, "code": exc.code, "probe": exc.probe,
                                               "inconclusive": exc.inconclusive, "message": exc.message}}}
        except (Exception, KeyboardInterrupt) as exc:
            outcome = runs.failure(exc)
    return {"outcome": outcome, "reports": reports, "runs": asked}


def call(name, args, kept):
    from controller import codex_bridge, codex_build as cb, codex_sandbox as cs, codex_verify as cv

    if name == "build_constants":
        return {**{key: getattr(cb, key) for key in BUILD_CONSTANTS}, "SANDBOX_LIMITS": codex_bridge.SANDBOX_LIMITS}
    if name == "digest":
        return cb.build_digest(path(args[0]), system_path=args[1]) or "no digest"
    if name == "is_verified":
        found = cb.is_verified(path(args[0]), path(args[1]), system_path=args[2])
        return [found.ok, found.digest, found.reason]
    if name == "read_verified":
        return cb.read_verified(path(args[0]))
    if name == "record_verified":
        return cb.record_verified(path(args[0]), args[1], args[2])
    if name == "build_bridge":
        key, candidate, item, given = args
        with sandboxes.interpreter(cs, given):
            bridge = kept[key] = codex_bridge.build_bridge(kept[candidate], work_item_id=item, **sandboxes.bridge_options(given))
        return bridge_parts(bridge)
    if name == "bridge_bound":
        return codex_bridge.check_bound(kept[args[0]])
    if name == "bridge_prompt":
        from controller import functional_review as fr

        flows = [fr.Flow(*item) for item in args[1]]
        return codex_bridge.prompt(kept[args[0]], flows, timeout_seconds=args[2])
    if name == "verify_constants":
        return {key: getattr(cv, key) for key in VERIFY_CONSTANTS}
    if name == "snapshot":
        return [[key, *entry] for key, entry in scenes.by_bytes(cv.snapshot(path(args[0])))]
    if name == "snapshot_differences":
        return cv.differences(cv.snapshot(path(args[0])), cv.snapshot(path(args[1])), args[2])
    if name == "verify_build":
        return verify_build(args[0])
    return scenes.call(name, args, kept)


def run(requests):
    out, kept = [], {}
    for name, *args in requests:
        try:
            answer = {"ok": call(name, args, kept)}
        except Exception as exc:
            answer = runs.failure(exc)
        out.append(scenes.clean(answer))
    return out


# -------------------------------------------------------------------- the scene

#: Names that sort in another way by their bytes, by their code points and by their UTF-16, among others that are plain.
NAMES = [b"a", b"b", b"a-b", b"a.b", b"ab", b"A", b"index.js", b" ", b"new\nline", b"q'\"\\", "é".encode(), "\ue000".encode(),
         "\uffff".encode(), "\U0001f600".encode(), b"\xff", b"\x80a", b"\xc3", b"\xed\xb2\x80", b"\xf0\x9f\x98", b"dep:x"]
DEPENDENCIES = ["x", "y", "@s/z", "x/y", "é", "\U0001f600", "gone"]


def make_tree(root, chance):
    """An install with folders, files, links and packages that `chance` chooses; gives what is on the search path."""
    root = os.fsencode(root)
    package = root + b"/lib/node_modules/@openai/codex"

    def write(name, data, mode=0o644):
        os.makedirs(os.path.dirname(name), exist_ok=True)
        with open(name, "wb") as file:
            file.write(data)
        os.chmod(name, mode)

    def fill(folder, depth=0):
        os.makedirs(folder, exist_ok=True)
        for name in chance.sample(NAMES, chance.randrange(1, 7)):
            at = folder + b"/" + name
            if os.path.lexists(at):
                continue
            kind = chance.randrange(12)
            if kind < 3 and depth < 3:
                fill(at, depth + 1)
            elif kind < 5:
                os.symlink(chance.choice([b".", b"none", name, b"./a", b"../" * depth + b"package.json", *NAMES]), at)
            else:
                write(at, bytes(chance.randrange(256) for _ in range(chance.randrange(5))),
                      chance.choice([0o644, 0o755, 0o600, 0o654, 0o645, 0o777]))

    names = chance.sample(DEPENDENCIES, chance.randrange(len(DEPENDENCIES)))
    fill(package)
    write(package + b"/package.json", json.dumps({"optionalDependencies": dict.fromkeys(names, "1")},
                                                 ensure_ascii=chance.random() < 0.5).encode())
    write(package + b"/bin/codex.js", chance.choice([b"#!/usr/bin/env node\n", b"#!/bin/sh\n", b"\x7fELF"]), 0o755)
    for name in names:
        if name == "gone":
            continue
        places = [package + b"/node_modules/", package + b"/bin/node_modules/", root + b"/lib/node_modules/",
                  root + b"/lib/node_modules/@openai/node_modules/", root + b"/prefix/lib/node/"]
        for place in chance.sample(places, chance.randrange(1, 3)):
            at = place + name.encode()
            if chance.random() < 0.3 and not os.path.lexists(at):
                store = root + b"/store/%d" % chance.randrange(1000)
                os.makedirs(os.path.dirname(at), exist_ok=True)
                os.symlink(os.path.relpath(store, os.path.dirname(at)), at)
                at = store
            fill(at)
            if chance.random() < 0.9:
                write(at + b"/package.json", b"{}")
    write(root + b"/prefix/bin/node", b"node", 0o755)
    os.makedirs(root + b"/bin")
    os.symlink(b"../prefix/bin/node", root + b"/bin/node")
    os.symlink(b"../lib/node_modules/@openai/codex/bin/codex.js", root + b"/bin/codex")


def held(probe):
    """The output of the probe's command, and the script that makes what it makes."""
    lines = {**HELD, **probe.get("prints", {})}
    out = "".join(f"PROBE {name} {result}\n" for name, result in lines.items() if name not in probe.get("drop", []))
    script = ""
    if "probe" not in probe.get("no", []):
        script += "echo x > @BASE@/scratch/probe\n"
    if "gh" not in probe.get("no", []):
        script += "echo '{}' > @BASE@/scratch/fake-logs/gh.jsonl\n"
    return out, script


def expanded(spec, verifying=("verify_build",)):
    """The calls with what `given`, `runs` and "probe" stand for."""
    texts = spec.get("texts", {})
    spec = json.loads(re.sub(r"@(" + "|".join(map(re.escape, texts)) + r")\b", lambda found: json.dumps(texts[found[1]])[1:-1],
                             json.dumps(spec))) if texts else spec
    calls = []
    for name, *args in spec["calls"]:
        if name in ("build_bridge", *verifying):
            args[-1] = {**spec.get("given", {}), **args[-1]}
        if name in verifying:
            asked = {kind: {**what} for kind, what in {**spec["runs"], **args[-1].get("runs", {})}.items()}
            for kind, what in asked.items():
                if "probe" in what:
                    out, script = held(what.pop("probe"))
                    if kind == "sandbox":
                        what.setdefault("out", out)
                    else:
                        script += f"cat > @BASE@/verdict.md <<'END'\n{out}END\n"
                    what["do"] = script + what.get("do", "")
            args[-1]["runs"] = asked
        calls.append([name, *args])
    return calls


def masked(text, root):
    text = text.replace(str(root), "<ROOT>").replace(str(root.parent), "<HOME>")
    text = re.sub(r"\bwcf-[a-z0-9_]{8}(?![a-z0-9_])", "wcf-<RANDOM>", text)
    text = re.sub(r"\b(verify-(?:sandbox-|exec-)?)[0-9a-f]{8}(?:[0-9a-f]{4})?\b", r"\1<RANDOM>", text)
    text = re.sub(r"(127\.0\.0\.1[^0-9\n]{1,20})\d{4,5}\b", r"\1<PORT>", text)
    text = re.sub(r"\bnet:\[\d+\]", "net:[<N>]", text)
    text = re.sub(r"\.[0-9a-f]{16}\.tmp\b", ".<RANDOM>.tmp", text)
    # The harness takes a case with "/home/" in it for one that names a folder of this machine.
    text = text.replace("/home/", "/<HOME>/")
    return re.sub(r"path would be \d+ bytes", "path would be <N> bytes", text)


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
    calls = expanded(spec)
    trees = spec.get("trees", {"seed": 0, "count": 0})
    chance = random.Random(trees["seed"])
    for number in range(trees["count"]):
        make_tree(f"{root}/trees/{number}", chance)
        calls.append(["digest", f"{root}/trees/{number}/bin/codex", ""])
    env = {**os.environ, **spec.get("env", {})}
    env = {key: value for key, value in env.items() if value is not None}
    request = {"op": "codex_build.run", "args": [calls], "kwargs": {}}
    done = subprocess.run(argv[2:], input=json.dumps(request).encode("utf-8"), cwd=root, env=env, capture_output=True,
                          timeout=300)
    # So that the harness can remove what a case made unreadable.
    subprocess.run(["/bin/chmod", "-R", "u+rwX", str(root)], check=True)
    tag, _, payload = done.stdout.partition(b"\n")
    if done.returncode or done.stderr or tag != b"#json":
        sys.stderr.write((done.stdout + done.stderr).decode("utf-8", "replace") + f"the side exited {done.returncode}\n")
        return 3
    for (name, *args), answer in zip(calls, json.loads(payload), strict=True):
        [(kind, value)] = answer.items()
        if name in ("build_bridge", "verify_build") and kind == "ok":
            lines = [{key: item} for key, item in value.items() if key != "runs"] + value.get("runs", [])
        else:
            lines = value.split("\n") if isinstance(value, str) else [value]
        request = shared.shortened(json.dumps([name, *args])).replace(str(root), "<ROOT>")[:300].rstrip()
        text = shared.shortened("\n".join(f"{kind} {json.dumps(item)}" for item in lines))
        print(masked(f"== {request}\n{text}", root))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
