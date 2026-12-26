#!/usr/bin/env python3
r"""The cases of what `review` checks before and after a launch of Codex (`c17a-*`).

1. `run([[NAME, ARG, ...], ...])` makes each call and lists the outcomes, as the Rust op `review.run` does. An
   outcome is {"ok": VALUE}, {"refused": {...}} or {"raised": "Class: text"}. NAME is a function of the module, or
       "constants"
       "sh"            runs a script with /bin/sh in the scene; its output is the answer
       "changes_text"  writes a changes file (a text or {"hex": BYTES}) beside a bundle and looks it up
       "snapshot"      keeps a snapshot under its first argument; "compare" names two of them
       "check_argv"    the command line of `argv` for one launch, after EDITS, checked against another launch
       "layers"        `_check_layers`; "origin", "lookup", "transient", "section" are private functions too
   A path is a text or {"hex": BYTES}. A launch is {"model", "effort", "tree", "tmpdir", "verdict"}, each optional.
   An EDIT is ["drop", ITEM, OFFSET, COUNT] (from the first ITEM on), ["set", ITEM, OFFSET, VALUE],
   ["insert", INDEX, [VALUE, ...]] or ["append", [VALUE, ...]].

2. `review_wrappers.py SCENE -- COMMAND [ARG ...]` makes the files of SCENE in an empty directory, runs COMMAND
   (one side) there once with all calls, and prints each call and its outcome. SCENE is that of
   `functional_run_wrappers.py`.
"""
import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

import functional_wrappers as shared
from functional_run_wrappers import clean, path, shell

CONSTANTS = ("PINNED_VERSION", "PRE_STEP_CAPTURED", "DEFAULT_MODEL", "DEFAULT_EFFORT", "SERVICE_TIER", "TOOL_ALLOWLIST",
             "DISABLED_FEATURES", "HOME_CONFIG_TOML", "STARTUP_LOADED", "CODEX_STATE_ENTRIES", "CODEX_STARTUP_SUBENTRIES",
             "_STATE_DB_SUFFIXES", "SYSTEM_LAYER_FILES", "SYSTEM_LAYER_DIR", "CONFIG_SOURCES", "NON_LAYER_SOURCES",
             "MANAGED_APPROVED_LEAVES",
             "ORIGIN_ALLOWED", "FORBIDDEN_EFFECTIVE_KEYS", "INSTRUCTION_KEYS", "ENV_ALLOWLIST", "SYSTEM_PATH",
             "STRIPPED_COPY_PATHS", "CLAUDE_STRIPPED_COPY_PATHS", "CLAUDE_HOME_NAME", "COPY_EXCLUDED_NAMES", "KIND_FLAGS",
             "STATUSES", "HEADER_TABLE", "DEFAULT_BRIEF", "BRIEF_PRECEDENCE", "BUNDLE_TEXT_RULE", "VERDICT_FORMAT_RULES",
             "CHANGES_FILE_MAX_BYTES", "CHANGES_FILE_NAME", "LOCAL_REVIEWER_ROLES", "LOCAL_VERDICT_SECTIONS")


# ------------------------------------------------------------------ the wrapper

def a_path(value):
    return None if value is None else Path(path(value))


def constants(review):
    out = {}
    for name in CONSTANTS:
        value = getattr(review, name)
        out[name] = sorted(value) if isinstance(value, frozenset) else value
    out["STAGES"] = [[s.name, s.phase, s.reviewer_role, s.revision_key, s.revision_label] for s in review.STAGES.values()]
    out["credentials"] = [[h.home_name, h.credential_file, h.credential_lock] for h in (review.CODEX, review.CLAUDE)]
    return out


def launch(value):
    return {key: item if key in ("model", "effort") else a_path(item) for key, item in value.items()}


def edited(command, edits):
    for kind, *rest in edits:
        if kind == "drop":
            at = command.index(rest[0]) + rest[1]
            del command[at:at + rest[2]]
        elif kind == "set":
            command[command.index(rest[0]) + rest[1]] = path(rest[2])
        elif kind == "insert":
            command[rest[0]:rest[0]] = [path(item) for item in rest[1]]
        else:
            command.extend(path(item) for item in rest[0])
    return command


def shown_snapshot(found):
    return {**found, "config": found["config"] is not None, "files": found["files"]}


