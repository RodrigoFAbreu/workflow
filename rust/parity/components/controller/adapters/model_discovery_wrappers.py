#!/usr/bin/env python3
"""Compare scripted lookups and their effects on a temporary runtime root."""

import builtins
import dataclasses
import datetime
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

TOKEN = "0123456789abcdef"
OWNERSHIP = "WORKFLOW_CONTROLLER_OWNERSHIP"
NOW = "2026-11-16T12:00:00Z"
GOOD = '{"models":[{"slug":"gpt-6.1-sol","visibility":"list"},' \
       '{"slug":"gpt-6.1-terra","visibility":"list"},{"slug":"gpt-reserve","visibility":"hide"}]}'


def raw(spec):
    if isinstance(spec, str):
        return spec.encode("utf-8")
    if "repeat" in spec:
        return raw(spec.get("prefix", "")) + raw(spec["repeat"]) * spec["count"]
    return bytes.fromhex(spec["hex"])


def raise_scripted(error):
    from controller.errors import ReviewLaunchRefusedError

    name, message = error["class"], error["message"]
    if name == "ReviewLaunchRefusedError":
        raise ReviewLaunchRefusedError(message, evidence={})
    if name == "KeyboardInterrupt":
        raise KeyboardInterrupt
    raise getattr(builtins, name)(message)


def display_text(text):
    # The frame needs UTF-8. Show any lone surrogate as an escape and compare cache bytes too.
    return text.encode("utf-8", "backslashreplace").decode("utf-8")


def stabilize_reason(row):
    record = row["result"].get("ok")
    if record and record["reason"]:
        # The native recursion guard's stack measurement varies between Python processes.
        record["reason"] = re.sub(
            r"\Athe answer is not JSON: Stack overflow \(used [0-9]+ kB\)(?= while decoding a JSON )",
            "the answer is not JSON: Stack overflow (used <stack> kB)",
            record["reason"],
        )


def lookups(specs):
    from controller import model_discovery, review, runtime
    from controller.errors import ControllerError

    tags = {}

    def show_tag(value):
        prefix, _, tag = value.rpartition(":")
        if not re.fullmatch(rf"model-lookup-{os.getpid()}-[0-9a-f]{{16}}", tag):
            return value
        index = tags.setdefault(tag, len(tags) + 1)
        return (prefix + ":" if prefix else "") + f"model-lookup-<pid>-<{index}>"

    def look(spec):
        calls = []

        def resolve(name):
            calls.append({"resolve": name})
            resolver = spec["resolve"]
            if "error" in resolver:
                raise_scripted(resolver["error"])
            return Path(resolver["binary"])

        def run(command, *, cwd, env, timeout):
            env = dict(sorted(env.items()))
            env[OWNERSHIP] = show_tag(env[OWNERSHIP])
            calls.append({"run": {"command": list(command), "cwd": str(cwd), "env": env, "timeout": int(timeout)}})
            script = spec["run"]
            if "error" in script:
                raise_scripted(script["error"])
            return review.RunResult(script["exit_code"], script["timed_out"], raw(script["stdout"]),
                                    raw(script.get("stderr", "")), 1, 1)

        try:
            answer = model_discovery.lookup(spec["harness"], Path(spec["root"]),
                                            now=datetime.datetime.fromisoformat(spec["now"]),
                                            run=run, resolve=resolve, allow_run=spec["allow_run"],
                                            environ=spec["environ"])
        except ControllerError as exc:
            result = {"refused": {"class": type(exc).__name__, "code": exc.code,
                                  "message": exc.message, "evidence": exc.evidence}}
        except (Exception, KeyboardInterrupt, SystemExit) as exc:
            result = {"raised": f"{type(exc).__name__}: {exc}"}
        else:
            record = dataclasses.asdict(answer)
            record["models"] = [display_text(model) for model in record["models"]]
            result = {"ok": record}
        return {"result": result, "calls": calls}

    # Only the writer's temporary name is fixed. Each actual lookup draws a new ownership tag.
    with patch.object(runtime, "secrets", SimpleNamespace(token_hex=lambda _: TOKEN)):
        return [look(spec) for spec in specs]


