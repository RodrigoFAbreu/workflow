#!/usr/bin/env python3
"""Branch and line coverage of the frozen Python functions slice FG1 ports, over the `fg1-*`
cases of CASESDIR (sys.monitoring: branch directions, line hits, raise sites by exception class).
Each case runs in-process in its own scratch working directory under SCRATCH, built the way the
harness builds a side (input tree, repo fixture, `{{sha:...}}` labels, `chmod`), with the
harness's hermetic environment. The wrappers' patches of `workflow_fingerprint` and `tempfile`
are undone after every case.

Prints, per function, the lines never run and the branch sites taken in one direction only, and
writes {case id: [arcs]} to OUT.json (the input of a trim or a mutant run).
Usage: arcs.py CASESDIR SCRATCH OUT.json"""
import importlib
import json
import os
import pathlib
import re
import shutil
import sys
import tempfile

REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
sys.path[:0] = [str(frozen_scripts()), str(REPO / "rust/parity/adapters"), str(REPO / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_fingerprint as fp  # noqa: E402
import parity as harness  # noqa: E402

NAMES = """write_manifest_with_verified_identifiers write_manifest_with_verified_identifiers_for_work_item
write_manifest_with_verified_identifiers_implementation_stage
write_manifest_with_verified_identifiers_implementation_stage_for_work_item _closing_bundle_generation_check
finalize_bundle_generation finalize_staged_plan_bundle_generation _consumed_plan_review_content_ids_of
_snapshot_pin compute_review_content_manifest_plan_stage_from_pin
compute_review_content_id_plan_stage_from_pin""".split()
FUNCS = [getattr(fp, n) for n in NAMES]
CODES = {f.__code__: f.__code__.co_qualname for f in FUNCS}
mon = sys.monitoring
T = mon.COVERAGE_ID
mon.use_tool_id(T, "fg1-arcs")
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


def body_lines(f):
    import dis
    return sorted({ln for _, _, ln in f.__code__.co_lines() if ln is not None} - {f.__code__.co_firstlineno})


def main():
    cases_dir, scratch, out_path = sys.argv[1], pathlib.Path(sys.argv[2]), sys.argv[3]
    scratch.mkdir(parents=True, exist_ok=True)
    cases = [c for c in harness.discover(cases_dir) if c.id.startswith("fg1-")]
    out = {}
    start = os.getcwd()
    saved_env = dict(os.environ)
    saved = {n: getattr(fp, n) for n in ("os", "uuid", "current_worktree_root_and_head")}
    saved_tmp = (tempfile.tempdir, tempfile._get_candidate_names)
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
            for n, v in saved.items():
                setattr(fp, n, v)
            tempfile.tempdir, tempfile._get_candidate_names = saved_tmp
            harness.restore_permissions(tmp)
            shutil.rmtree(tmp, ignore_errors=True)
        out[case.id] = sorted(cur)
    pathlib.Path(out_path).write_text(json.dumps(out, indent=0, sort_keys=True))
    seen = set(a for v in out.values() for a in v)
    print(len(out), "cases,", len(seen), "arcs")
    for fn in FUNCS:
        q = fn.__code__.co_qualname
        lines = {int(a.split()[2]) for a in seen if a.startswith("L %s " % q)}
        missing = [ln for ln in body_lines(fn) if ln not in lines]
        sites = {}
        for a in seen:
            if a.startswith("B %s " % q):
                _, _, off, d = a.split()
                sites.setdefault(int(off), set()).add(d)
        one_way = sorted(o for o, d in sites.items() if len(d) == 1)
        raises = sorted({a.split(" ", 2)[2] for a in seen if a.startswith("R %s " % q)})
        print("%s: %d lines missed %s; %d branch sites, one-way at offsets %s; %d raise kinds" % (
            q, len(missing), missing, len(sites), one_way, len(raises)))


main()
