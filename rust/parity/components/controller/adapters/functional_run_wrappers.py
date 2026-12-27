#!/usr/bin/env python3
r"""The cases of what `functional_review` prepares and checks around a tester's run (`c16b-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `functional.run`
   does. An outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is a function of
   the module, or
       "constants"
       "sh"          runs a script with /bin/sh in the scene; its output is the answer
       "is_native"   `_is_native_executable` with a list of verified digests and one of recorded digests
       "capture_candidate", "keep_git_dir"
                     keep what they find under their first argument; other calls name it
       "build_sandbox"
                     keeps the sandbox of a candidate, and shows its parts. `sandbox` shows them again
       "make_short_tmp"
                     takes the folders to try, or null for those of the environment
       "gate_text"   takes the facts as an object
       "git_environment", "git_dir_state"
                     `_git_environment`, `_git_dir_state`
       and the calls of `host_wrappers.py` and `build_wrappers.py`
   A path is a text or {"hex": BYTES}. In an answer, a byte of a path that is not UTF-8 shows as the text
   `\udcXX`: the port's texts have no lone surrogate. `sys.executable` is `python3`, which the port looks up on PATH.

2. `functional_run_wrappers.py SCENE -- COMMAND [ARG ...]` makes the files of SCENE in an empty directory, runs
   COMMAND (one side) there once with all calls, and prints each call and its outcome.

SCENE is {"files": [ACTION, ...], "env": {NAME: VALUE or null}, "umask": "022", "calls": [CALL, ...]}. Its texts and actions
are those of `functional_wrappers.py`, and
    {"fake": NAME, "exit": STATUS, "err": TEXT}
        a program in `bin` that adds its arguments, its directory, its input and its PATH and MARK to `log`
In a text, `$root` is the scene's directory. In the output it is <ROOT>, and the `home` of a sandbox is <HOME>.
"""
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from unittest import mock

import build_wrappers
import functional_wrappers as shared
import host_wrappers

CONSTANTS = ("TESTER_TOOLS", "REQUIRED_PROGRAMS", "UNAVAILABLE_MARKER", "JOB_HOME_PRIVATE", "VERIFIED_NATIVE_BUILDS",
             "MAX_TESTER_MESSAGE", "PROBE_EXPECTED", "SYSTEM_PATH", "UNAVAILABLE_NO_BINARY", "UNAVAILABLE_ROLE_REFUSED",
             "UNAVAILABLE_ENFORCEMENT", "UNAVAILABLE_CLONE_MISMATCH", "CHECKLIST_PATH", "MAX_DIFFERENCES",
             "FAKE_PROGRAMS", "SOCKET_NAME_LENGTH", "SOCKET_PATH_LIMIT", "TMP_PREFIX", "TMP_RECORD", "SANDBOX_AREA",
             "JOB_COMMAND", "OUTCOME_UNAVAILABLE", "OUTCOME_BREACH", "OUTCOME_UNBOUND", "OUTCOME_INVALID",
             "OUTCOME_REFUSED", "OUTCOME_LIMIT", "OUTCOME_TIMEOUT", "OUTCOME_ERROR", "OUTCOME_INTERRUPTED",
             "OUTCOME_STALE", "SETTING_AUTOMATED", "SETTING_HOST_RERUN", "MANUAL_REMEDY", "NO_BLOCK_REASON",
             "NO_SETUP_REASON")
SHELL_ENVIRONMENT = {
    "PATH": "/usr/bin:/bin", "LC_ALL": "C", "HOME": "/nonexistent", "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@invalid",
    "GIT_AUTHOR_DATE": "1700000000 +0000", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@invalid",
    "GIT_COMMITTER_DATE": "1700000000 +0000",
    # After a commit, Git may tidy up in the background, and its lock file would show in the folder for a moment.
    "GIT_CONFIG_COUNT": "2", "GIT_CONFIG_KEY_0": "maintenance.auto", "GIT_CONFIG_VALUE_0": "false",
    "GIT_CONFIG_KEY_1": "gc.auto", "GIT_CONFIG_VALUE_1": "0"}
