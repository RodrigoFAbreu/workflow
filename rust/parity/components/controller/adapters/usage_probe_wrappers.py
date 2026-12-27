#!/usr/bin/env python3
"""Drive the frozen usage probes and their Rust equivalents with isolated fixtures."""

import dataclasses
import itertools
import json
import math
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path
from unittest.mock import patch
from uuid import UUID


def raw(value):
    return value.encode() if isinstance(value, str) else bytes.fromhex(value["hex"])


def place_entries(base, entries):
    for name, spec in entries.items():
        path = base / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if spec is None:
            path.unlink()
        elif isinstance(spec, dict) and "link" in spec:
            path.symlink_to(spec["link"])
        elif spec == {"dir": True} or isinstance(spec, dict) and "mtime" in spec:
            path.mkdir(exist_ok=True)
            if "mtime" in spec:
                os.utime(path, (spec["mtime"], spec["mtime"]))
        else:
            path.write_bytes(raw(spec))


def line(value):
    return json.dumps(value, separators=(",", ":")) + "\n"


CODEX_EVENT = {
    "timestamp": "2023-11-14T22:13:20Z",
    "type": "event_msg",
    "payload": {"type": "token_count", "rate_limits": {
        "primary": {"used_percent": 7, "window_minutes": 300, "resets_at": 1700003600},
        "secondary": {"used_percent": 3, "window_minutes": 10080, "resets_at": 1700500000},
    }},
}
CLAUDE_EVENT = {"type": "rate_limit_event", "rate_limit_info": {"rateLimitType": "five_hour",
                 "utilization": 0.12, "resetsAt": 1700004000, "status": "allowed"}}
ROLLOUT = "sessions/2023/11/14/rollout-probe.jsonl"


def fake():
    """Run as the isolated provider executable."""
    place = Path(sys.argv[0]).resolve().parent.parent
    kind = sys.argv[1]
    script = json.loads((place / "program.json").read_text()).get(kind, {})
    private = Path(os.environ["CLAUDE_CONFIG_DIR" if kind == "-p" else "CODEX_HOME"])
    credential = private / (".credentials.json" if kind == "-p" else "auth.json")
    if kind == "app-server":
        supplied = "".join(sys.stdin.readline() for _ in range(3))
    else:
        supplied = sys.stdin.read()
    with (place / "launched.jsonl").open("a") as log:
        log.write(line({"kind": kind, "stdin": supplied, "credential_mode": oct(stat.S_IMODE(credential.stat().st_mode))}))
    place_entries(private, script.get("private", {}))
    place_entries(place, script.get("changes", {}))
    if kind == "exec" and script.get("reading", True):
        place_entries(private, {ROLLOUT: script.get("rollout", line(CODEX_EVENT))})
    if script.get("block_remove"):
        job = private.parent
        shutil.rmtree(job)
        job.symlink_to(place / "system", target_is_directory=True)
    if script.get("signal"):
        os.kill(os.getppid(), signal.SIGINT)
        time.sleep(30)
    if script.get("hang"):
        time.sleep(30)
    if kind == "app-server":
        answer = {"id": 2, "result": {"config": {}, "origins": {}, "layers": [
            {"name": {"type": "user", "file": str(private / "config.toml")}}
        ]}}
        stdout = script.get("stdout", line(answer))
    elif kind == "-p":
        stdout = script.get("stdout", line(CLAUDE_EVENT) if script.get("reading", True) else "")
    else:
        stdout = script.get("stdout", "")
    sys.stdout.buffer.write(raw(stdout))
    sys.stdout.buffer.flush()
    sys.stderr.buffer.write(raw(script.get("stderr", "")))
    sys.stderr.buffer.flush()
    if kind == "app-server" and not script.get("exit"):
        if script.get("wait_for_eof", "stdout" not in script):
            sys.stdin.read()
    if "self_signal" in script:
        os.kill(os.getpid(), script["self_signal"])
    return script.get("exit", 0)


def scripted_result(spec, review):
    if error := spec.get("error"):
        raise {"interrupt": KeyboardInterrupt(), "permission": PermissionError("scripted denial"),
               "value": ValueError("scripted bad value")}[error]
    return review.RunResult(spec.get("exit", 0), spec.get("timed_out", False),
                            raw(spec.get("stdout", "")), raw(spec.get("stderr", "")), 1, 1)


