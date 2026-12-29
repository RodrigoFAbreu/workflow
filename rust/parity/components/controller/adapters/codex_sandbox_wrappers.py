#!/usr/bin/env python3
r"""The cases of the sandbox of the Codex tester (`c18a-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `codex_sandbox.run` does. An
   outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is a function of the module, or
       "constants"
       "sh"              runs a script with /bin/sh in the scene; its output is the answer
       "layout"          the places of a job
       "readable_roots", "build"
                         take an object with their arguments. "python" and "prefixes" are those of the interpreter of
                         the stand-ins. The port makes no package of the Controller readable: unless a case names
                         one, "package_dir" is a folder that is listed anyway
       "check_argv", "check_compose_argv"
                         the command line for one launch, after the EDITS of `review_wrappers.py`, checked against
                         another launch
       "check_launch", "check_composed"
                         start the program that they are given. Its environment is that of a tester, less the
                         ownership tag: no case makes a side look for a tag in `/proc`
       "judge"           the unknown probes are given in order: the reference has none
   A LAYOUT is [RUNTIME ROOT, JOB ID], a LAUNCH an object with "model" and "effort", both optional. A path is a text
   or {"hex": BYTES}. In an answer, a byte of a path that is not UTF-8 shows as the text `\udcXX`.

2. `codex_sandbox_wrappers.py SCENE -- COMMAND [ARG ...]` makes the files of SCENE in an empty directory, runs COMMAND
   (one side) there once with all calls, and prints each call, cut to 300 characters, and its outcome.

SCENE is {"files": [ACTION, ...], "env": {NAME: VALUE or null}, "umask": "022", "calls": [CALL, ...]} with the texts and
actions of `functional_wrappers.py`. In a text, `$root` is the scene's directory, in the output <ROOT>. Anywhere in SCENE,
    {"composed": {"base": FOLDER, "roots": [PATH, ...], "model": M, "effort": E, "edits": [EDIT, ...]}}
is what Codex composes for the tester with that folder, or with "role": "worker" for the worker, after each EDIT,
[[KEY, ...], VALUE] or, to remove it, [[KEY, ...]].
"""
import contextlib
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
import review_wrappers as reviews

CONSTANTS = ("PROFILE", "SYSTEM_READ_DIRS", "LISTING_TIMEOUT", "BANNED_FLAGS", "PROBE_EXPECTED", "PROBE_INFORMATIONAL")


# ------------------------------------------------------------------ the wrapper

def path(value):
    return Path(scenes.path(value))


def paths(values):
    return [path(item) for item in values]


def optional(value):
    return None if value is None else path(value)


def constants(cs):
    out = {name: getattr(cs, name) for name in CONSTANTS}
    out["BANNED_FLAGS"] = sorted(out["BANNED_FLAGS"])
    out["LISTING_TIMEOUT"] = int(out["LISTING_TIMEOUT"])
    out["PROBE_INFORMATIONAL"] = {name: sorted(either) for name, either in cs.PROBE_INFORMATIONAL.items()}
    out["KNOWN_LIMITS"] = [vars(limit) for limit in cs.KNOWN_LIMITS]
    return out


def layout_class(cs):
    """The layout of the module: that of the tester, or that of the worker, whose cases use the calls here too."""
    return cs.WorkerLayout if hasattr(cs, "WorkerLayout") else cs.TesterLayout


def readable_roots(cs, given):
    layout = layout_class(cs)(*job(given))
    python = path(given["python"])
    prefix, base_prefix = paths(given["prefixes"]) or [python.resolve().parent] * 2
    return cs.readable_roots(
        layout, path(given["binary"]), extra=paths(given.get("extra", [])), python=python, prefix=prefix,
        base_prefix=base_prefix, package_dir=optional(given.get("package_dir")) or layout.bin,
        system_dirs=given["system_dirs"], operator_home=optional(given.get("operator_home")))


@contextlib.contextmanager
def interpreter(cs, given):
    """Python with the interpreter of the stand-ins and the folders of the system that `given` names."""
    prefix, base_prefix = given["prefixes"]
    with mock.patch.multiple(sys, executable=scenes.path(given["python"]), prefix=prefix, base_prefix=base_prefix), \
            mock.patch.dict(cs.readable_roots.__kwdefaults__, system_dirs=given["system_dirs"]):
        yield


def options(given):
    """The arguments of `build` that `given` describes."""
    prompt = {"prompt": given["prompt"]} if "prompt" in given else {}
    return dict(
        runtime_root=path(given["root"]), job_id=given["job"], operator_home=path(given["operator"]),
        binary=path(given["binary"]), ownership_tag=given["tag"], system_dir=path(given["system_dir"]),
        package_parent=path(given["package_parent"]), extra_readable=paths(given.get("extra", [])),
        inherited=given["inherited"], real_home=optional(given.get("real_home")), **given["launch"], **prompt)


def bridge_options(given):
    """Those of `build_bridge`, which tags the processes of a test with its job."""
    return {name: value for name, value in options(given).items() if name != "ownership_tag"}


