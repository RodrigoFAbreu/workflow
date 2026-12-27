#!/usr/bin/env python3
"""The cases of `settings` and `review_mode` (`c14-*`): the calls, and the driver they run in.

1. `calls([[NAME, ARG, ...], ...])` makes each call in the working directory and lists the
   outcomes, as the Rust op `settings.calls` does. NAME is "settings.<name>", "review.<name>" or
   "scene.<name>" (files made and looked at). An outcome is {"ok": VALUE}, {"refused": {...}} or
   {"raised": "Class: text"}.

2. `settings_wrappers.py CALLS -- COMMAND [ARG ...]` runs COMMAND (one side) in an empty scene
   directory and prints each call, its outcome and the side's standard error. CALLS is
   {"calls": [CALL, ...], "umask": "022"}; the umask (022 unless given) is that of the side, so that a written
   file's mode does not depend on the caller's; with "digest": true (the random files) each outcome that is no refusal is
   shown as its digest.
"""
import dataclasses
import hashlib
import json
import os
import secrets
import stat
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

TOKEN = "0123456789abcdef"


# ------------------------------------------------------------------ the wrapper

def config(value):
    if value is None:
        return None
    return {"path": value.path, "default": dict(value.default),
            "roles": {key: dict(item) for key, item in value.roles.items()},
            "chains": {key: [dict(entry) for entry in item] for key, item in value.chains.items()}}


def file(loaded):
    return {"path": str(loaded.path), "exists": loaded.exists, "sha256": loaded.sha256,
            "values": dict(loaded.values), "routing_config": config(loaded.routing_config),
            "unknown": list(loaded.unknown), "table_generation": loaded.table_generation}


def effective(value):
    return {"path": str(value.path), "sha256": value.sha256, "values": dict(value.values),
            "sources": dict(value.sources), "routing_config": config(value.routing_config)}


def resolved(args):
    from controller import routing, settings

    loaded = settings.load(Path(args[0]))
    text = args[2] if len(args) > 2 else None
    cli_routing = None if text is None else routing.parse_routing_config(text, path="cli.json")
    return settings.resolve(loaded, cli=args[1], cli_routing=cli_routing)


def process_values():
    from controller import forge, gitrepo, release_txn, workflow_contract

    return {"timeouts.git_seconds": gitrepo.timeout_seconds(),
            "timeouts.release_command_seconds": release_txn.command_timeout_seconds(),
            "timeouts.workflow_query_seconds": workflow_contract.query_timeout_seconds(),
            "forge.pr_list_limit": forge.pr_list_limit()}


def settings_call(name, args):
    from controller import settings

    if name == "table":
        return {"rows": [[row.key, row.type, row.default, row.minimum, row.maximum, row.cli_flag, row.generation,
                          list(row.choices)] for row in settings.TABLE],
                "table_generation": settings.TABLE_GENERATION, "schema_version": settings.SCHEMA_VERSION,
                "env": settings.ENV_SETTINGS, "relative_path": str(settings.RELATIVE_PATH),
                "review_modes": list(settings.REVIEW_MODES),
                "process_defaults": [key for key, _module, _attribute in settings.PROCESS_DEFAULTS]}
    if name in ("load", "fill", "empty"):
        return file(getattr(settings, name)(Path(args[0])))
    if name == "clean":
        loaded, removed = settings.clean(Path(args[0]))
        return [file(loaded), removed]
    if name == "resolve":
        return effective(resolved(args))
    if name == "resolve_path":
        cli, env, home = args
        return str(settings.resolve_path(cli, env=env, home=None if home is None else Path(home)))
    if name == "apply":
        settings.apply_process_defaults(resolved(args))
        return process_values()
    if name == "process_defaults":
        with settings.process_defaults(args[0]):
            inside = process_values()
        return {"inside": inside, "after": process_values()}
    raise SystemExit(f"unknown call settings.{name}")


def signal(value):
    if value is None:
        return None
    return {"status": value.status, "lowered": list(value.lowered), "label_clause": value.label_clause,
            "other": value.other, "holds_plan": value.holds("plan"),
            "holds_implementation": value.holds("implementation"), "key_plan": list(value.key("plan")),
            "key_implementation": list(value.key("implementation"))}


def options(spec):
    from controller import routing

    text = spec.get("config")
    return routing.RoutingOptions(
        cli_role_harnesses=spec.get("harnesses", {}), cli_role_models=spec.get("models", {}),
        cli_role_efforts=spec.get("efforts", {}),
        config=None if text is None else routing.parse_routing_config(text, path="cli.json"))


