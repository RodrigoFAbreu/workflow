#!/usr/bin/env python3
"""The cases of `repo_policy` and `release_notes` (`c7-*`): the wrapper, and the driver they run in.

1. `calls([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op
   `policy.calls` does. NAME is "repo_policy.<function>" or "release_notes.<function>"; a method of a
   parsed policy is "policy.<method>", its first argument the policy's bytes. Bytes are a text, or
   {"hex": BYTES}. An outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}.

2. `policy_wrappers.py CALLS -- COMMAND [ARG ...]` runs COMMAND (one side) and prints each call and
   its outcome. CALLS is {"calls": [CALL, ...]}: all calls go to one process, with the real Git.

With "record": true each call has its own process, and every `git` process it starts is shown with
its arguments, changed environment variables and standard input. The case then has the repositories,
the "setup" and the `$NAME`s of `gitops_wrappers.py` (`$root` is the scene's directory), and a CALL
may be {"call": CALL} with the "before", "replies", "git" and "texts" explained there.

An argument is itself, or made here:
    {"policy": NAME, "edit": [[PATH, VALUE] or [PATH], ...]}
        the JSON text of POLICIES[NAME] with the value at PATH (a list of keys) set or removed;
        a last key "+" appends to a list
    {"policy": NAME, "replace": [[OLD, NEW], ...]}   the text, with one text for another
    {"repeat": TEXT, "times": N}, {"join": [ARG, ...]}
    {"block": ID, "notes": TEXT, "digest": TEXT}     a notes block, its digest right by default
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

import gitops_wrappers as gitops

POLICIES = {"legacy": {
    "schema_version": 1,
    "trunk": {"branch": "main", "remote": "origin"},
    "forge": {"kind": "github", "repository": "owner/name"},
    "milestone_branches": {
        "enabled": True,
        "branch_format": "milestone/{work_item_id}",
        "pull_request": {"draft": True, "ready_requires_green_checks": True}},
    "release": {
        "enabled": True,
        "trigger": "version_change",
        "version_source": {"kind": "pyproject", "path": "pyproject.toml"},
        "version_scheme": "semver",
        "tag_format": "v{version}",
        "abandoned_tags": ["v1.1.0"],
        "build": {"kind": "command", "argv": ["python", "-m", "pip", "wheel", "."], "env": {"RELEASE_TAG": "{tag}"}},
        "verify": {"kind": "command", "argv": ["verify", "{artifact}", "--tag", "{tag}", "--commit", "{commit}"]},
        "artifacts": {"paths": ["dist/name-{version}-py3-none-any.whl"], "checksums": "SHA256SUMS"},
        "publication": {"kind": "github_release", "title": "{tag}", "notes": "name {tag}"}}}}
POLICIES["conventional"] = copy.deepcopy(POLICIES["legacy"])
POLICIES["conventional"]["milestone_branches"]["pull_request"]["merge_method"] = "squash"
del POLICIES["conventional"]["release"]["version_source"]
POLICIES["conventional"]["release"].update(
    trigger="conventional_commit", change_types={"feat": "minor", "fix": "patch", "docs": "none"})

POLICY_CONSTANTS = ("POLICY_PATH", "SCHEMA_VERSION", "PLACEHOLDERS", "VERSION_SOURCES", "VERSION_SCHEMES",
                    "COMMAND_KINDS", "PUBLICATION_KINDS", "FORGE_KINDS", "TRIGGER_VERSION_CHANGE",
                    "TRIGGER_CONVENTIONAL_COMMIT", "RELEASE_TRIGGERS", "MERGE_METHOD_MERGE", "MERGE_METHOD_SQUASH",
                    "MERGE_METHODS", "DEFAULT_RELEASE_WORKFLOW")
NOTES_CONSTANTS = ("CONTROLLER_MARKER_TEXT", "MARKER_LINE_PREFIX", "END_MARKER", "MAX_LINE_BYTES", "MAX_BODY_CHARS",
                   "MISSING", "UNREADABLE", "UNVERIFIED")


# ------------------------------------------------------------------ the wrapper

def raw(value):
    return bytes.fromhex(value["hex"]) if isinstance(value, dict) else value.encode("utf-8")


def shown_bytes(value):
    try:
        return value.decode("utf-8")
    except UnicodeDecodeError:
        return {"hex": value.hex()}


def fields(value):
    return None if value is None else dataclasses.asdict(value)


def shown_policy(policy):
    """Every value of a parsed policy but the document itself, and the switches."""
    from controller import repo_policy

    if policy is None:
        return None
    shown = {key: value for key, value in dataclasses.asdict(policy).items() if key not in ("raw", "data")}
    return {**shown, "uses_release_notes": policy.release.uses_release_notes,
            "switches": [repo_policy.milestone_branches_enabled(policy), repo_policy.release_enabled(policy)]}


def constant(module, name):
    value = getattr(module, name)
    return sorted(value) if isinstance(value, (frozenset, dict)) else value


def policy_call(name, args):
    from controller import repo_policy

    if name == "constants":
        return {**{key: constant(repo_policy, key) for key in POLICY_CONSTANTS},
                "WORK_ITEM_ID_PATTERN": repo_policy.WORK_ITEM_ID_RE.pattern}
    if name == "is_work_item_id":
        return repo_policy.WORK_ITEM_ID_RE.fullmatch(args[0]) is not None
    if name == "switches_without_policy":
        return [repo_policy.milestone_branches_enabled(None), repo_policy.release_enabled(None)]
    if name == "template_placeholders":
        return repo_policy.template_placeholders(args[0], field=args[1], allowed=frozenset(args[2]))
    if name == "parse_policy":
        return shown_policy(repo_policy.parse_policy(raw(args[0])))
    if name == "document":
        policy = repo_policy.parse_policy(raw(args[0]))
        return [policy.data, policy.raw == raw(args[0])]
    if name == "parse_committed_policy":
        return shown_policy(repo_policy.parse_committed_policy(None if args[0] is None else raw(args[0]), args[1]))
    if name == "read_committed_policy":
        return shown_policy(repo_policy.read_committed_policy(Path(args[0]), *args[1:]))
    if name == "read_committed_policy_bytes":
        found = repo_policy.read_committed_policy_bytes(Path(args[0]), *args[1:])
        return None if found is None else shown_bytes(found)
    if name == "read_committed_version":
        return repo_policy.read_committed_version(Path(args[0]), repo_policy.parse_policy(raw(args[1])), *args[2:])
    return getattr(repo_policy, name)(*args)


def method_call(name, args):
    from controller import repo_policy

    policy = repo_policy.parse_policy(raw(args[0]))
    if name in ("build", "verify"):
        return getattr(policy.release, name).render(args[1])
    if name == "branch_name":
        return policy.milestone_branches.branch_name(args[1])
    if name == "path_for":
        return policy.milestone_branches.release_notes.path_for(args[1])
    return getattr(policy.release, name)(args[1])


def shown_problem(problem):
    return None if problem is None else {**dataclasses.asdict(problem), "describe": problem.describe()}


def notes_call(name, args):
    from controller import release_notes

    if name == "constants":
        return {key: constant(release_notes, key) for key in NOTES_CONSTANTS}
    if name in ("notes_problem", "paragraph_problem", "block_problem"):
        return shown_problem(getattr(release_notes, name)(*args))
    if name == "has_marker_line":
        return release_notes.has_marker_line(raw(args[0]))
    if name == "parse_message":
        parsed = release_notes.parse_message(raw(args[0]))
        return {**dataclasses.asdict(parsed), "damaged": [block.damaged for block in parsed.blocks]}
    if name == "render_text":
        return release_notes.render_text([release_notes.UsedBlock("c", release_notes.Block(item, None, notes))
                                          for item, notes in args[0]])
    if name == "resolve":
        found = release_notes.resolve([(commit, raw(message)) for commit, message in args[0]])
        return {**dataclasses.asdict(found), "summary": found.summary()}
    return getattr(release_notes, name)(*args)


def outcome(name, args):
    from controller import errors, release_notes

    module, name = name.split(".")
    try:
        return {"ok": {"repo_policy": policy_call, "policy": method_call, "release_notes": notes_call}[module](name, args)}
    except errors.ControllerError as exc:
        return {"refused": {"class": type(exc).__name__, "code": exc.code, "message": exc.message,
                            "evidence": exc.evidence}}
    except release_notes.NotesRefused as exc:
        return {"raised": f"NotesRefused: {exc}", "refusal": dataclasses.asdict(exc.refusal)}
    except (ValueError, KeyError, IndexError, OSError) as exc:
        return {"raised": f"{type(exc).__name__}: {exc}"}


def calls(requests):
    return [outcome(name, args) for name, *args in requests]


# ------------------------------------------------------------------- the driver

def edited(policy, edits):
    for path, *value in edits:
        *parents, last = path
        place = policy
        for key in parents:
            place = place[key]
        if last == "+":
            place.append(value[0])
        elif value:
            place[last] = value[0]
        else:
            del place[last]
    return policy


def made(value):
    """An argument as the side gets it."""
    if isinstance(value, list):
        return [made(item) for item in value]
    if not isinstance(value, dict):
        return value
    if "policy" in value:
        text = json.dumps(edited(copy.deepcopy(POLICIES[value["policy"]]), value.get("edit", [])),
                          indent=2, ensure_ascii=False)
        for old, new in value.get("replace", []):
            if old not in text:
                raise SystemExit(f"{old!r} is not in the policy")
            text = text.replace(old, new, 1)
        return text
    if "repeat" in value:
        return value["repeat"] * value["times"]
    if "join" in value:
        return "".join(made(item) for item in value["join"])
    if "block" in value:
        notes = made(value["notes"])
        digest = value.get("digest", hashlib.sha256(notes.encode("utf-8")).hexdigest())
        return (f"<!-- workflow-controller: release-notes work_item={value['block']} sha256={digest} -->\n{notes}\n"
                "<!-- workflow-controller: release-notes end -->")
    return {key: made(item) for key, item in value.items()}


def ask(command, requests, cwd, env):
    request = {"op": "policy.calls", "args": [requests]}
    done = subprocess.run(command, input=json.dumps(request).encode("utf-8"), cwd=cwd, env=env,
                          capture_output=True, timeout=110)
    tag, _, payload = done.stdout.partition(b"\n")
    if done.returncode or done.stderr or tag != b"#json":
        raise SystemExit(f"the side exited {done.returncode}: {(done.stdout + done.stderr).decode('utf-8', 'replace')}")
    # Read from the text, so that the order of the keys and each number stay as the side wrote them.
    return [json.dumps(item, ensure_ascii=False) for item in json.loads(payload)]


def together(spec, command, root, out):
    answers = ask(command, [made(call) for call in spec["calls"]], root, dict(os.environ))
    for call, answer in zip(spec["calls"], answers, strict=True):
        out += [f"== {json.dumps(call, ensure_ascii=False)}", f"   {answer}"]


def one_by_one(spec, command, root, out):
    scene = gitops.Scene(root, shutil.which("git"), {"root": str(root)})
    scene.start()
    for action in spec.get("setup", []):
        scene.act({**action, "files": made(action["files"])} if "files" in action else action)
    out += [f"{name} = {commit}" for name, commit in scene.names.items() if name != "root"]
    log = root / "calls.jsonl"
    for call in spec["calls"]:
        call = call if isinstance(call, dict) else {"call": call}
        for action in call.get("before", []):
            scene.act({**action, "files": made(action["files"])} if "files" in action else action)
        gitops.install(scene, call)
        env = {**os.environ, "PYTHONPYCACHEPREFIX": str(root / "bin-cache"), "TMPDIR": str(root / "tmp"),
               "PATH": str(root / "bin") + ("" if "git" in call else os.pathsep + os.environ["PATH"])}
        env.pop("PYTHONDONTWRITEBYTECODE", None)
        log.unlink(missing_ok=True)
        (root / "control.json").write_text(json.dumps({
            "real": scene.real, "root": str(root), "log": str(log), "env": env, "names": scene.names,
            "replies": call.get("replies", []), "race": None, "texts": call.get("texts", False)}), "utf-8")
        name, *args = call["call"]
        # Filled first: a policy's own text may hold a "$".
        answer, = ask(command, [[name, *(made(scene.fill(arg)) for arg in args)]], root, env)
        out += [f"== {json.dumps(call['call'], ensure_ascii=False)}", f"   {answer}"]
        last = None
        for line in log.read_text("utf-8").splitlines() if log.exists() else []:
            entry = json.loads(line)
            changed = " ".join([f"{k}={v}" for k, v in sorted(entry["env"].items())] + [f"-{k}" for k in entry["gone"]])
            if changed != last:
                out.append(f"   env {changed or 'unchanged'}")
                last = changed
            where = "" if entry["cwd"] == str(root) else f" (in {entry['cwd']})"
            out.append(f"   git {json.dumps(entry['argv'], ensure_ascii=False)} stdin={entry['stdin']}{where}")


def main(argv):
    if len(argv) < 3 or argv[1] != "--":
        raise SystemExit(__doc__)
    spec = json.loads(Path(argv[0]).read_text("utf-8"))
    root = Path(os.environ["HOME"]).resolve() / "scene"
    (root / "tmp").mkdir(parents=True)
    out = []
    (one_by_one if spec.get("record") else together)(spec, argv[2:], root, out)
    text = ("\n".join(out) + "\n").replace(str(root), "<ROOT>")
    text = re.sub(r"trailer-parse-\w{8}", "trailer-parse-XXXXXXXX", text)
    text = re.sub(r"(.)\1{999,}", lambda found: f"<{len(found[0])} times {found[1]}>", text)
    sys.stdout.buffer.write(text.encode("utf-8", "backslashreplace"))
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except SystemExit as stop:
        if isinstance(stop.code, str):
            sys.stderr.write(f"SETUP-FAILED: {stop.code}\n")
            sys.exit(gitops.FAILED)
        raise