def call(name, args, kept):
    from controller import review
    from controller.errors import ReviewLaunchRefusedError

    if name == "sh":
        return shell(*args)
    if name == "constants":
        return constants(review)
    if name == "expected_headers":
        return review.expected_headers(*args)
    if name == "verify_verdict":
        found = review.verify_verdict(*args)
        return {"status": found.status, "ok": found.ok, "note": review.mismatch_note(found),
                "mismatches": [[m.label, m.expected, m.found] for m in found.mismatches]}
    if name == "section":
        return review._role_section_body(*args)
    if name == "changes_file_for":
        return review.changes_file_for(a_path(args[0]), *args[1:])
    if name == "changes_text":
        content, wanted, role = args
        Path("item/current").mkdir(parents=True, exist_ok=True)
        Path("item/CHANGES_SINCE_REVIEW.md").write_bytes(shared.raw(content))
        return review.changes_file_for(Path.cwd(), "item/current", {"review_content_id": wanted}, role)
    if name == "build_prompt":
        return review.build_prompt(args[0], args[1], **args[2])
    if name == "build_local_prompt":
        return review.build_local_prompt(args[0], **args[1])
    if name == "build_copy":
        strip = review.CLAUDE_STRIPPED_COPY_PATHS if args[3:] else review.STRIPPED_COPY_PATHS
        return review.build_copy(a_path(args[0]), a_path(args[1]), path(args[2]), strip)
    if name == "git_env":
        return sorted(review._git_env(a_path(args[0])).items())
    if name == "settle_job_dir":
        return review.settle_job_dir(a_path(args[0]), args[1], keep_sessions=args[2])
    if name == "snapshot":
        key, root, options = args
        kept[key] = review.snapshot_repository(
            a_path(root), feedback_dir=a_path(options.get("feedback")), state_identity=options.get("state"),
            exclude=[path(item) for item in options.get("exclude", [])])
        return shown_snapshot(kept[key])
    if name == "compare":
        return review.compare_snapshots(kept[args[0]], kept[args[1]])
    if name == "interpreter_dir":
        return review.interpreter_dir(a_path(args[0]))
    if name == "child_environment":
        root, job, binary, tag, inherited = args
        return sorted(review.child_environment(review.JobLayout(a_path(root), job), a_path(binary), tag, inherited).items())
    if name == "argv":
        kind, binary, given, prompt = (*args, None)[:4]
        return review.argv(kind, binary=a_path(binary), prompt=prompt, **launch(given))
    if name == "required_overrides":
        return review.required_overrides(args[0], **{k: v for k, v in launch(args[1]).items() if k != "verdict"})
    if name == "check_argv":
        kind, given, edits, wanted = args
        command = edited(review.argv(kind, binary=Path("/x/codex"), **launch(given)), edits)
        return review.check_argv(kind, command, **launch(wanted))
    if name in ("build_home", "check_home", "transient", "copy_back_credentials"):
        layout = review.JobLayout(a_path(args[0]), args[1])
        if name == "build_home":
            return review.build_home(layout, a_path(args[2]))
        if name == "check_home":
            return review.check_home(layout)
        if name == "transient":
            return review._transient_home_file(ReviewLaunchRefusedError("no", evidence=args[2]), layout)
        operator, captured, harness = args[2:]
        captured = hashlib.sha256(shared.raw(captured)).hexdigest()
        return review.copy_back_credentials(layout, a_path(operator), captured,
                                            {"codex": None, "claude": review.CLAUDE}[harness])
    if name == "check_outside_layers":
        return review.check_outside_layers(a_path(args[0]))
    if name == "parse_features":
        return sorted(review.parse_features(args[0]).items())
    if name == "removed_features":
        return sorted(review.removed_features(args[0]))
    if name == "flatten":
        return list(review.flatten(*args).items())
    if name in ("lookup", "origin"):
        return getattr(review, f"_{name}")(*args)
    if name == "effective_policy":
        given = args[0]
        return list(review.effective_policy(model=given["model"], effort=given["effort"], tree=a_path(given["tree"]),
                                            tmpdir=a_path(given["tmpdir"])).items())
    if name == "check_effective":
        return review.check_effective(args[0], **{key: item if key in ("model", "effort") else a_path(item)
                                                  for key, item in args[1].items()})
    if name == "layers":
        return review._check_layers(args[0], a_path(args[1]))
    return getattr(review, name)(*args)


def run(requests):
    from controller.errors import ControllerError

    out, kept = [], {}
    for name, *args in requests:
        try:
            answer = {"ok": call(name, args, kept)}
        except ControllerError as exc:
            answer = {"refused": {"class": type(exc).__name__, "code": exc.code, "message": exc.message,
                                  "evidence": exc.evidence}}
        except (OSError, ValueError, LookupError, TypeError, subprocess.SubprocessError) as exc:
            answer = {"raised": f"{type(exc).__name__}: {exc}"}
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
        shared.act(root, action)
    env = {**os.environ, **spec.get("env", {})}
    env = {key: value for key, value in env.items() if value is not None}
    request = {"op": "review.run", "args": [spec["calls"]], "kwargs": {}}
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
        lines = value.split("\n") if isinstance(value, str) else [value]
        shown = ["== " + json.dumps(request)] + [f"{kind} {json.dumps(item)}" for item in lines]
        text = shared.shortened("\n".join(shown)).replace(str(root), "<ROOT>")
        print(re.sub(r"\.[0-9a-f]{16}\.tmp\b", ".<RANDOM>.tmp", text))
    return 0


if __name__ == "__main__":
    import scene_setup

    scene_setup.run(main, sys.argv[1:])