def review_call(name, args):
    from controller import review_mode as review

    def reviewer(harness):
        return None if harness is None else {"harness": harness}

    def families(value):
        return None if value is None else frozenset(value)

    if name == "constants":
        return {"modes": [review.MODE_AUTO, review.MODE_CROSS_MODEL, review.MODE_SINGLE_PROVIDER,
                          review.MODE_MANUAL],
                "unavailable": review.REVIEW_MODE_UNAVAILABLE, "claude_family": review.CLAUDE_FAMILY,
                "same_provider": review.SAME_PROVIDER_HARNESS, "check_id": review.CHECK_ID}
    if name == "harness_family":
        return review.harness_family(args[0])
    if name == "read_signal":
        return signal(review.read_signal(*args))
    if name == "signal_of_checks":
        return signal(review.signal_of_checks(
            [SimpleNamespace(id=a, status=b, detail=c) for a, b, c in args[0]]))
    if name == "worker_families":
        return sorted(review.worker_families(options(args[0])))
    if name == "distinct_harness":
        return review.distinct_harness(reviewer(args[0]), families(args[1]))
    if name == "needs_signal":
        return review.needs_signal(args[0], reviewer(args[1]), families(args[2]))
    if name == "choose":
        mode, harness, stage, pair, workers = args
        choice = review.choose(mode, reviewer(harness), stage, None if pair is None else review.read_signal(*pair),
                               families(workers))
        return {**{key: getattr(choice, key) for key in ("kind", "harness", "lowered", "reason")},
                "signal": signal(choice.signal)}
    if name == "mixed_lane_reason":
        return review.mixed_lane_reason(options(args[0]), reviewer(args[1]), args[2])
    if name in ("remedies", "distinct_refusal_message"):
        return getattr(review, name)(*args)
    raise SystemExit(f"unknown call review.{name}")


def walk(directory, seen, out):
    for name in sorted(os.listdir(directory), key=os.fsencode):
        path = os.path.join(directory, name)
        info = os.lstat(path)
        shown = path[2:]
        if stat.S_ISLNK(info.st_mode):
            out[shown] = {"link": os.readlink(path)}
        elif stat.S_ISDIR(info.st_mode):
            out[shown] = {"dir": "%o" % (info.st_mode & 0o7755)}
            walk(path, seen, out)
        else:
            identity = (info.st_ino, info.st_mtime_ns)
            kept = seen.get(shown) == identity
            seen[shown] = identity
            try:
                content = Path(path).read_bytes().decode("utf-8", "replace")
            except OSError:
                content = None
            out[shown] = {"mode": "%o" % (info.st_mode & 0o7777), "kept": kept, "content": content}


def scene_call(name, args, seen):
    if name == "snapshot":
        out = {}
        walk(".", seen, out)
        out.pop("calls.json", None)
        return out
    path = Path(args[0])
    if name == "write":
        content = args[1]
        content = content.encode("utf-8") if isinstance(content, str) else bytes.fromhex(content["hex"])
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
        # A time of its own for each write, so that "kept" does not depend on the clock's grain.
        seen["writes"] = seen.get("writes", 0) + 1
        os.utime(path, (seen["writes"], seen["writes"]))
        if len(args) > 2:
            os.chmod(path, int(args[2], 8))
    elif name == "mkdir":
        path.mkdir(parents=True, exist_ok=True)
    elif name == "chmod":
        os.chmod(path, int(args[1], 8))
    elif name == "symlink":
        os.symlink(args[1], path)
    elif name == "remove":
        path.unlink()
    else:
        raise SystemExit(f"unknown call scene.{name}")
    return None


def calls(requests):
    from controller import errors

    secrets.token_hex = lambda size: TOKEN
    seen, answers = {}, []
    for name, *args in requests:
        module, name = name.split(".")
        try:
            call = {"settings": settings_call, "review": review_call}.get(module)
            answers.append({"ok": scene_call(name, args, seen) if call is None else call(name, args)})
        except errors.ControllerError as exc:
            answers.append({"refused": {"class": type(exc).__name__, "code": exc.code, "message": exc.message,
                                        "evidence": exc.evidence}})
        except (ValueError, KeyError, TypeError, OSError, RuntimeError) as exc:
            answers.append({"raised": f"{type(exc).__name__}: {exc}"})
    return answers


# ------------------------------------------------------------------- the driver

def digest(answer):
    if "ok" not in answer or answer["ok"] is None:
        return answer
    return {"sha256": hashlib.sha256(json.dumps(answer["ok"], ensure_ascii=False).encode("utf-8",
                                                                                        "surrogatepass")).hexdigest()}


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    os.umask(int(spec.get("umask", "022"), 8))
    base = Path(os.environ["HOME"]).resolve()
    root = base / "scene"
    root.mkdir(parents=True)
    requests = spec["calls"]
    request = {"op": "settings.calls", "args": [requests]}
    done = subprocess.run(argv[2:], input=json.dumps(request).encode("utf-8"), cwd=root, capture_output=True,
                          timeout=110)
    tag, _, payload = done.stdout.partition(b"\n")
    if done.returncode or tag != b"#json":
        raise SystemExit(f"the side exited {done.returncode}: {(done.stdout + done.stderr).decode('utf-8', 'replace')}")
    out = []
    # Read from the text, so that the order of the keys and each number stay as the side wrote them.
    for number, (call, answer) in enumerate(zip(requests, json.loads(payload), strict=True)):
        if spec.get("digest"):
            out.append(f"{number} {call[0]} {json.dumps(digest(answer), ensure_ascii=False)}")
        else:
            out += [f"== {json.dumps(call, ensure_ascii=False)}", f"   {json.dumps(answer, ensure_ascii=False)}"]
    out += ["== standard error", done.stderr.decode("utf-8", "replace")]
    text = "\n".join(out).replace(str(root), "<ROOT>").replace(str(base), "<HOME>")
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
