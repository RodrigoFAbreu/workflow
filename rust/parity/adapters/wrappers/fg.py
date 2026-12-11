"""Parity wrappers: workflow_forge (slice FG).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import tempfile
import os
import shutil
from wrappers._common import _gp2_setup


# --- workflow_forge (slice FG) ------------------------------------------------
# Every `forge_*` wrapper answers {"result": ...} or {"raised": "Class: message"}. The optional
# `setup` steps run first in the working directory: the GP-2 steps (`write`, `symlink`,
# `mkdir`, `remove`, `git`) plus `chmod` (path, `mode` an int) and `gitlink` (a directory that
# gets a `git` symlink to the git found on the inherited PATH). Then `env` sets `PATH` (a list
# of entries joined with ":") and `TMPDIR` (a string; null removes it) in the process
# environment, and the `tempfile` cache is cleared (the Rust `gettempdir()` caches nothing).
# `{HOME}` and `{CWD}` in a step, an `env` value or a path argument are the run's HOME and
# working directory. The functions that run
# git or gh need an explicit PATH (the no-network guard, `test_forge_guard.py`). In the answer,
# the real paths of the `parity` argument (the harness's `{PARITY}`), HOME and the working
# directory read `<PARITY>`, `<HOME>` and `<CWD>`.

import workflow_forge as forge  # noqa: E402

_FG_NEEDS_PATH = {"git", "origin_repository", "worktree_roots", "resolve_gh", "default_run",
                  "query_forge_pr_facts"}


def _fg_expand(value, home):
    if isinstance(value, str):
        return value.replace("{HOME}", home).replace("{CWD}", os.getcwd())
    if isinstance(value, list):
        return [_fg_expand(v, home) for v in value]
    if isinstance(value, dict):
        return {k: _fg_expand(v, home) for k, v in value.items()}
    return value


def _fg_prepare(op, setup, env):
    home = os.environ["HOME"]
    git = shutil.which("git")
    for step in _fg_expand(setup or [], home):
        if "chmod" in step:
            os.chmod(step["chmod"], step["mode"])
        elif "gitlink" in step:
            os.makedirs(step["gitlink"], exist_ok=True)
            os.symlink(git, os.path.join(step["gitlink"], "git"))
        else:
            _gp2_setup([step])
    env = env or {}
    if op in _FG_NEEDS_PATH and not isinstance(env.get("PATH"), list):
        raise SystemExit("forge_%s needs an explicit env PATH list" % op)
    for name in ("PATH", "TMPDIR"):
        if name in env:
            value = _fg_expand(env[name], home)
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = ":".join(value) if isinstance(value, list) else value
    tempfile.tempdir = None


def _fg_rel(value, pairs):
    if isinstance(value, str):
        for real, token in pairs:
            value = value.replace(real, token)
        return value
    if isinstance(value, list):
        return [_fg_rel(v, pairs) for v in value]
    if isinstance(value, dict):
        return {k: _fg_rel(v, pairs) for k, v in value.items()}
    return value


def _fg_call(op, call, setup=None, env=None, parity=None, extra=None):
    pairs = [(os.path.realpath(os.environ["HOME"]), "<HOME>"), (os.path.realpath(os.getcwd()), "<CWD>")]
    if parity:
        pairs.append((os.path.realpath(parity), "<PARITY>"))
    pairs.sort(key=lambda p: -len(p[0]))
    _fg_prepare(op, setup, env)
    home = os.environ["HOME"]
    try:
        out = {"result": call(lambda v: _fg_expand(v, home))}
    except Exception as exc:  # noqa: BLE001
        out = {"raised": "%s: %s" % (type(exc).__name__, exc)}
    if extra is not None:
        out.update(extra())
    return _fg_rel(out, pairs)


_FG_FIRST = forge._FIRST_INSTANT


def _fg_instant(moment):
    """A datetime as microseconds since 0001-01-01T00:00Z (its UTC instant), or None."""
    if moment is None:
        return None
    d = moment - _FG_FIRST
    return (d.days * 86400 + d.seconds) * 1000000 + d.microseconds


def forge_gh_argv(repository, queried_commit, *gh_path, parity=None):
    return _fg_call("gh_argv", lambda x: forge.gh_argv(repository, queried_commit, *gh_path), parity=parity)


def forge_git(repo_root, args, setup=None, env=None, parity=None):
    return _fg_call("git", lambda x: forge._git(Path(x(repo_root)), *x(args)), setup, env, parity)


def forge_origin_repository(repo_root, setup=None, env=None, parity=None):
    return _fg_call("origin_repository", lambda x: forge.origin_repository(Path(x(repo_root))), setup, env, parity)


def forge_under(path, parent):
    return _fg_call("under", lambda x: forge._under(Path(path), Path(parent)))


def forge_world_writable(path, setup=None, parity=None):
    return _fg_call("world_writable", lambda x: forge._world_writable(Path(x(path))), setup, None, parity)


def forge_temp_roots(setup=None, env=None, parity=None):
    """`_temp_roots()` iterates a set of str (hash order, DIV-HASH-SEED-ORDER): answered sorted,
    after the paths are written with their tokens (so the order does not depend on where the run is)."""
    out = _fg_call("temp_roots", lambda x: [str(p) for p in forge._temp_roots()], setup, env, parity)
    if "result" in out:
        out["result"] = sorted(out["result"])
    return out


def forge_worktree_roots(repo_root, setup=None, env=None, parity=None):
    return _fg_call("worktree_roots", lambda x: [str(p) for p in forge._worktree_roots(Path(x(repo_root)))],
                    setup, env, parity)


def forge_resolve_gh(repo_root, setup=None, env=None, parity=None):
    return _fg_call("resolve_gh", lambda x: forge.resolve_gh(Path(x(repo_root))), setup, env, parity)


def forge_default_run(argv, timeout, setup=None, env=None, parity=None):
    return _fg_call("default_run", lambda x: forge._default_run(x(argv), timeout), setup, env, parity)


def forge_check_state(entry):
    return _fg_call("check_state", lambda x: forge._check_state(entry))


def forge_check_time(value):
    return _fg_call("check_time", lambda x: _fg_instant(forge._check_time(value)))


def forge_check_identity(entry):
    return _fg_call("check_identity", lambda x: list(forge._check_identity(entry)))


def forge_standing_state(group):
    return _fg_call("standing_state", lambda x: forge._standing_state(group))


def forge_checks(rollup):
    return _fg_call("checks", lambda x: forge._checks(rollup))


def forge_derive(record, owner_type=None):
    return _fg_call("derive", lambda x: forge._derive(record, owner_type))


def forge_parse_forge_raw(raw, repository, queried_commit, owner_type=None):
    return _fg_call("parse_forge_raw", lambda x: forge.parse_forge_raw(raw, repository, queried_commit, owner_type))


def forge_owner_argv(repository, *gh_path):
    return _fg_call("owner_argv", lambda x: forge.owner_argv(repository, *gh_path))


def forge_parse_owner_raw(raw):
    return _fg_call("parse_owner_raw", lambda x: forge.parse_owner_raw(raw))


def forge_query_forge_pr_facts(repo_root, queried_commit, run=None, resolve=None, setup=None, env=None,
                               parity=None):
    """`run`: null for `_default_run`, or {"stdout": str} for a canned run that also reports the argv
    and timeout it was given. The first call answers `stdout`; a later one (the owner-type query)
    raises `ForgeUnavailableError(owner_fails)` when that is given, else answers `owner_stdout`
    when given, else `stdout`. `resolve`: null for `resolve_gh`, or the {path, sha256} to answer."""
    seen = []

    def canned(argv, timeout):
        first = not seen
        seen.append({"argv": list(argv), "timeout": timeout})
        if first:
            return run["stdout"]
        if "owner_fails" in run:
            raise forge.ForgeUnavailableError(run["owner_fails"])
        return run.get("owner_stdout", run["stdout"])

    def call(x):
        kwargs = {}
        if run is not None:
            kwargs["run"] = canned
        if resolve is not None:
            kwargs["resolve"] = lambda root: x(resolve)
        return forge.query_forge_pr_facts(Path(x(repo_root)), queried_commit, **kwargs)

    extra = (lambda: {"runs": seen}) if run is not None else None
    return _fg_call("query_forge_pr_facts", call, setup, env, parity, extra)