def scenes(specs):
    """Run the Python side of each scene."""
    from controller import review, usage_probe
    from controller.errors import ControllerError

    def scene(spec):
        calls = []

        def run(command, *, cwd, env, timeout, stdin_text=None, hold_open_until=None):
            calls.append(dict(argv=command, cwd=str(cwd), env=dict(sorted(env.items())),
                              timeout_ms=round(timeout * 1000), stdin=stdin_text, hold=hold_open_until is not None))
            if command[1] in spec.get("script", {}):
                return scripted_result(spec["script"][command[1]], review)
            return review.run_bounded(command, cwd=cwd, env=env, timeout=timeout, stdin_text=stdin_text,
                                      hold_open_until=hold_open_until)

        place = Path(spec["place"])
        root = place / "runtime"
        timeout = spec.get("timeout_ms", 120000) / 1000
        ids = itertools.count(1)
        try:
            if "composed" in spec:
                answer = usage_probe.check_probe_composed(spec["composed"], codex_home=Path("/private"))
            elif spec.get("sweep"):
                answer = usage_probe.sweep_stale(root, now=spec["now"])
            elif spec.get("compose_only"):
                layout = review.JobLayout(root, "codex-000000000001", area=usage_probe.AREA)
                answer = usage_probe.compose_config(usage_probe.codex_compose_argv(Path("codex")), layout, {},
                                                    timeout=timeout, run=run)
            else:
                with patch.object(usage_probe.uuid, "uuid4", lambda: UUID(hex=f"{next(ids):012x}" + "0" * 20)):
                    answer = usage_probe.refresh(spec["providers"], runtime_root=root,
                                                 codex_home=place / "operator-codex", claude_home=place / "operator-claude",
                                                 codex_system_dir=place / "system", claude_system_dir=place / "system",
                                                 codex_binary=spec["codex_binary"], claude_binary=spec["claude_binary"],
                                                 timeout=timeout, now=spec["now"], run=run)
                answer = {provider: dataclasses.asdict(result) for provider, result in answer.items()}
        except ControllerError as exc:
            result = {"refused": {"class": type(exc).__name__, "code": exc.code,
                                  "message": exc.message, "evidence": exc.evidence}}
        except (Exception, KeyboardInterrupt) as exc:
            result = {"raised": f"{type(exc).__name__}: {exc}"}
        else:
            result = {"ok": answer}
        return {"result": result, "calls": calls}

    return [scene(spec) for spec in specs]


def setup(place, spec):
    for name in ("bin", "runtime", "operator-codex", "operator-claude", "system"):
        (place / name).mkdir(parents=True, exist_ok=True)
    place_entries(place, {"operator-codex/auth.json": '{"token":"original"}',
                          "operator-claude/.credentials.json": '{"token":"original"}',
                          "operator-codex/AGENTS.md": "operator guidance",
                          "operator-claude/settings.json": '{"hooks":{"operator":true}}'})
    if spec.get("old_rollout"):
        place_entries(place / "operator-codex", {ROLLOUT: line(CODEX_EVENT)})
    (place / "program.json").write_text(json.dumps(spec.get("fake", {})))
    (place / "bin/python3").symlink_to(sys.executable)
    for provider in ("codex", "claude"):
        binary = place / "bin" / provider
        if spec.get(provider + "_broken"):
            binary.write_text("#!/nonexistent/interpreter\n")
        else:
            binary.write_text("#!/usr/bin/env python3\nimport runpy\n"
                              f"raise SystemExit(runpy.run_path({str(Path(__file__).resolve())!r})['fake']())\n")
        binary.chmod(0o755)
    place_entries(place, spec.get("setup", {}))
    for name, entry in spec.get("setup", {}).items():
        if isinstance(entry, dict) and "mtime" in entry:
            os.utime(place / name, (entry["mtime"], entry["mtime"]), follow_symlinks=False)
    area = place / "runtime/usage-probe"
    if area.is_dir():
        for job in area.iterdir():
            spec_entry = spec.get("setup", {}).get(job.relative_to(place).as_posix(), {})
            if not isinstance(spec_entry, dict) or "mtime" not in spec_entry:
                stamp = spec.get("now", 1700000000)
                os.utime(job, (stamp, stamp), follow_symlinks=False)


