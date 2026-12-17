#!/usr/bin/env python3
"""Measure frozen BK1 Python lines and branch directions with sys.monitoring.

Usage: arcs.py CASESDIR SCRATCH OUT.json
Run with CPython 3.14 and the pinned oracle in the local cache.
"""
import dis
import importlib
import json
import os
import pathlib
import re
import shutil
import sys
import tempfile
from types import CodeType

REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_backlog as backlog  # noqa: E402
import parity as harness  # noqa: E402

NAMES = """parse_backlog_bytes parse_backlog _bad_char _char_name _scan_quoted
_check_plain _check_tail _parse_scalar _parse_int _parse_flow_list _split_key
path_problem _detail_problem _find_cycle validate_backlog parse_and_validate
select_next _status_of _waiting_on _summary set_status_text _value_span
render_roadmap _escape_title""".split()


def codes(code):
    yield code
    for constant in code.co_consts:
        if isinstance(constant, CodeType):
            yield from codes(constant)


FUNCS = [getattr(backlog, name) for name in NAMES]
FUNCS += [backlog.BacklogError.__init__, backlog.BacklogFormatError.__init__]
CODES = {code: f"{code.co_qualname}@{code.co_firstlineno}"
         for fn in FUNCS for code in codes(fn.__code__)}
mon = sys.monitoring
T = mon.COVERAGE_ID
mon.use_tool_id(T, "bk1-arcs")
cur = set()


def tmpl(e):
    return re.sub(r"\d+", "N", re.sub(r"'[^']*'", "''", str(e)))[:80]


def branch_left(code, off, dest):
    if code in CODES:
        cur.add("B %s %d L" % (CODES[code], off))
        return None
    return mon.DISABLE


def branch_right(code, off, dest):
    if code in CODES:
        cur.add("B %s %d R" % (CODES[code], off))
        return None
    return mon.DISABLE


def line(code, ln):
    if code in CODES:
        cur.add("L %s %d" % (CODES[code], ln))
        return None
    return mon.DISABLE


def raised(code, off, exc):
    if code in CODES:
        cur.add("R %s %s %s" % (CODES[code], type(exc).__name__, tmpl(exc)))
    return None


ev = mon.events
mon.register_callback(T, ev.BRANCH_LEFT, branch_left)
mon.register_callback(T, ev.BRANCH_RIGHT, branch_right)
mon.register_callback(T, ev.LINE, line)
mon.register_callback(T, ev.RAISE, raised)
mon.set_events(T, ev.BRANCH_LEFT | ev.BRANCH_RIGHT | ev.LINE | ev.RAISE)


def resolve(dotted):
    mod, _, name = dotted.rpartition(".")
    return getattr(importlib.import_module(mod), name)


def body_lines(code):
    return {ln for _, _, ln in code.co_lines() if ln is not None} - {code.co_firstlineno}


def main():
    cases_dir, scratch, out_path = sys.argv[1], pathlib.Path(sys.argv[2]), sys.argv[3]
    scratch.mkdir(parents=True, exist_ok=True)
    cases = [c for c in harness.discover(cases_dir) if c.id.startswith("bk1-")]
    out = {}
    start = os.getcwd()
    saved_env = dict(os.environ)
    for case in cases:
        tmp = pathlib.Path(tempfile.mkdtemp(prefix="arcs-", dir=scratch))
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").write_bytes(b"")
        if case.cwd_tree and (case.dir / "input").is_dir():
            harness.materialise_tree(case.dir / "input", cwd)
        env = harness.hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
        raw = json.loads((case.dir / "case.json").read_text())
        args, kwargs = raw.get("args", []), raw.get("kwargs", {})
        if case.repo is not None:
            labels = harness.sha_labels(harness.build_repo(case.id, case.repo, cwd, env))
            args, kwargs = harness.substitute_shas(args, labels), harness.substitute_shas(kwargs, labels)
        harness.apply_chmod(case, cwd)
        f = resolve(raw["function"]["python"])
        os.environ.clear()
        os.environ.update(env)
        os.chdir(cwd)
        cur.clear()
        try:
            f(*args, **kwargs)
        except Exception:  # noqa: BLE001
            pass
        finally:
            os.chdir(start)
            os.environ.clear()
            os.environ.update(saved_env)
            harness.restore_permissions(tmp)
            shutil.rmtree(tmp, ignore_errors=True)
        out[case.id] = sorted(cur)
    pathlib.Path(out_path).write_text(json.dumps(out, indent=0, sort_keys=True))
    seen = set(a for v in out.values() for a in v)
    print(len(out), "cases,", len(seen), "observations")
    branches = {a for a in seen if a.startswith("B ")}
    sites = {a.rsplit(" ", 1)[0] for a in branches}
    print(len(branches), "branch directions,", len(sites), "sites,",
          2 * len(sites) - len(branches), "one-way sites")
    for code, q in CODES.items():
        lines = {int(a.split()[2]) for a in seen if a.startswith("L %s " % q)}
        missing = sorted(body_lines(code) - lines)
        sites = {}
        for a in seen:
            if a.startswith("B %s " % q):
                _, _, off, d = a.split()
                sites.setdefault(int(off), set()).add(d)
        source_lines = {i.offset: i.positions.lineno for i in dis.get_instructions(code)}
        one_way = sorted((o, source_lines.get(o)) for o, d in sites.items() if len(d) == 1)
        raises = {a.split(" ", 2)[2] for a in seen if a.startswith("R %s " % q)}
        print(f"{q}: {len(missing)} missed lines {missing}; {len(sites)} branch sites,"
              f" one-way at {one_way}; {len(raises)} raise kinds")


if __name__ == "__main__":
    main()
