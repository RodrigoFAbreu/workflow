#!/usr/bin/env python3
"""The Python reference steps of the `workflow` command line (step 7, slice A2a).

The parity oracle of the agent-facing steps (`workflow <noun> <verb>`): one Python reference step
per subcommand, composed only of the frozen functions of `scripts/` in the order the command body
calls them, emitting the envelope `protocol/step-conventions.md` fixes. A step case runs this file
on the Python side and `{RUST_TARGET}/workflow` on the Rust side, on the same repository fixture,
and compares stdout, stderr, the exit status and the files; the commit is compared through its
sha (the hermetic dates make it a function of the tree, the message and the parent).

This module is the framework: the argument grammar, the repository root and the clock, the work
item resolution, the envelope and the exit status. The steps live in one module per slice
(`steps_a2a.py`, ...), listed in `SLICES`; a later slice adds its module and appends one entry.

Usage: step.py [--repo-root PATH] [--now ISO8601] <noun> <verb> [--option value ...]
"""
import hashlib
import json
import os
import re
import sys
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parents[2]))
from oracle import frozen_scripts  # noqa: E402

SCRIPTS = frozen_scripts()
sys.path.insert(0, str(SCRIPTS))
sys.dont_write_bytecode = True

import workflow_state as ws  # noqa: E402

# `steps_<slice>` modules import this file as `step`; run as a script, it is `__main__`.
sys.modules.setdefault("step", sys.modules[__name__])

#: The step modules, in the order the slices were added. Each defines `STEPS`.
SLICES = ("steps_a2a", "steps_a2b", "steps_a2bii", "steps_a2b2")
SLICES += ("steps_a2c", "steps_a2d")
SLICES += ("steps_a2e",)
SLICES += ("steps_a2f",)

#: The step nouns of the grammar (A2-INV section 1.1). A noun with no verb yet is still a noun.
NOUNS = ("plan", "review", "bundle", "gate", "amendment", "checkpoint", "impl", "functional",
         "remediation", "accept", "pr", "policy", "legacy", "archive")
GLOBALS = ("--repo-root", "--now")
#: The modules whose exception classes are named refusals (exit 3).
FROZEN_MODULES = ("workflow_state", "workflow_fingerprint", "workflow_gate_policy", "workflow_forge")
ATTRIBUTION_RE = re.compile(r"[A-Za-z][A-Za-z0-9-]*: [^\r\n]*\S")

EXIT_OK, EXIT_INTERNAL, EXIT_INVALID, EXIT_REFUSED, EXIT_AFTER_COMMIT = 0, 1, 2, 3, 4


class Opt:
    """One step option: `required`, `repeat` (a list), `choices` (admitted values), `only_stage` (the
    option is unknown unless `--stage` has this value)."""

    def __init__(self, required=False, repeat=False, choices=None, only_stage=None):
        self.required, self.repeat, self.choices, self.only_stage = required, repeat, choices, only_stage


class Step:
    """One subcommand: its options in order, and `run(ctx) -> (result, fields, commit)`."""

    def __init__(self, noun, verb, options, run, item=True):
        self.noun, self.verb, self.options, self.run, self.item = noun, verb, options, run, item

    @property
    def name(self):
        return f"{self.noun} {self.verb}"


class InvalidRequest(Exception):
    """Exit 2: the call is malformed. Never a user-facing refusal."""


class Refusal(Exception):
    """Exit 3: a refusal this framework or a step names (a class the frozen modules lack)."""

    def __init__(self, name, message, code=None, evidence=None):
        super().__init__(message)
        self.name, self.code, self.evidence = name, code, evidence


class Context:
    def __init__(self, repo_root, now, opts):
        self.repo_root, self.now, self.opts = repo_root, now, opts
        self.state = None
        self.work_item_id = None
        self.work_item_source = None

    @property
    def work_item(self):
        return self.state["work_items"][self.work_item_id]


def load_steps():
    steps = {}
    for name in SLICES:
        module = __import__(name)
        for step in module.STEPS:
            steps[(step.noun, step.verb)] = step
    return steps


