"""The lifecycle recorder of slice P9 (written for P9c, shared with P9d): a frozen Python test that
drives the protocol (`scripts/workflow_protocol_test.py` at Workflow 2.29.22) runs unchanged in a
scratch repository on disk, and every protocol call it makes becomes a recorded step: the
repository as it is just before the call (a parity `repo` object), the call as the shim op that
answers it, and what the test itself got. `build()` then rebuilds every step with
`parity.build_repo` and requires the same HEAD and the same answer there; `cases()` turns the
steps into function cases of the existing shim ops plus a thin command-line layer.

API (docs/protocol/p9c.md, slice P9c, "The recorder"):

- `session(scratch, name, clock=None, scripts=False)`: a context manager, which restores the
  process environment on exit. Inside it the P9b recorder's patches
  hold (`protocol_p9b/recorder.py`: commit dates, no installed scripts, the generator's
  `worktree_root:` stripped, `gpt.now()` restarted, `tempfile.tempdir`, the relative audit path),
  and three functions of the test module are wrapped so that each call is recorded before it
  runs: `next_action` (op `next`), `reconcile` (op `reconcile`) and `record_external` (op `rer`).
  Every driver of the test module goes through them: `_Lifecycle`, `_AutoLifecycle`, the plain
  helpers `reconciled` and `recorded`. `workflow_protocol._utc_now` answers `clock(n)` during
  step n's `record-external-result` (default: the fixed `NOW`). The step keeps that value as
  `now`: `check()` replays the step with it, `stamps()` looks for it, and the case passes it as
  `now`. Each new
  `_Lifecycle` (or subclass) becomes `session.driver`, whose forge double state (`driver.pr`,
  `_AutoLifecycle`'s pull-request script) is recorded with every step. Whether the scratch
  repository has an `origin` (`seed_lifecycle`, the all-human run) is recorded too: a
  `record-external-result` step then carries the harness `setup` that adds the same remote.
- `Session.snap(repo, ops, label)`: a step taken by hand (the builder, then the snapshot), for a
  state reached by a single writer call outside a full history; `ops` as `("next", wi, expect)`,
  `("reconcile", decision, wi)`, `("rer", kind, text, run_ref)`. `repo` is a `str` or
  `os.PathLike` path, or an object whose `.root` is one (`root_of`; anything else is a `TypeError`).
- `Session.after(owner, attr, ops, label)`: a context manager that wraps `owner.attr` (a writer)
  so that each return of it is followed by `snap(...)`; `ops` is a list or a callable of the
  writer's result. A block that ends without a snap raises `AssertionError`. A driver binds its
  writer methods when it is constructed (`_Lifecycle.writers`), so wrap them before the driver is
  built.
- `Session.listener`: a callable `(step, root)` run at each hooked call just before the test's
  own call (the history fuzz compares the two sides there); `Session.probe` (or `session(...,
  scripts=True)`) skips the snapshots.
- `run_history(scratch, name, body, clock=None, scripts=False)`: `body(session)` inside a session in a fresh
  hermetic environment (restored afterwards); returns the checked steps (`check()`).
- `dedup(steps)`: steps with the same repository, op and setup collapse onto the first one, across
  histories (two histories that share a start share their first cases); returns
  `(unique, aliases)`.

Every patch is undone when its context manager exits. No patch or wrapper is assigned at module
level; the module's only process-wide settings are the `sys.path` entries its imports need and
`sys.dont_write_bytecode`, as in slice P9b's recorder.
"""
import contextlib
import copy
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "protocol_p9b"))
sys.dont_write_bytecode = True

import recorder as base  # noqa: E402  (also puts scripts/ and the parity adapters on sys.path)

WT = base.WT
WI = base.WI
STATE = base.STATE
NOW = "2026-05-06T07:08:09Z"
INPUT_DIR = ".ai-review/p9-input"
DECISION = INPUT_DIR + "/decision.json"
VERDICT = INPUT_DIR + "/verdict.md"
ORIGIN = "https://github.com/o/r.git"
SETUP_ORIGIN = [{"git": ["remote", "add", "origin", ORIGIN]}]


def _parse_next(extra):
    work_item = expect = None
    args = list(extra)
    while args:
        flag = args.pop(0)
        if flag == "--work-item":
            work_item = args.pop(0)
        elif flag == "--expect-state-identity":
            expect = args.pop(0)
        else:
            raise AssertionError("next-action flag not recordable: %r" % flag)
    return work_item, expect


def _parse_reconcile(extra):
    work_item, args = None, list(extra)
    while args:
        flag = args.pop(0)
        if flag == "--work-item":
            work_item = args.pop(0)
        else:
            raise AssertionError("reconcile flag not recordable: %r" % flag)
    return work_item


@contextlib.contextmanager
def _at(root):
    start = pathlib.Path.cwd()
    os.chdir(root)
    try:
        yield
    finally:
        os.chdir(start)


