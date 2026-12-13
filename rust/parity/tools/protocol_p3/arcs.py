#!/usr/bin/env python3
"""Per-case Python branch arcs (sys.monitoring: branch directions, line hits, raise sites by
exception class and message template, and the `json.dumps` outcome of the result) of the
functions slice P3 ports, over the `protocol-p3-*` cases of CASESDIR: the ten functions and every
code object nested in them (the verify lambda of `prove_checkpoint_completions`, the generator
expressions of `op_verify` and `_default_version_check`). Each case runs in process, in its own
temporary working directory under TMPDIR, built as the harness builds it (input/ tree, repository
fixture, `{{sha:...}}` placeholders, chmod map) under the harness's hermetic git environment.
Writes {case id: [arcs]} to OUT.json and prints the number of distinct arcs. Reads the frozen
`scripts/` (the parity oracle). Run it under the D-013 memory cap.
Usage: arcs.py CASESDIR OUT.json"""
import importlib, json, os, pathlib, re, shutil, sys, tempfile
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_state as ws  # noqa: E402
import workflow_gate_policy as gp  # noqa: E402
import parity_wrappers as w  # noqa: E402,F401
import parity as harness  # noqa: E402

ROOTS = [p.read_state_and_config, p.load_valid_state, p._check, p._default_version_check, p._refusal_detail,
         p._is_check_refusal, p._checkpoint_start_descendant, p.prove_checkpoint_completions, p.op_verify,
         ws.validate_review_round_counts]


def nested(code):
    yield code
    for const in code.co_consts:
        if hasattr(const, "co_code"):
            yield from nested(const)


CODES = {}
for f in ROOTS:
    for code in nested(f.__code__):
        CODES[code] = code.co_qualname + ("#%d" % code.co_firstlineno if code is not f.__code__ else "")
mon = sys.monitoring
T = mon.COVERAGE_ID
mon.use_tool_id(T, "arcs")
cur = set()


def tmpl(e):
    t = re.sub(r"'[^']*'", "''", str(e))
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


def resolve(dotted):
    mod, _, name = dotted.rpartition(".")
    return getattr(importlib.import_module(mod), name)


out = {}
start = os.getcwd()
saved_env = dict(os.environ)
for d in sorted(pathlib.Path(sys.argv[1]).glob("protocol-p3-*")):
    case = harness.Case(d)
    c = json.loads((d / "case.json").read_text())
    f = resolve(c["function"]["python"])
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="arcs-"))
    home, cwd = tmp / "home", tmp / "cwd"
    home.mkdir()
    cwd.mkdir()
    (home / "empty-gitconfig").write_bytes(b"")
    if c.get("cwd_tree") and (d / "input").is_dir():
        harness.materialise_tree(d / "input", cwd)  # decodes the stored names (Refactor B2)
    env = harness.hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
    args, kwargs = c["args"], c["kwargs"]
    if case.repo is not None:
        labels = harness.sha_labels(harness.build_repo(case.id, case.repo, cwd, env))
        args, kwargs = harness.substitute_shas(args, labels), harness.substitute_shas(kwargs, labels)
    harness.apply_chmod(case, cwd)
    os.environ.clear()
    os.environ.update(env)
    os.chdir(cwd)
    gp.clear_caches()  # keyed by str(repo_root), which is "." in every case
    cur.clear()
    mon.set_events(T, ev.BRANCH_LEFT | ev.BRANCH_RIGHT | ev.LINE | ev.RAISE)
    try:
        r = f(*args, **kwargs)
        try:
            json.dumps(r, sort_keys=True)
        except Exception as e:
            cur.add("D %s %s" % (type(e).__name__, tmpl(e)))
    except Exception:
        pass
    finally:
        mon.set_events(T, 0)
        mon.restart_events()
        os.chdir(start)
        os.environ.clear()
        os.environ.update(saved_env)
        harness.restore_permissions(tmp)
        shutil.rmtree(tmp, ignore_errors=True)
    out[c["id"]] = sorted(cur)
pathlib.Path(sys.argv[2]).write_text(json.dumps(out))
allarcs = set(a for v in out.values() for a in v)
print(len(out), "cases", len(allarcs), "arcs")