def build(cs, given):
    with interpreter(cs, given):
        built = cs.build(**options(given))
    return {"base": built.layout.base, "config": built.config_text.split("\n"), "roots": built.roots, "argv": built.argv,
            "environment": sorted(built.environment.items()), "digest": built.credential_digest, "model": built.model,
            "effort": built.effort, "binary": built.binary}


def job(value):
    return path(value["root"]), value["job"]


def tester_environment(cs, review, layout, binary):
    env = cs.child_environment(layout, binary, "", {})
    del env[review.OWNERSHIP_VAR]
    return env


def targets(cs, given):
    texts = ("canary_env", "tcp_port", "tracked")
    return cs.ProbeTargets(**{key: value if key in texts else path(value) for key, value in given.items()})


def call(name, args, cs=None):
    from controller import codex_sandbox, review

    cs = cs or codex_sandbox

    if name == "sh":
        return scenes.shell(*args)
    if name == "constants":
        return constants(cs)
    if name == "string":
        return cs._string(scenes.path(args[0]))
    if name == "quote":
        return cs._quote(path(args[0]))
    if name == "forms":
        return sorted(map(str, cs._forms(path(args[0]))))
    if name == "contains":
        return cs._contains(*paths(args))
    if name in ("package_root", "codex_install_roots"):
        return getattr(cs, name)(path(args[0]))
    if name == "readable_roots":
        return readable_roots(cs, args[0])
    if name == "build":
        return build(cs, args[0])
    if name == "probe_command":
        return cs.probe_command(targets(cs, args[0]), marker=args[1])
    if name == "probe_prompt":
        return cs.probe_prompt(scenes.path(args[0]))
    if name == "judge":
        found = cs.judge(shared.raw(args[0]).decode("utf-8", "replace"))
        known = [item for item in found if not item.endswith(": not a known probe")]
        return known + sorted(set(found) - set(known))
    if name == "set_leaves":
        return sorted(cs._set_leaves(*args).items())
    if name == "origin_of":
        return cs._origin_of(*args)

    layout, *args = args
    layout = layout_class(cs)(path(layout[0]), scenes.path(layout[1]))
    if name == "layout":
        places = ("base", "clone", "home", "codex_home", "verdict", "bin", "scratch", "scratch_tmp", "fake_logs")
        return {**{place: getattr(layout, place) for place in places}, "rel": layout.rel("a", "b")}
    if name == "check_roots":
        return cs.check_roots(layout, paths(args[0]), optional(args[1]))
    if name in ("profile_toml", "config_toml"):
        return getattr(cs, name)(layout, paths(args[0]))
    if name == "check_home":
        return cs.check_home(layout, args[0])
    if name == "child_environment":
        return sorted(cs.child_environment(layout, path(args[0]), args[1], args[2]).items())
    if name == "command_environment":
        return list(cs.command_environment(layout).items())
    if name == "shell_policy_overrides":
        return cs.shell_policy_overrides(layout)
    if name == "required_overrides":
        return cs.required_overrides(layout, **args[0])
    if name in ("argv", "compose_argv"):
        prompt = {} if args[2:] == [] else {"prompt": scenes.path(args[2])}
        return getattr(cs, name)(layout, binary=path(args[0]), **args[1], **prompt)
    if name in ("check_argv", "check_compose_argv"):
        launch, edits, wanted = args
        command = getattr(cs, name.removeprefix("check_"))(layout, binary=Path("/x/codex"), **launch)
        return getattr(cs, name)(reviews.edited(command, edits), layout, **wanted)
    if name == "sandbox_probe_argv":
        return cs.sandbox_probe_argv(layout, binary=path(args[0]), command=scenes.path(args[1]))
    if name == "effective_policy":
        return list(cs.effective_policy(layout, paths(args[0]), **args[1]).items())
    if name == "check_effective":
        return cs.check_effective(args[2], layout, paths(args[0]), **args[1])
    if name == "check_launch":
        text, binary, system_dir, timeout = args
        env = tester_environment(cs, review, layout, path(binary))
        return cs.check_launch(layout, text, path(binary), env, system_dir=path(system_dir), timeout=timeout)
    if name == "check_composed":
        text, roots, binary, launch, timeout = args
        env = tester_environment(cs, review, layout, path(binary))
        return cs.check_composed(layout, text, paths(roots), path(binary), env, timeout=timeout, **launch)
    raise SystemExit(f"no call {name}")


def run(requests):
    out = []
    for name, *args in requests:
        try:
            answer = {"ok": call(name, args)}
        except Exception as exc:
            answer = runs.failure(exc)
        out.append(scenes.clean(answer))
    return out


# -------------------------------------------------------------------- the scene

