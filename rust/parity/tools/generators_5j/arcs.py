#!/usr/bin/env python3
"""Per-case Python branch arcs (sys.monitoring: branch directions, line hits, raise sites by
exception class and message template) of the functions slice 5j ports, plus the json.dumps
outcome of the result, over the `ps5j-*` cases of CASESDIR. Each case runs in its own temp cwd
(under TMPDIR: set it outside the repository) with its repo fixture, under the harness's hermetic
git environment. Writes {case id: [arcs]} to OUT.json and prints the number of distinct arcs.
Reads the frozen `scripts/` (the parity oracle).
Usage: arcs.py CASESDIR OUT.json [--cases-from FILE]"""
import importlib, json, os, pathlib, re, shutil, sys, tempfile
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_state as ws
import workflow_backlog as wb
import parity_wrappers as w
import parity as harness

NAMES = """build_activated_config build_rolled_back_config render_registry_markdown generate_registry generate_mapping
_implementation_stage_default _classify_declared_backlog generate_artifacts_declarations""".split()
BACKLOG = "declared_paths load_declaration _config_backlog path_problem protected_conflicts _conflict_error".split()
FUNCS = [getattr(ws, n) for n in NAMES] + [getattr(wb, n) for n in BACKLOG]
CODES = {f.__code__: f.__code__.co_qualname for f in FUNCS}
mon = sys.monitoring
T = mon.COVERAGE_ID
mon.use_tool_id(T, "arcs")
cur = set()


def tmpl(e):
    t = re.sub(r"'[^']*'", "''", str(e))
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
mon.set_events(T, ev.BRANCH_LEFT | ev.BRANCH_RIGHT | ev.LINE | ev.RAISE)


def resolve(dotted):
    mod, _, name = dotted.rpartition(".")
    return getattr(importlib.import_module(mod), name)


def main():
    only = None
    if "--cases-from" in sys.argv:
        only = set(pathlib.Path(sys.argv[sys.argv.index("--cases-from") + 1]).read_text().split())
    out = {}
    start = os.getcwd()
    saved_env = dict(os.environ)
    for d in sorted(pathlib.Path(sys.argv[1]).glob("ps5j-*")):
        if only is not None and d.name not in only:
            continue
        c = json.loads((d / "case.json").read_text())
        f = resolve(c["function"]["python"])
        tmp = pathlib.Path(tempfile.mkdtemp(prefix="arcs-"))
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir(); cwd.mkdir()
        (home / "empty-gitconfig").write_bytes(b"")
        env = {
            "PATH": saved_env.get("PATH", "/usr/bin:/bin"), "HOME": str(home), "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8",
            "TZ": "UTC", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": str(home / "empty-gitconfig"),
            "GIT_AUTHOR_NAME": "Parity", "GIT_AUTHOR_EMAIL": "parity@example.invalid",
            "GIT_COMMITTER_NAME": "Parity", "GIT_COMMITTER_EMAIL": "parity@example.invalid",
            "GIT_AUTHOR_DATE": harness.FIXED_DATE, "GIT_COMMITTER_DATE": harness.FIXED_DATE,
            "GIT_TERMINAL_PROMPT": "0", "GIT_CEILING_DIRECTORIES": str(tmp),
        }
        if c.get("cwd_tree"):
            harness.materialise_tree(d / "input", cwd)  # decodes the stored names (Refactor B2)
        if c.get("chmod"):
            for rel, mode in sorted(c["chmod"].items(), key=lambda kv: -len(kv[0])):
                os.chmod(cwd / rel, int(mode, 8))
        os.environ.clear(); os.environ.update(env)
        os.chdir(cwd)
        cur.clear()
        try:
            r = f(*c["args"], **c["kwargs"])
            try:
                json.dumps(r, sort_keys=True)
            except Exception as e:
                cur.add("D %s %s" % (type(e).__name__, tmpl(e)))
        except Exception:
            pass
        finally:
            os.chdir(start)
            os.environ.clear(); os.environ.update(saved_env)
            for root, dirs, files in os.walk(tmp):
                for name in dirs:
                    os.chmod(os.path.join(root, name), 0o700)
            shutil.rmtree(tmp)
        out[c["id"]] = sorted(cur)
    pathlib.Path(sys.argv[2]).write_text(json.dumps(out))
    allarcs = set(a for v in out.values() for a in v)
    print(len(out), "cases", len(allarcs), "arcs")


main()