FAKE = """#!/bin/sh
{
  echo "- NAME"
  for one in "$@"; do echo "  [$one]"; done
  echo "  in $PWD, PATH=$PATH, MARK=$MARK, input:"
  while read -r one; do echo "  $one"; done
} >> "${0%/*}/../log"
echo 'TEXT' >&2
exit STATUS
"""


# ------------------------------------------------------------------ the wrapper

def path(value):
    return os.fsdecode(shared.raw(value))


def clean(value):
    """`value` as JSON has it, with what is not UTF-8 escaped."""
    if isinstance(value, dict):
        return {clean(key): clean(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [clean(item) for item in value]
    if isinstance(value, (str, Path)):
        return str(value).encode("utf-8", "backslashreplace").decode("utf-8")
    return value


def shell(script):
    done = subprocess.run(["/bin/sh", "-c", script], env=SHELL_ENVIRONMENT, capture_output=True)
    if done.returncode:
        raise SystemExit(f"the script failed: {done.stderr!r}")
    return done.stdout.decode("utf-8", "replace")


def by_bytes(items):
    """The items of a dict whose keys are paths, in the order that the port keeps them."""
    return sorted(items.items(), key=lambda item: os.fsencode(item[0]))


def roots_of(fr, roots):
    """Makes the module try these folders for the scratch folder; null is its own choice."""
    if roots is None:
        return mock.patch.object(fr, "short_tmp_roots", fr.short_tmp_roots)
    return mock.patch.object(fr, "short_tmp_roots", lambda: [Path(path(root)) for root in roots])


def parts(box):
    return {"base": box.base, "writable": box.writable, "writable_links": sorted(box.writable_links.items()),
            "refused": [[item.pattern, item.reason] for item in box.refused], "refs": sorted(box.refs.items()),
            "git_state": sorted({"HEAD", "config", "index"} & set(box.git_state)),
            "scratch_dirs": box.scratch_dirs, "read_denies": box.read_denies(), "claude_home": box.claude_home,
            "settings_path": box.settings_path, "settings": box.settings(),
            "environment": sorted(box.environment().items())}


def call_sandbox(fr, name, args, kept):
    """The calls about the sandbox and its parts; None: `name` is none of them."""
    if name == "build_sandbox":
        key, candidate, given = args
        with roots_of(fr, given.get("tmp_roots")):
            box = kept[key] = fr.build_sandbox(
                kept[candidate], runtime_root=Path(path(given["runtime_root"])), job_id=given["job_id"],
                work_item_id=given.get("work_item_id", "item-1"),
                operator_home=Path(path(given.get("operator_home", "/op/.claude"))),
                account_file=Path(path(given.get("account_file", "/op/.claude.json"))),
                python=path(given.get("python", "/usr/bin/python3")),
                package_parent=Path(path(given.get("package_parent", "/opt/pkg"))))
        return parts(box)
    if name == "sandbox":
        return parts(kept[args[0]])
    if name == "check_bound":
        return fr.check_bound(kept[args[0]])
    if name == "clone_candidate":
        return fr.clone_candidate(kept[args[0]], clone=Path(path(args[1])), origin=Path(path(args[2]))) or "cloned"
    if name in ("kept_sandboxes", "sweep_kept"):
        return getattr(fr, name)(Path(path(args[0])), args[1])
    if name == "remove_sandbox":
        return fr.remove_sandbox(Path(path(args[0])), path(args[1])) or "removed"
    if name == "remove_short_tmp":
        return fr.remove_short_tmp(Path(path(args[0]))) or "done"
    if name == "make_short_tmp":
        with roots_of(fr, args[2]):
            made = fr.make_short_tmp(Path(path(args[0])), args[1])
        return [made, oct(made.stat().st_mode)]
    if name == "short_tmp_roots":
        return fr.short_tmp_roots()
    if name == "longest_socket_path":
        return fr.longest_socket_path(Path(path(args[0])))
    if name == "launcher_script":
        return fr.launcher_script(args[0], python=path(args[1]), package_parent=Path(path(args[2])),
                                  log=Path(path(args[3]))).decode()
    if name == "write_launchers":
        return fr.write_launchers(Path(path(args[0])), path(args[1]), Path(path(args[2])), python=path(args[3]),
                                  package_parent=Path(path(args[4]))) or "written"
    if name == "read_fake_calls":
        return list(fr.read_fake_calls(Path(path(args[0]))).items())
    if name == "gate_text":
        return fr.gate_text(args[0], **args[1])
    return None


def call(name, args, kept):
    from controller import functional_review as fr

    for calls in (call_sandbox, lambda *given: host_wrappers.call(*given, shell, path),
                  lambda *given: build_wrappers.call(*given, shell, path, roots_of)):
        found = calls(fr, name, args, kept)
        if found is not None:
            return found
    if name == "git_environment":
        return sorted(fr._git_environment().items())
    if name == "capture_candidate":
        key, repo, head, branch = (*args, None)[:4]
        found = kept[key] = fr.capture_candidate(Path(path(repo)), head, branch=branch)
        return {"head": found.head, "branch": found.branch, "root_gitignore": found.root_gitignore,
                "checklist_blob": found.checklist_blob,
                "manifest": [[key, entry.mode, entry.size, entry.digest, entry.blob, entry.target]
                             for key, entry in by_bytes(found.manifest)]}
    if name == "read_text":
        return kept[args[0]].read_text(path(args[1]))
    if name == "candidate_flows":
        return [[flow.flow_id, flow.label, flow.text] for flow in fr.candidate_flows(kept[args[0]])]
    if name == "candidate_setup":
        return fr.candidate_setup(kept[args[0]])
    if name == "walk_differences":
        key, clone, git_dir, links = (*args, None)[:4]
        links = links and {key: Path(path(to)) for key, to in links.items()}
        return fr.walk_differences(Path(path(clone)), kept[key], Path(path(git_dir)), links)
    if name == "keep_git_dir":
        git_dir = Path(path(args[1]))
        kept[args[0]] = fr.refs_of(git_dir), fr._git_dir_state(git_dir)
        return None
    if name == "git_dir_state":
        return [[key, *entry] for key, entry in by_bytes(fr._git_dir_state(Path(path(args[0]))))]
    if name == "refs_of":
        return by_bytes(fr.refs_of(Path(path(args[0]))))
    if name == "git_dir_differences":
        return fr.git_dir_differences(kept[args[0]][1], fr._git_dir_state(Path(path(args[1]))))
    if name == "bound_differences":
        key, state, clone, check_dir, links = (*args, None)[:5]
        links = {key: Path(path(to)) for key, to in (links or {}).items()}
        return fr.bound_differences(Path(path(clone)), kept[key], Path(path(check_dir)), links, *kept[state])

    if name == "sh":
        return shell(*args)
    if name == "constants":
        return {key: getattr(fr, key) for key in CONSTANTS}
    if name == "assert_writes_not_below_denies":
        lists = zip(("allowWrite", "denyWrite", "denyRead"), args)
        return fr.assert_writes_not_below_denies({key: [path(item) for item in value] for key, value in lists})
    if name == "read_denies":
        return fr.read_denies(*(Path(path(item)) for item in args))
    if name == "tester_settings":
        given = args[0]
        return fr.tester_settings(
            **{key: Path(path(given[key])) for key in ("clone_dir", "output_dir", "writable_dir")},
            scratch_dirs=[Path(path(item)) for item in given["scratch_dirs"]], writable=given["writable"],
            deny_read=[path(item) for item in given["deny_read"]])
    if name == "make_writable_links":
        return fr.make_writable_links(Path(path(args[0])), Path(path(args[1])), args[2])
    if name == "exclude_writable_links":
        return fr.exclude_writable_links(Path(path(args[0])), path(args[1]), args[2])
    if name == "tester_flags":
        return fr.tester_flags(Path(path(args[0])))
    if name == "is_native":
        return fr._is_native_executable(path(args[0]), verified=dict(enumerate(args[1])), recorded=args[2])
    if name in ("identity_check", "static_probe"):
        claude, options = (*args, {})[:2]
        claude = None if claude is None else path(claude)
        if name == "static_probe":
            return fr.static_probe(claude=claude, **options)
        return fr.identity_check(claude, **options)
    if name == "launch_refusal":
        found = fr.launch_refusal(*args)
        return found and found.message
    if name == "probe_command":
        given = {key: Path(path(value)) if key.endswith(("_dir", "_home", "_path")) else value
                 for key, value in args[0].items()}
        return fr.probe_command(fr.ProbeTargets(**given), marker=args[1])
    return getattr(fr, name)(*args)


def run(requests):
    from controller.errors import ControllerError

    sys.executable = "python3"
    out, kept = [], {}
    for name, *args in requests:
        try:
            answer = {"ok": call(name, args, kept)}
        except ControllerError as exc:
            answer = {"refused": {"class": type(exc).__name__, "code": exc.code, "message": exc.message,
                                  "evidence": exc.evidence}}
        except (OSError, ValueError, LookupError, TypeError, AttributeError, RuntimeError, subprocess.SubprocessError) as exc:
            answer = {"raised": f"{type(exc).__name__}: {exc}"}
        except KeyboardInterrupt:
            answer = {"raised": "KeyboardInterrupt: "}
        out.append(clean(answer))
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
    spec = json.loads(json.dumps(shared.made(spec)).replace("$root", str(root)))
    for action in spec.get("files", []):
        if "fake" in action:
            name = action["fake"]
            script = FAKE.replace("NAME", name).replace("TEXT", action.get("err", ""))
            action = {"write": f"bin/{name}", "mode": "755", "text": script.replace("STATUS", str(action.get("exit", 0)))}
        shared.act(root, action)
    env = {**os.environ, **spec.get("env", {})}
    env = {key: value for key, value in env.items() if value is not None}
    request = {"op": "functional.run", "args": [spec["calls"]], "kwargs": {}}
    done = subprocess.run(argv[2:], input=json.dumps(request).encode("utf-8"), cwd=root, env=env, capture_output=True,
                          timeout=300)
    # So that the harness can remove what a case made unreadable.
    subprocess.run(["/bin/chmod", "-R", "u+rwX", str(root)], check=True)
    tag, _, payload = done.stdout.partition(b"\n")
    if done.returncode or done.stderr or tag != b"#json":
        sys.stderr.write((done.stdout + done.stderr).decode("utf-8", "replace") + f"the side exited {done.returncode}\n")
        return 3
    for request, answer in zip(spec["calls"], json.loads(payload), strict=True):
        [(kind, value)] = build_wrappers.settled(answer).items()
        lines = value.split("\n") if isinstance(value, str) else [value]
        shown = ["== " + json.dumps(request)] + [f"{kind} {json.dumps(item)}" for item in lines]
        text = shared.shortened("\n".join(shown)).replace(str(root), "<ROOT>").replace(str(root.parent), "<HOME>")
        text = re.sub(r"\b(wcf-|wcv-)(?:[0-9a-f]{32}|[a-z0-9_]{8})\b", r"\1<RANDOM>", text)
        text = re.sub(r"\bverify-[0-9a-f]{12}\b", "verify-<RANDOM>", text)
        text = re.sub(r"(127\.0\.0\.1[^0-9\n]{1,20})\d{5}\b", r"\1<PORT>", text)
        text = re.sub(r"\bnet:\[\d+\]", "net:[<N>]", text)
        # The harness takes a case with "/home/" in it for one that names a folder of this machine.
        text = re.sub(r"(/(?:functional|host-rerun|verify-claude)/[^\"\n]*?)/home/", r"\1/<HOME>/", text)
        text = re.sub(r"\.[0-9a-f]{16}\.tmp\b", ".<RANDOM>.tmp", text)
        # The position of a character in the launcher text depends on the length of the temporary folder.
        text = re.sub(r"in position \d+: surrogates", "in position N: surrogates", text)
        # What Git puts into a new repository, and what it advises, differs with its version.
        text = re.sub(r'"\.git/hooks/[a-z-]+\.sample: [a-z]+", ', "", text)
        text = re.sub(r'(is not a valid branch name)(?:\.|(?:\\nhint: (?:\\"|[^"\\])*)+)', r"\1", text)
        print(re.sub(r"path would be \d+ bytes", "path would be <N> bytes", text))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
