#!/usr/bin/env python3
"""Per-case Python branch arcs (sys.monitoring: branch directions, line hits, raise sites by
exception class and message template) of the functions slice 5n ports and of the helpers they
call (`HELPERS`), plus the json.dumps outcome of the result, over the `ps5n-*` cases of CASESDIR. Each case runs in its own temp cwd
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
import tempfile
import parity_wrappers as w
import parity as harness

NAMES = """validate_local_plan_review_preconditions record_local_plan_review
transition_to_awaiting_local_plan_review _plan_review_remedy_rerun assert_plan_review_entry_phase
_plan_review_binding_for_write _assert_not_consumed _plan_amendment_is_open
ensure_plan_review_binding_marker bind_plan_review_bundle withdraw_plan_review
assert_plan_review_withdrawal_allowed validate_local_plan_review_preconditions_bound""".split()
# The helpers those functions call, traced as well: a value-level decision taken in a helper
# (a membership test, an `is None`, a comparison) is a branch of the helper.
HELPERS = """_require_v2_1_plan_review _not_plan_stage_message _plan_review_remedy_withdraw
_plan_review_binding_record _validate_plan_review_binding _consumed_plan_review_content_ids
_validate_consumed_plan_review_content_ids _write_consumed_plan_review_binding _count_review_round
review_round_counts_errors _record_optional_findings merge_optional_findings _ledger_entry
_validate_plan_review_stages _validate_ledger_entry_audit normalize_plan_review_stages
_normalize_plan_review_stage_key assert_plan_review_bundle_bound plan_review_publication_status
verify_plan_review_bundle compute_fresh_plan_review_content_id _plan_review_bundle_id_advisory
check_manual_stage_bundle_id_advisory read_plan_approval_journal plan_approval_journal_path
_load_json""".split()
FP_HELPERS = """parse_optional_findings _optional_finding_label resolve_bundle_dir
read_plan_stage_manifest_fields assert_bundle_not_rejected""".split()


def codes(code):
    """`code` and the code objects nested in it (the list comprehension)."""
    yield code
    for const in code.co_consts:
        if hasattr(const, "co_code"):
            yield from codes(const)


import workflow_fingerprint as fpm
FUNCS = ([getattr(getattr(ws, n), "__wrapped__", getattr(ws, n)) for n in NAMES + HELPERS]
         + [getattr(fpm, n) for n in FP_HELPERS])
CODES = {c: c.co_qualname for f in FUNCS for c in codes(f.__code__)}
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
    candidates = tempfile._get_candidate_names
    for d in sorted(pathlib.Path(sys.argv[1]).glob("ps5n-*")):
        if only is not None and d.name not in only:
            continue
        # the wrappers leave the held-set and a fixed temp root behind (`_g5c_fixed_temp`)
        ws._held_primitives.clear()
        tempfile.tempdir = None
        tempfile._get_candidate_names = candidates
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