def snapshot(root):
    tree = {}
    for path in sorted(root.rglob("*")):
        mode = path.lstat().st_mode
        entry = {"mode": oct(stat.S_IMODE(mode))}
        if stat.S_ISLNK(mode):
            entry["link"] = os.readlink(path)
        elif stat.S_ISREG(mode):
            data = path.read_bytes()
            if len(data) > 4096:
                entry["sha256"] = hashlib.sha256(data).hexdigest()
            else:
                entry["bytes"] = data.hex()
        tree[str(path.relative_to(root))] = entry
    return tree


def setup(scene, base):
    base.mkdir()
    if scene.get("root_exists", True):
        (base / "runtime").mkdir()
    for entry in scene.get("setup", []):
        path = base / entry["path"]
        path.parent.mkdir(parents=True, exist_ok=True)
        if "link" in entry:
            path.symlink_to(entry["link"])
        else:
            if entry.get("directory"):
                path.mkdir()
            else:
                path.write_bytes(raw(entry["data"]))
            if "mode" in entry:
                path.chmod(int(entry["mode"], 8))


def requests(scene, base):
    for call in scene.get("calls", [{}]):
        yield {
            "harness": call.get("harness", "codex"),
            "root": str(base / call.get("root", "runtime")),
            "now": call.get("now", NOW),
            "resolve": {"binary": str(Path.cwd() / base / "bin/codex"), **call.get("resolve", {})},
            "run": {"exit_code": 0, "timed_out": False, "stdout": GOOD, **call.get("run", {})},
            "allow_run": call.get("allow_run", True),
            "environ": call.get("environ", {"HOME": "/h", "CODEX_HOME": "/c"}),
        }


def drive(spec, command):
    os.umask(0o022)
    base = Path("scenes")
    base.mkdir()
    scenes = spec["scenes"]
    calls, before, counts = [], {}, []
    try:
        for scene in scenes:
            name = scene["id"]
            place = base / name
            setup(scene, place)
            before[name] = snapshot(place)
            current = list(requests(scene, place))
            counts.append(len(current))
            calls.extend(current)
        env = dict(os.environ, HOME="/scripted-home", CODEX_HOME="/scripted-codex",
                   WORKFLOW_CONTROLLER_OWNERSHIP="inherited", TZ="UTC", SECRET="trimmed")
        request = {"op": "model_discovery.lookups", "args": [calls]}
        proc = subprocess.run(command, input=json.dumps(request).encode(), capture_output=True, env=env)
        prefix = os.fsencode(Path.cwd()) + b"/"
        sys.stderr.buffer.write(proc.stderr.replace(prefix, b""))
        tag, _, payload = proc.stdout.partition(b"\n")
        if proc.returncode or tag != b"#json":
            sys.stdout.buffer.write(proc.stdout)
            return proc.returncode or 2
        results = json.loads(payload.replace(prefix, b""))
        if len(results) != len(calls):
            raise RuntimeError("the side returned the wrong number of lookups")
        for row in results:
            stabilize_reason(row)
        offset = 0
        for scene, count in zip(scenes, counts, strict=True):
            name = scene["id"]
            after = snapshot(base / name)
            original = before[name]
            result = {
                "lookups": results[offset:offset + count],
                "changed": {path: entry for path, entry in after.items() if original.get(path) != entry},
                "removed": sorted(original.keys() - after.keys()),
            }
            offset += count
            if spec.get("digest"):
                body = json.dumps(result, ensure_ascii=True, separators=(",", ":"), sort_keys=True)
                result = {"sha256": hashlib.sha256(body.encode()).hexdigest()}
            print(json.dumps({"scene": name, **result}, ensure_ascii=False))
        return 0
    finally:
        shutil.rmtree(base)


if __name__ == "__main__":
    filename, delimiter, *command = sys.argv[1:]
    if delimiter != "--" or not command:
        sys.exit("usage: model_discovery_wrappers.py SCENES -- COMMAND [ARG ...]")
    import scene_setup

    scene_setup.run(lambda: drive(json.loads(Path(filename).read_text()), command))