def composed(given):
    """What Codex answers to `config/read`: the values, the origin of each one that is set, and the layers."""
    base, role = given["base"], given.get("role", "tester")
    commands = {"PATH": f"{base}/bin:/usr/local/bin:/usr/bin:/bin", "HOME": f"{base}/home", "TMPDIR": f"{base}/scratch/tmp",
                "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8", "WORKFLOW_CONTROLLER_OWNERSHIP": os.path.basename(base)}
    files = {":minimal": "read", **dict.fromkeys(given.get("roots", []), "read"), f"{base}/tree": "read",
             f"{base}/scratch": "write", "glob_scan_max_depth": None}
    if role == "worker":
        commands.update(GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0")
        files.update({f"{base}/tree": "write", f"{base}/tree/.git": "write", f"{base}/tree/.git/hooks": "read",
                      f"{base}/tree/.git/config": "read"})
    config = {
        "model_provider": "openai", "approval_policy": "never", "web_search": "disabled", "notify": [], "mcp_servers": {},
        "hooks": None, "project_root_markers": [".git"], "model": given.get("model", "gpt-6.1-sol"),
        "model_reasoning_effort": given.get("effort", "high"), "service_tier": "default",
        "projects": {f"{base}/tree": {"trust_level": "untrusted"}}, "default_permissions": role,
        "shell_environment_policy": {"inherit": "none", "set": commands, "exclude": None, "filters": None},
        "permissions": {role: {"filesystem": files, "network": {"enabled": False, "mode": None, "domains": None},
                               "description": None, "extends": None}},
        "sandbox_mode": None, "sandbox_workspace_write": None, "skills": {"bundled": {"enabled": False}},
        "features": {"hooks": False, "apps": False, "memories": True}, "chatgpt_base_url": "https://example.invalid/"}
    flags = {"name": {"type": "sessionFlags"}, "version": "sha256:0"}
    user = {"type": "user", "file": f"{base}/codex-home/config.toml", "profile": None}
    origins = {}

    def walk(value, name):
        items = value.items() if isinstance(value, dict) else enumerate(value) if isinstance(value, list) else ()
        for key, item in items:
            walk(item, f"{name}.{key}" if name else str(key))
        if value is not None and not isinstance(value, (dict, list)) and name != "chatgpt_base_url":
            origins[name] = user if name.startswith("permissions.") else flags

    walk(config, "")
    layers = [{"name": {"type": "sessionFlags"}, "config": {"notify": []}, "disabledReason": None},
              {"name": user, "config": {"default_permissions": role}, "disabledReason": None},
              {"name": {"type": "system", "file": "/etc/codex/config.toml"}, "config": None, "disabledReason": None}]
    answer = {"config": config, "origins": origins, "layers": layers}
    for (*keys, last), *value in given.get("edits", []):
        node = answer
        for key in keys:
            if isinstance(node, dict) and node.get(key) is None:
                node[key] = {}
            node = node[key]
        if not value:
            del node[last]
        elif isinstance(node, list) and last == len(node):
            node.append(value[0])
        else:
            node[last] = value[0]
    return answer


def expanded(value):
    if isinstance(value, list):
        return [expanded(item) for item in value]
    if isinstance(value, dict):
        if set(value) == {"composed"}:
            return composed(value["composed"])
        return {key: expanded(item) for key, item in value.items()}
    return value


def main(argv, settled=lambda answer: answer):
    """`settled` gives an answer without what differs from machine to machine."""
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    os.umask(int(spec.get("umask", "022"), 8))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    root.mkdir()
    # Made after the texts are, so that a repeated text can hold it.
    spec = json.loads(json.dumps(shared.made(spec)).replace("$root", str(root)))
    for action in expanded(spec.get("files", [])):
        shared.act(root, action)
    env = {**os.environ, **spec.get("env", {})}
    env = {key: value for key, value in env.items() if value is not None}
    request = {"op": spec.get("op", "codex_sandbox.run"), "args": [expanded(spec["calls"])], "kwargs": {}}
    done = subprocess.run(argv[2:], input=json.dumps(request).encode("utf-8"), cwd=root, env=env, capture_output=True,
                          timeout=100)
    # So that the harness can remove what a case made unreadable.
    subprocess.run(["/bin/chmod", "-R", "u+rwX", str(root)], check=True)
    tag, _, payload = done.stdout.partition(b"\n")
    if done.returncode or done.stderr or tag != b"#json":
        sys.stderr.write((done.stdout + done.stderr).decode("utf-8", "replace") + f"the side exited {done.returncode}\n")
        return 3
    for request, answer in zip(spec["calls"], json.loads(payload), strict=True):
        [(kind, value)] = settled(answer).items()
        if request[0] == "build" and kind == "ok":
            lines = [{key: item} for key, item in value.items()]
        else:
            lines = value.split("\n") if isinstance(value, str) else [value]
        request = shared.shortened(json.dumps(request)).replace(str(root), "<ROOT>")
        text = shared.shortened("\n".join(f"{kind} {json.dumps(item)}" for item in lines))
        text = re.sub(r"\.[0-9a-f]{16}\.tmp\b", ".<RANDOM>.tmp", text.replace(str(root), "<ROOT>"))
        # The position of a character in the launcher text depends on the length of the temporary folder.
        text = re.sub(r"in position \d+: surrogates", "in position N: surrogates", text)
        print(f"== {request[:300].rstrip()}\n{text}")
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