def snapshot(place):
    tree = {}
    for name in ("runtime", "operator-codex", "operator-claude", "system"):
        for path in sorted((place / name).rglob("*")):
            key = path.relative_to(place).as_posix()
            mode = path.lstat().st_mode
            entry = {"mode": oct(stat.S_IMODE(mode))}
            if stat.S_ISLNK(mode):
                entry["link"] = os.readlink(path)
            elif stat.S_ISREG(mode):
                data = path.read_text()
                if key == "runtime/usage.json":
                    # Preserve the record's formatting and order while hiding Claude's stream clock.
                    record = json.loads(data)
                    readings = record["readings"].get("claude", {}).values()
                    for stamp in {reading["observed_at"] for reading in readings}:
                        assert isinstance(stamp, float) and math.isfinite(stamp)
                        data, replaced = re.subn(r'("observed_at": )' + re.escape(repr(stamp))
                                                 + r'(?=,\n *"percent":[^\n]*\n *"provider": "claude")',
                                                 r'\1"<stream-time>"', data)
                        assert replaced
                entry["text"] = data
            tree[key] = entry
    return tree


def hide_stream_time(row):
    ok = row["result"].get("ok")
    if isinstance(ok, dict) and isinstance(ok.get("claude"), dict) and "readings" in ok["claude"]:
        for reading in ok["claude"]["readings"]:
            stamp = float(reading["observed_at"]["__float__"])
            assert math.isfinite(stamp)
            reading["observed_at"] = "<stream-time>"


def drive(specs, command):
    os.umask(0o022)
    base = Path.cwd() / "scenes"
    base.mkdir()
    before = {}
    try:
        for spec in specs:
            place = base / spec["id"]
            setup(place, spec)
            before[place] = snapshot(place)
            spec.update(place=str(place), providers=spec.get("providers", ["codex", "claude"]),
                        now=spec.get("now", 1700000000))
            for provider in ("codex", "claude"):
                name = spec.get(provider + "_binary", provider)
                spec[provider + "_binary"] = str(place / "bin" / name)
        ownership = f"parity-probe-{os.getpid()}"
        env = {"PATH": "/usr/bin:/bin", "HOME": str(base / "isolated-home"), "LC_ALL": "C.UTF-8",
               "TZ": "UTC", "PYTHONDONTWRITEBYTECODE": "1", "CODEX_HOME": str(base / "ignored-codex"),
               "CLAUDE_CONFIG_DIR": str(base / "ignored-claude"), "PROBE_SECRET": "ignored",
               "WORKFLOW_CONTROLLER_OWNERSHIP": ownership}
        request = {"op": "usage_probe.scenes", "args": [specs]}
        proc = subprocess.run(command, input=json.dumps(request).encode(), capture_output=True, env=env)
        sys.stderr.buffer.write(proc.stderr)
        tag, _, payload = proc.stdout.partition(b"\n")
        if proc.returncode or tag != b"#json":
            sys.stdout.buffer.write(proc.stdout)
            return proc.returncode or 2
        for spec, row in zip(specs, json.loads(payload), strict=True):
            hide_stream_time(row)
            place = Path(spec["place"])
            after = snapshot(place)
            launched = place / "launched.jsonl"
            row["launched"] = [json.loads(entry) for entry in launched.read_text().splitlines()] if launched.exists() else []
            row["changed"] = {name: entry for name, entry in after.items() if before[place].get(name) != entry}
            row["removed"] = sorted(before[place].keys() - after.keys())
            for call in row["calls"]:
                for key in ("XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"):
                    if key in call["env"]:
                        # The corpus guard treats a literal /home/ as a host path.
                        call["env"][key] = call["env"][key].replace("/home/", "/<private-home>/")
            output = line({"scene": spec["id"], **row}).replace(str(Path.cwd()) + "/", "")
            sys.stdout.write(output.replace(ownership + ":", "inherited:"))
        return 0
    finally:
        shutil.rmtree(base)


if __name__ == "__main__":
    filename, delimiter, *command = sys.argv[1:]
    if delimiter != "--" or not command:
        sys.exit("usage: usage_probe_wrappers.py SCENES -- COMMAND [ARG ...]")
    import scene_setup

    scene_setup.run(lambda: drive(json.loads(Path(filename).read_text()), command))