def repr_str(text):
    return repr(text)


def not_utf8(argv):
    """The 1-based position of the first argument that is not UTF-8, or None."""
    for n, arg in enumerate(argv, 1):
        try:
            arg.encode("utf-8")
        except UnicodeEncodeError:
            return n
    return None


def parse(argv, steps):
    """`(step, globals, options)`; `InvalidRequest` carries the step found so far (or None)."""
    bad = not_utf8(argv)
    if bad is not None:
        raise InvalidRequest(None, f"argument {bad} is not UTF-8 (refused: DIV-NONUTF8-ARGV)")
    i, glob = 0, {}
    while i < len(argv) and argv[i] in GLOBALS:
        opt = argv[i]
        if opt in glob:
            raise InvalidRequest(None, f"option {opt} given twice")
        if i + 1 >= len(argv):
            raise InvalidRequest(None, f"option {opt} needs a value")
        glob[opt] = argv[i + 1]
        i += 2
    if i >= len(argv) or argv[i] not in NOUNS:
        word = argv[i] if i < len(argv) else ""
        raise InvalidRequest(None, f"unknown step noun {repr_str(word)}")
    noun = argv[i]
    i += 1
    if i >= len(argv):
        raise InvalidRequest(None, f"missing verb after {repr_str(noun)}")
    verb = argv[i]
    step = steps.get((noun, verb))
    if step is None:
        raise InvalidRequest(None, f"unknown step {repr_str(noun + ' ' + verb)}")
    i += 1
    opts = {}
    while i < len(argv):
        arg = argv[i]
        if not arg.startswith("--"):
            raise InvalidRequest(step, f"unexpected argument {repr_str(arg)}")
        if arg in GLOBALS:
            raise InvalidRequest(step, f"option {arg} goes before the step noun")
        spec = step.options.get(arg)
        if spec is None:
            raise InvalidRequest(step, f"unknown option {repr_str(arg)}")
        if i + 1 >= len(argv):
            raise InvalidRequest(step, f"option {arg} needs a value")
        value = argv[i + 1]
        if spec.repeat:
            opts.setdefault(arg, []).append(value)
        elif arg in opts:
            raise InvalidRequest(step, f"option {arg} given twice")
        else:
            opts[arg] = value
        i += 2
    for name, spec in step.options.items():
        if spec.only_stage is not None and name in opts and opts.get("--stage") != spec.only_stage:
            raise InvalidRequest(step, f"unknown option {repr_str(name)}")
    for name, spec in step.options.items():
        if spec.required and name not in opts:
            raise InvalidRequest(step, f"missing required option {name}")
        if spec.choices is not None and name in opts and opts[name] not in spec.choices:
            raise InvalidRequest(step, f"{name} {repr_str(opts[name])} is not admitted by {step.name}")
    for line in opts.get("--attribution", ()):
        if not ATTRIBUTION_RE.fullmatch(line):
            raise InvalidRequest(step, f"--attribution {repr_str(line)} is not one 'Key: value' line")
    return step, glob, opts


def repo_root_of(glob):
    given = glob.get("--repo-root")
    if given is not None:
        root = Path(given).resolve()
        if not root.is_dir():
            raise InvalidRequest(None, f"--repo-root {root} is not a directory")
        return root
    return Path(ws._run(["git", "rev-parse", "--show-toplevel"], cwd=Path.cwd()).strip())