def answer(root, op, setup=None, now=NOW):
    """The frozen Python's answer to `op` at `root`, called as the case calls it (the cwd the
    repository, its paths relative): JSON text, or `#exception ...`. A `reconcile` or `rer` input
    is written under `INPUT_DIR` and removed afterwards; `rer` writes into `root` with `now` (the
    step's own clock value)."""
    import parity_wrappers as wrappers
    import workflow_gate_policy as g
    root = pathlib.Path(root)
    g.clear_caches()
    made = None
    try:
        with _at(root):
            if op[0] == "next":
                value = wrappers.p5a_op_next_action(".", op[1], op[2])
            elif op[0] == "reconcile":
                made = root / DECISION
                made.parent.mkdir(parents=True, exist_ok=True)
                made.write_text(json.dumps(op[1]))
                value = wrappers.p6_op_reconcile(".", DECISION, **({"work_item_id": op[2]} if op[2] else {}))
            elif op[0] == "rer":
                made = root / VERDICT
                made.parent.mkdir(parents=True, exist_ok=True)
                made.write_text(op[2])
                value = wrappers.protocol_op_record_external_result(".", WI, op[1], VERDICT, op[3], now=now,
                                                                    setup=setup)
            else:
                raise AssertionError(op)
        text = value if isinstance(value, str) else json.dumps(value, sort_keys=True)
        if isinstance(value, str):
            text = json.dumps(json.loads(value), sort_keys=True)
    except Exception as exc:  # noqa: BLE001 -- recorded as the harness records a frame
        text = "#exception %s: %s" % (type(exc).__name__, exc)
    finally:
        if made is not None:
            made.unlink(missing_ok=True)
            for parent in (made.parent,):
                if parent.is_dir() and not any(parent.iterdir()):
                    parent.rmdir()
    return text.replace(str(root), "<ROOT>")


def _has_origin(root):
    p = subprocess.run([base.REAL_GIT, "config", "--get", "remote.origin.url"], cwd=root, capture_output=True,
                       text=True)
    return p.stdout.strip() or None


def _seen(body):
    """What the test got, as the wrapper frames it: the result, or the error's code."""
    if isinstance(body, dict) and "ok" in body:
        return body["result"] if body["ok"] else {"error": body["error"]["code"]}
    return body


def _agrees(answer_text, seen):
    if answer_text.startswith("#exception"):
        return False
    value = json.loads(answer_text)
    if isinstance(seen, dict) and set(seen) == {"error"}:
        return isinstance(value, dict) and value.get("ProtocolError", {}).get("code") == seen["error"]
    return value == seen


def root_of(repo):
    """The repository root `repo` names: a `str` or an `os.PathLike` path (`os.fspath`), or an
    object whose `.root` is one (a `ScratchRepo`). A path is never read through its own `.root`
    attribute (a `pathlib.Path`'s is its anchor, `/`). Anything else, and a path that is not text,
    is refused with `TypeError`."""
    path = repo if isinstance(repo, (str, os.PathLike)) else getattr(repo, "root", None)
    if not isinstance(path, (str, os.PathLike)):
        raise TypeError("a repository is a str or os.PathLike path, or has one as .root; not %s"
                        % type(repo).__name__)
    text = os.fspath(path)
    if not isinstance(text, str):
        raise TypeError("a repository path is text, not %s" % type(text).__name__)
    return pathlib.Path(text)


