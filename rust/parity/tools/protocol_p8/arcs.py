#!/usr/bin/env python3
"""Per-case Python arcs (sys.monitoring: branch directions, line hits, raise sites by exception
class and message template) of the functions slice P8 ports (`_Parser.__init__`, `_Parser.error`,
`_global_parser`, `_parser`, `envelope`, `exit_code_for`, `_operation_hint`, `run`, `main`, prefixed
`P`) and of every function of the stdlib `argparse` module they drive (prefixed `A`), over the
`protocol-p8-*` cases of CASESDIR. Each case runs in process: `main(argv)` with stdout and stderr
captured, in its own temporary working directory under TMPDIR built as the harness builds it
(input/ tree, repository fixture, chmod map, hermetic git environment); a case wrapped in
`sh -c` runs with its working directory removed, or with `$PWD` substituted. Writes
{case id: [arcs]} to OUT.json and prints the number of distinct arcs of each prefix. Reads the
frozen `scripts/` (the parity oracle). Run it under the D-013 memory cap.
Usage: arcs.py CASESDIR OUT.json"""
import argparse
import contextlib
import io
import json
import os
import pathlib
import re
import shlex
import shutil
import sys
import tempfile

REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_gate_policy as gp  # noqa: E402
import parity as harness  # noqa: E402

ROOTS = [p._Parser.__init__, p._Parser.error, p._global_parser, p._parser, p.envelope, p.exit_code_for,
         p._operation_hint, p.run, p.main]


def nested(code):
    yield code
    for const in code.co_consts:
        if hasattr(const, "co_code"):
            yield from nested(const)


CODES = {}
for f in ROOTS:
    for code in nested(f.__code__):
        CODES[code] = "P " + code.co_qualname
for name, obj in vars(argparse).items():
    funcs = []
    if isinstance(obj, type) and obj.__module__ == "argparse":
        funcs = [v for v in vars(obj).values() if hasattr(v, "__code__")]
    elif hasattr(obj, "__code__") and getattr(obj, "__module__", None) == "argparse":
        funcs = [obj]
    for fn in funcs:
        for code in nested(fn.__code__):
            CODES.setdefault(code, "A " + code.co_qualname)
mon = sys.monitoring
T = mon.COVERAGE_ID
mon.use_tool_id(T, "arcs")
cur = set()
CURTMP = [""]


def tmpl(e):
    t = str(e).replace(CURTMP[0], "TMP") if CURTMP[0] else str(e)
    t = re.sub(r"'[^']*'", "''", t)
    t = re.sub(r"[0-9a-f]{40}", "SHA", t)
    return re.sub(r"\d+", "N", t)


def branch(code, off, dest):
    if code in CODES:
        cur.add("B %s %d>%d" % (CODES[code], off, dest))
        return None
    return mon.DISABLE


def line(code, ln):
    if code in CODES:
        cur.add("L %s %d" % (CODES[code], ln))
        return None
    return mon.DISABLE


def raised(code, off, exc):
    if code in CODES:
        cur.add("R %s %d %s %s" % (CODES[code], off, type(exc).__name__, tmpl(exc)))
    return None


ev = mon.events
mon.register_callback(T, ev.BRANCH_LEFT, branch)
mon.register_callback(T, ev.BRANCH_RIGHT, branch)
mon.register_callback(T, ev.LINE, line)
mon.register_callback(T, ev.RAISE, raised)
SCRIPT = "{WF}/scripts/workflow_protocol.py"


def script_args(argv, cwd):
    """The script's own argv and whether the working directory is removed first."""
    at = argv.index(SCRIPT)
    rest = list(argv[at + 1:])
    if argv[0] == "sh" and "rmdir ../gone" in argv[2]:
        return rest, True
    if argv[0] == "sh":  # exec "$@" --repo-root "$PWD/<rel>" <op args>
        tail = shlex.split(argv[2].replace('"$PWD', '"' + str(cwd)))[2:]
        return tail, False
    return rest, False


out = {}
mismatched = []
start = os.getcwd()
saved_env = dict(os.environ)
for d in sorted(pathlib.Path(sys.argv[1]).glob("protocol-p8-*")):
    case = harness.Case(d)
    c = json.loads((d / "case.json").read_text())
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="arcs-"))
    CURTMP[0] = str(tmp)
    home, cwd = tmp / "home", tmp / "cwd"
    home.mkdir()
    cwd.mkdir()
    (home / "empty-gitconfig").write_bytes(b"")
    if c.get("cwd_tree") and (d / "input").is_dir():
        harness.materialise_tree(d / "input", cwd)  # decodes the stored names (Refactor B2)
    env = harness.hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
    if case.repo is not None:
        harness.build_repo(case.id, case.repo, cwd, env)
    harness.apply_chmod(case, cwd)
    argv, gone = script_args(c["argv"]["python"], cwd)
    os.environ.clear()
    os.environ.update(env)
    os.chdir(cwd)
    if gone:
        os.mkdir("gone")
        os.chdir("gone")
        os.rmdir("../gone")
    gp.clear_caches()
    cur.clear()
    sink_out, sink_err = io.StringIO(), io.StringIO()
    mon.set_events(T, ev.BRANCH_LEFT | ev.BRANCH_RIGHT | ev.LINE | ev.RAISE)
    try:
        with contextlib.redirect_stdout(sink_out), contextlib.redirect_stderr(sink_err):
            p.main(argv)
    except Exception as e:
        cur.add("X %s %s" % (type(e).__name__, tmpl(e)))
    finally:
        mon.set_events(T, 0)
        mon.restart_events()
        os.chdir(start)
        os.environ.clear()
        os.environ.update(saved_env)
        harness.restore_permissions(tmp)
        shutil.rmtree(tmp, ignore_errors=True)
    out[c["id"]] = sorted(cur)
    # fidelity: the in-process stdout is the recorded one (temporary roots aside)
    exp = d / "expected" / "stdout"
    if exp.exists():
        meta = json.loads((d / "expected" / "meta.json").read_text())
        want = exp.read_bytes().decode("utf-8", "surrogateescape")
        if meta.get("root"):
            want = want.replace(meta["root"], "<ROOT>")
        got = sink_out.getvalue().replace(str(tmp), "<ROOT>")
        if got != want:
            mismatched.append(c["id"])
pathlib.Path(sys.argv[2]).write_text(json.dumps(out))
allarcs = set(a for v in out.values() for a in v)
print(len(out), "cases", len(allarcs), "arcs:", sum(1 for a in allarcs if a.split()[1] == "P"), "P,",
      sum(1 for a in allarcs if a.split()[1] == "A"), "A")
print("stdout differs from the recording in", len(mismatched), "cases", mismatched[:10])