def resolve_work_item(ctx):
    """Load the state and resolve the work item (`--work-item`, else `active_work_item_id`)."""
    path = ctx.repo_root / ws.DEFAULT_STATE_PATH
    state = ws._load_json(path)
    if state is None:
        if path.exists():
            raise Refusal("StateMalformed", f"{ws.DEFAULT_STATE_PATH} holds JSON null, not an object holding a "
                                            f"work_items object; restore it from Git")
        raise Refusal("StateMissing", f"{ws.DEFAULT_STATE_PATH} does not exist")
    if not isinstance(state, dict) or not isinstance(state.get("work_items"), dict):
        raise Refusal("StateMalformed", f"{ws.DEFAULT_STATE_PATH} is not an object holding a work_items object")
    given = ctx.opts.get("--work-item", ctx.opts.get("--parent"))
    if given is not None:
        work_item_id, source = given, "argument"
    else:
        active = state.get("active_work_item_id")
        if active is None:
            raise Refusal("WorkItemRequired",
                          f"no --work-item was given and {ws.DEFAULT_STATE_PATH} names no active work item")
        if not isinstance(active, str):
            raise Refusal("StateMalformed", f"active_work_item_id is {active!r}, not a work item id")
        work_item_id, source = active, "active"
    if work_item_id not in state["work_items"]:
        raise Refusal("UnknownWorkItem", work_item_id)
    if not isinstance(state["work_items"][work_item_id], dict):
        raise Refusal("StateMalformed", f"work_items[{work_item_id!r}] is not an object")
    ctx.state, ctx.work_item_id, ctx.work_item_source = state, work_item_id, source


def state_digest(repo_root):
    if repo_root is None:
        return None
    try:
        return hashlib.sha256((repo_root / ws.DEFAULT_STATE_PATH).read_bytes()).hexdigest()
    except OSError:
        return None


def emit(body, status, stderr=""):
    sys.stdout.write(json.dumps(body, sort_keys=True, indent=2) + "\n")
    sys.stderr.write(stderr)
    sys.stdout.flush()
    sys.stderr.flush()
    return status


def refusal_body(step, name, message, state_changed, commit, code=None, evidence=None):
    body = {"ok": False, "step": step.name if step is not None else None, "refusal": name,
            "message": message, "state_changed": state_changed, "commit": commit}
    if code is not None:
        body["code"] = code
    if evidence is not None:
        body["evidence"] = evidence
    return body


def main(argv):
    steps = load_steps()
    try:
        step, glob, opts = parse(argv, steps)
    except InvalidRequest as exc:
        found, message = exc.args
        return emit(refusal_body(found, "invalid_request", message, False, None), EXIT_INVALID,
                    f"error: invalid_request: {message}\n")
    repo_root = head_before = digest_before = None
    try:
        repo_root = repo_root_of(glob)
        head_before = ws._head_sha_or_none(repo_root)
        digest_before = state_digest(repo_root)
        now = glob.get("--now") or ws._utc_now_stamp()
        ctx = Context(repo_root, now, opts)
        if step.item:
            resolve_work_item(ctx)
        result, fields, commit = step.run(ctx)
    except InvalidRequest as exc:
        _found, message = exc.args
        return emit(refusal_body(step, "invalid_request", message, False, None), EXIT_INVALID,
                    f"error: invalid_request: {message}\n")
    except Exception as exc:  # the contract is the envelope, never a traceback
        head_after = ws._head_sha_or_none(repo_root)
        moved = repo_root is not None and head_after is not None and head_after != head_before
        changed = repo_root is not None and state_digest(repo_root) != digest_before
        commit = head_after if moved else None
        if isinstance(exc, Refusal):
            name, code, evidence = exc.name, exc.code, exc.evidence
            status = EXIT_REFUSED
        elif type(exc).__module__ in FROZEN_MODULES:
            name, evidence = type(exc).__name__, None
            code = getattr(exc, "code", None)
            code = code if isinstance(code, str) else None
            status = EXIT_REFUSED
        else:
            name, code, evidence = "internal_error", None, None
            status = EXIT_INTERNAL
        message = str(exc) if status != EXIT_INTERNAL else f"{type(exc).__name__}: {exc}"
        if moved and status == EXIT_REFUSED:
            status = EXIT_AFTER_COMMIT
        return emit(refusal_body(step, name, message, changed, commit, code, evidence), status,
                    f"error: {name}: {message}\n")
    body = {"ok": True, "step": step.name, "result": result,
            "work_item_id": ctx.work_item_id, "work_item_source": ctx.work_item_source,
            "state_changed": state_digest(repo_root) != digest_before, "commit": commit}
    body.update(fields)
    return emit(body, EXIT_OK)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