class Session:
    def __init__(self, name, clock):
        self.name = name
        self.clock = clock or (lambda n: NOW)
        self.steps = []
        self.driver = None
        self.last_row = None
        self.probe = False
        self.listener = None

    # -- taking a step --------------------------------------------------------------------
    def snap(self, repo, ops, label=None):
        """One step per op at `repo` as it is now (no call of the test's is made)."""
        root = root_of(repo)
        spec, head = (None, None) if self.probe else base.snapshot(root)
        origin = _has_origin(root)
        made = []
        for op in ops:
            step = self._step(op, spec, head, origin, label)
            if op[0] != "rer":
                step["answer"] = answer(root, op)
            else:
                step["now"] = self.clock(step["n"])
            made.append(step)
        return made

    def _step(self, op, spec, head, origin, label):
        step = {"history": self.name, "n": len(self.steps), "op": copy.deepcopy(op), "repo": spec, "head": head,
                "origin": origin, "forge": copy.deepcopy(getattr(self.driver, "pr", None)),
                "trace": len(getattr(self.driver, "trace", []) or []), "row": self.last_row, "label": label}
        self.steps.append(step)
        return step

    def _take(self, repo, op):
        root = root_of(repo)
        spec, head = (None, None) if self.probe else base.snapshot(root)
        step = self._step(op, spec, head, _has_origin(root), None)
        if op[0] != "rer":
            step["answer"] = answer(root, op)
        if self.listener is not None:
            self.listener(step, root)
        return step

    @contextlib.contextmanager
    def after(self, owner, attr, ops, label=None):
        """`owner.attr` wrapped: each return is followed by `snap(repo, ops)`, `repo` the first
        argument (a `str` or `os.PathLike` path, or anything with such a `.root`, `root_of`)."""
        original = getattr(owner, attr)
        session = self
        taken = []

        def wrapped(*args, **kwargs):
            result = original(*args, **kwargs)
            repo = kwargs.get("repo", args[0] if args else None)
            if not hasattr(repo, "root") and not isinstance(repo, (str, os.PathLike)):
                repo = session.driver.repo
            taken.extend(session.snap(repo, ops(result) if callable(ops) else ops, label))
            return result
        with mock.patch.object(owner, attr, wrapped):
            yield
        # reached only when the block ran to its end (an exception inside it propagates as is)
        if not taken:
            raise AssertionError(
                "Session.after(%r, %r) recorded no step: the wrapped function never ran. A driver binds "
                "its writer methods when it is constructed (`_Lifecycle.writers`), so wrap them before "
                "the driver is built" % (getattr(owner, "__name__", owner), attr))

    # -- the hooks ------------------------------------------------------------------------
    @contextlib.contextmanager
    def hooks(self):
        import workflow_protocol as wp
        import workflow_protocol_test as t
        session = self
        next_action, reconcile, record_external = t.next_action, t.reconcile, t.record_external
        init = t._Lifecycle.__init__

        def hooked_next(repo, *extra):
            step = session._take(repo, ["next", *_parse_next(extra)])
            result = next_action(repo, *extra)
            step["seen"] = result
            session.last_row = result.get("row")
            assert _agrees(step["answer"], result), (session.name, step["n"], step["answer"][:400])
            return result

        def hooked_reconcile(repo, decision, *extra):
            step = session._take(repo, ["reconcile", decision, _parse_reconcile(extra)])
            step["row"] = decision.get("row")
            body, code = reconcile(repo, decision, *extra)
            step["seen"], step["code"] = _seen(body), code
            assert _agrees(step["answer"], step["seen"]), (session.name, step["n"], step["answer"][:400])
            return body, code

        def hooked_rer(repo, kind, text, work_item=WI):
            assert work_item == WI, work_item
            step = session._take(repo, ["rer", kind, text, None])
            with mock.patch.object(wp, "_utc_now", lambda: session.clock(step["n"])):
                body, code = record_external(repo, kind, text, work_item)
            step["seen"], step["code"] = _seen(body), code
            step["now"] = session.clock(step["n"])
            if not session.probe:
                step["after"], _ = base.snapshot(root_of(repo))
            return body, code

        def hooked_init(driver, *args, **kwargs):
            init(driver, *args, **kwargs)
            session.driver = driver

        with contextlib.ExitStack() as stack:
            stack.enter_context(mock.patch.object(t, "next_action", hooked_next))
            stack.enter_context(mock.patch.object(t, "reconcile", hooked_reconcile))
            stack.enter_context(mock.patch.object(t, "record_external", hooked_rer))
            stack.enter_context(mock.patch.object(t._Lifecycle, "__init__", hooked_init))
            yield


#: The bundle generator's two clock reads, made fixed so that a step's bytes do not depend on
#: when it was recorded (two histories that share a start then share their cases, and a
#: re-recording is byte-identical): `date -u +...` (the `generated:` line of CHANGED_FILES.txt)
#: and `tar -czf` (the members' mtimes, owners and order, and the gzip header's stamp).
DATE_WRAPPER = r"""#!/bin/bash
if [ "$*" = "-u +%Y-%m-%dT%H:%M:%SZ" ]; then echo "2000-01-01T00:00:00Z"; exit 0; fi
exec @@REAL@@ "$@"
"""
TAR_WRAPPER = r"""#!/bin/bash
if [ "$1" = "-czf" ]; then
  shift
  exec @@REAL@@ --sort=name --mtime=@946684800 --owner=0 --group=0 --numeric-owner -I "gzip -n" -cf "$@"
fi
exec @@REAL@@ "$@"
"""


def _wrappers(scratch):
    bindir = pathlib.Path(scratch).resolve() / "bin"
    for name, text in (("date", DATE_WRAPPER), ("tar", TAR_WRAPPER)):
        path = bindir / name
        path.write_text(text.replace("@@REAL@@", shutil.which(name, path=os.environ["PATH"].split(os.pathsep, 1)[1])))
        path.chmod(0o755)


