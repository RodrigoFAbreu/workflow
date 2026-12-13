#!/usr/bin/env python3
"""Per-case Python branch arcs (sys.monitoring: branch directions, line hits, raise sites by
exception class and message template) of the eight functions slice 5p ports AND of the helpers
they call (`HELPERS`), plus the json.dumps outcome of the result, over the `ps5p-*` cases of
CASESDIR. Each case runs in its own temp cwd (under TMPDIR: set it outside the repository) with its
repo fixture built by the harness's own builder, under the harness's hermetic git environment, with
the gate-policy caches cleared. Writes {case id: [arcs]} to OUT.json and prints the number of
distinct arcs of the ported functions and of the helpers; `--report` also prints, for the ported
functions, every statement line never hit and every branch that never goes one of its two ways.
Reads the frozen `scripts/` (the parity oracle).
Usage: arcs.py CASESDIR OUT.json [--cases-from FILE] [--report]"""
import dis, importlib, json, os, pathlib, re, shutil, sys, tempfile
REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_state as ws
import workflow_gate_policy as gp
import workflow_fingerprint as fp
import parity_wrappers as w
import parity as harness

PORTED = [(ws, n) for n in """local_review_audit _policy_ledger_inputs build_policy_evidence
build_policy_approval_record assert_policy_still_satisfied gate_satisfied_by_trailer
create_remediation_child_work_item mark_pr_key_applied""".split()]
HELPERS = [(ws, n) for n in """review_stage_audit review_stage_gate_context resolve_policy_approval_basis
build_approval_record validate_approval_record assert_default_admits_new_work_item validate_governing_version
default_work_item validate_work_item_kind""".split()] + [(gp, n) for n in """gate_evidence_of
empty_gate_evidence ledger_entry_sha256 canonical_bytes evaluate_gate _review_gate_inputs
_review_gate_requirements distinct_reviewer_models reviewer_family gate_mode""".split()] + [
    (fp, n) for n in """validate_work_item_id validate_work_item_type artifacts_path_for_work_item
parse_feedback_reviewer_model""".split()]


def codes(code):
    """`code` and the code objects nested in it (comprehensions, lambdas)."""
    yield code
    for const in code.co_consts:
        if hasattr(const, "co_code"):
            yield from codes(const)


def unwrap(mod, name):
    f = getattr(mod, name)
    return getattr(f, "__wrapped__", f)


CODES = {}
for group, table in (("P", PORTED), ("H", HELPERS)):
    for mod, n in table:
        for c in codes(unwrap(mod, n).__code__):
            CODES[c] = (group, c.co_qualname)
mon = sys.monitoring
T = mon.COVERAGE_ID
mon.use_tool_id(T, "arcs")
cur = set()


def tmpl(e):
    t = re.sub(r"'[^']*'", "''", str(e))
    return re.sub(r"\d+", "N", t)


def branch(code, off, dest):
    if code in CODES:
        cur.add("B%s %s %d>%d" % (CODES[code][0], CODES[code][1], off, dest))
        return None
    return mon.DISABLE


def line(code, ln):
    if code in CODES:
        cur.add("L%s %s %d" % (CODES[code][0], CODES[code][1], ln))
        return None
    return mon.DISABLE


def raised(code, off, exc):
    if code in CODES:
        cur.add("R%s %s %d %s %s" % (CODES[code][0], CODES[code][1], off, type(exc).__name__, tmpl(exc)))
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


def report(out):
    """Statement lines never hit and branches not taken both ways, of the ported functions."""
    seen = set(a for v in out.values() for a in v)
    missing = []
    for mod, n in PORTED:
        for c in codes(unwrap(mod, n).__code__):
            q = c.co_qualname
            lines = {ln for _, _, ln in c.co_lines() if ln is not None and ln != c.co_firstlineno}
            for ln in sorted(lines):
                if "LP %s %d" % (q, ln) not in seen:
                    missing.append("line %s %d" % (q, ln))
            for src, left, right in c.co_branches():
                for dest, way in ((left, "left"), (right, "right")):
                    if "BP %s %d>%d" % (q, src, dest) not in seen:
                        missing.append("branch %s %d %s" % (q, src, way))
    return missing


def main():
    only = None
    if "--cases-from" in sys.argv:
        only = set(pathlib.Path(sys.argv[sys.argv.index("--cases-from") + 1]).read_text().split())
    out = {}
    start = os.getcwd()
    saved_env = dict(os.environ)
    for d in sorted(pathlib.Path(sys.argv[1]).glob("ps5p-*")):
        if only is not None and d.name not in only:
            continue
        gp.clear_caches()
        tempfile.tempdir = None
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
            "GIT_TERMINAL_PROMPT": "0", "TMPDIR": saved_env.get("TMPDIR", "/tmp"), "GIT_CEILING_DIRECTORIES": str(tmp),
        }
        if c.get("repo") is not None:
            harness.build_repo(c["id"], harness.parse_repo(c["id"], c["repo"]), cwd, env)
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
            shutil.rmtree(tmp)
        out[c["id"]] = sorted(cur)
    pathlib.Path(sys.argv[2]).write_text(json.dumps(out))
    allarcs = set(a for v in out.values() for a in v)
    print(len(out), "cases;", len([a for a in allarcs if a[1:2] == "P" or a.startswith("D")]), "arcs of the ported functions;",
          len([a for a in allarcs if a[1:2] == "H"]), "arcs of the helpers;", len(allarcs), "in all")
    if "--report" in sys.argv:
        missing = report(out)
        print(len(missing), "ported lines or branch ways never reached")
        for m in missing:
            print("  ", m)


main()