@contextlib.contextmanager
def session(scratch, name, clock=None, scripts=False):
    """The recorder's patches and hooks (see the module doc); yields the `Session`. The process
    environment `prepare()` replaces (hermetic, the wrappers first on `PATH`) is restored on exit,
    and `Session.env` keeps the hermetic one for `check()`. With `scripts`
    (the risk-3 probe) the harness installs and commits `scripts/` and runs its own generator, as
    the Python tests do, and the steps carry the answers only (no snapshot: the scripts are not
    fixture material)."""
    saved = dict(os.environ)
    try:
        env, tmp = base.prepare(scratch)
        _wrappers(scratch)
        rec = Session(name, clock)
        rec.env = env
        rec.probe = scripts
        with base.recording(tmp, scripts=scripts), rec.hooks():
            yield rec
    finally:
        os.environ.clear()
        os.environ.update(saved)


def check(steps, scratch, env):
    """Each step rebuilt by `parity.build_repo`: the same HEAD, the same answer (a `rer` step: the
    answer the test got, and the files it left, the input file aside). Fills `rer` answers."""
    for step in steps:
        dest = pathlib.Path(scratch) / "check" / ("%s-%03d" % (step["history"], step["n"]))
        head = base.rebuild(step["repo"], dest, env)
        assert head == step["head"], (step["history"], step["n"], head, step["head"])
        op = step["op"]
        setup = SETUP_ORIGIN if step["origin"] and op[0] == "rer" else None
        before = _files(dest)
        now = step.get("now", NOW)
        got = answer(dest, op, setup, now)
        if op[0] == "rer":
            step["answer"] = got
            if "seen" in step:
                assert _agrees(got, step["seen"]), (step["history"], step["n"], got[:600])
                after, _ = base.snapshot(dest)
                assert _without_input(after) == _without_input(step["after"]), (step["history"], step["n"])
            step["stamps"] = stamps(dest, before, now)
        else:
            assert got == step["answer"], (step["history"], step["n"], step["answer"][:600], got[:600])
        shutil.rmtree(dest)
    return steps


def _paths_of(value, now, prefix="$"):
    if isinstance(value, dict):
        for key, child in value.items():
            yield from _paths_of(child, now, prefix + "." + key)
    elif isinstance(value, list):
        for n, child in enumerate(value):
            yield from _paths_of(child, now, "%s.%d" % (prefix, n))
    elif value == now:
        yield prefix


def _files(root):
    root = pathlib.Path(root)
    return {p.relative_to(root).as_posix(): p.read_bytes() for p in root.rglob("*")
            if p.is_file() and ".git" not in p.relative_to(root).parts}


def stamps(root, before, now=NOW):
    """Where `now` (the step's clock value) stands in the files a `record-external-result` write
    changed: a list of
    `file:PATH:$.json.path` locations (for the CLI layer's `utc-now` normalizer, whose clock is the
    real one). A stamp in a file that is not JSON is refused (no normalizer here covers it)."""
    out = []
    for rel, data in sorted(_files(root).items()):
        if before.get(rel) == data or now.encode() not in data:
            continue
        try:
            value = json.loads(data)
        except ValueError:
            raise AssertionError("a stamp outside JSON: %s" % rel) from None
        out += ["file:%s:%s" % (rel, where) for where in _paths_of(value, now)]
    return out


def _without_input(spec):
    spec = copy.deepcopy(spec)
    for key in ("untracked", "unstaged"):
        for path in list(spec.get(key, {})):
            if path.startswith(INPUT_DIR + "/"):
                del spec[key][path]
        if key in spec and not spec[key]:
            del spec[key]
    return spec


def run_history(scratch, name, body, clock=None, scripts=False):
    """`body(session)` in a session, then `check()` (with `scripts`, no check: the answers only);
    the process environment is restored."""
    saved = dict(os.environ)
    try:
        with session(scratch, name, clock, scripts) as rec:
            body(rec)
        steps = rec.steps
        if scripts:
            return steps
        for step in steps:
            step.pop("after", None) if step["op"][0] != "rer" else None
        os.environ.clear()
        os.environ.update(rec.env)  # the rebuilt steps are answered in the session's hermetic environment
        return check(steps, scratch, rec.env)
    finally:
        os.environ.clear()
        os.environ.update(saved)


def key_of(step):
    setup = SETUP_ORIGIN if step["origin"] and step["op"][0] == "rer" else None
    blob = json.dumps([step["repo"], step["op"], setup], sort_keys=True, ensure_ascii=False)
    return hashlib.sha256(blob.encode("utf-8", "surrogatepass")).hexdigest()


def dedup(steps):
    """The first step of each (repository, op, setup); `aliases` maps each later one's
    `history:n` to the first's."""
    first, unique, aliases = {}, [], {}
    for step in steps:
        key = key_of(step)
        if key in first:
            aliases["%s:%d" % (step["history"], step["n"])] = first[key]
            continue
        first[key] = "%s:%d" % (step["history"], step["n"])
        unique.append(step)
    return unique, aliases
