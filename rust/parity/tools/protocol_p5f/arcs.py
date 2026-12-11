#!/usr/bin/env python3
"""Measure Python line, branch and exception arcs for the slice's predicates,
accessors and condition functions (including nested expressions).

Usage: arcs.py CASESDIR OUT.json
"""
import json
import os
import pathlib
import re
import shutil
import sys
import tempfile

import fixture as f
import parity_wrappers as wrappers

ROWS = ("37", "38", "38a", "38b", "38c", "38d", "38e", "38f", "38g", "38h", "38i", "39", "40")
P = f.p
C = P._Context
ROOTS = [
    *(P.ROWS_BY_ID[row].predicate for row in ROWS),
    P._worktree_blob, P._own_registry, P._acceptance_requirements, P._acceptance_base_ok,
    P._acceptance_automatic, P._stored_pr_not_pending, P._pr_external_remedy, P._unmet, P._unmet_text,
    C.call, C.base_commit.fget, C.effective, C.gate_mode, C.gate_evaluation, C.policy_object,
    *(P._fn(name) for name in sorted({
        entry["function"] for row in ROWS for entry in P.CONDITION_CALLS[row]
    })),
    f.ws.discover_functional_checklist_commits, f.ws.registry_completion_status,
    f.ws._load_authoritative_registry_or_none, f.ws._assert_registry_covered_by_current_plan_approval,
    f.fp.resolve_feedback_layout, f.fp.resolve_functional_review_consumed_marker_path,
    f.gp.is_retired_legacy_item, f.gp.gate_evidence_of, f.gp.requires_pr_approved, f.gp.gate_mode,
    f.gp._fact_signature, f.gp._evaluate_acceptance, f.gp._acceptance_registry_requirement,
    f.gp._acceptance_functional, f.gp._acceptance_pr,
]


def _materialise(src, dst):
    """The harness's materialiser: `src` copied into `dst` with the stored names decoded."""
    import os as _os
    import sys as _sys
    _sys.path.insert(0, _os.path.dirname(_os.path.dirname(_os.path.dirname(_os.path.abspath(__file__)))))
    import parity as _parity
    _parity.materialise_tree(src, dst)


def nested(code):
    yield code
    for inner in code.co_consts:
        if hasattr(inner, "co_code"):
            yield from nested(inner)


CODES = {
    code: f"{root.__module__}.{code.co_qualname}:{code.co_firstlineno}"
    for root in ROOTS for code in nested(root.__code__)
}
mon = sys.monitoring
tool = mon.COVERAGE_ID
arcs = set()


def branch(code, off, dest):
    arcs.add(f"B {CODES[code]} {off}>{dest}")


def line(code, number):
    arcs.add(f"L {CODES[code]} {number}")


def raised(code, off, error):
    if code in CODES:
        msg = re.sub(r"'[^']*'", "''", str(error))
        msg = re.sub(r"[0-9a-f]{40,64}", "SHA", msg)
        arcs.add(f"R {CODES[code]} {off} {type(error).__name__} {re.sub(r'[0-9]+', 'N', msg)}")


def trace(case):
    start, saved_env = pathlib.Path.cwd(), dict(os.environ)
    with tempfile.TemporaryDirectory(prefix="arcs-p5f-") as raw:
        tmp = pathlib.Path(raw)
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").touch()
        if case.cwd_tree:
            _materialise(case.dir / "input", cwd)
        env = f.harness.hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": raw})
        labels = f.harness.sha_labels(f.harness.build_repo(case.id, case.repo, cwd, env))
        args = f.harness.substitute_shas(case.spec["args"], labels)
        kwargs = f.harness.substitute_shas(case.spec["kwargs"], labels)
        wrapper = getattr(wrappers, case.spec["function"]["python"].split(".")[-1])
        f.harness.apply_chmod(case, cwd)
        os.environ.clear()
        os.environ.update(env)
        os.chdir(cwd)
        f.gp.clear_caches()
        arcs.clear()
        mon.set_events(tool, mon.events.RAISE)
        for code in CODES:
            mon.set_local_events(tool, code, mon.events.BRANCH_LEFT | mon.events.BRANCH_RIGHT | mon.events.LINE)
        try:
            json.dumps(wrapper(*args, **kwargs), sort_keys=True)
        except Exception:
            pass  # The parity harness records the exception frame.
        finally:
            mon.set_events(tool, 0)
            for code in CODES:
                mon.set_local_events(tool, code, 0)
            os.chdir(start)
            os.environ.clear()
            os.environ.update(saved_env)
            f.harness.restore_permissions(tmp)
        return sorted(arcs)


def main(directory, out):
    mon.use_tool_id(tool, "protocol-p5f-arcs")
    for event, handler in ((mon.events.BRANCH_LEFT, branch), (mon.events.BRANCH_RIGHT, branch),
                           (mon.events.LINE, line), (mon.events.RAISE, raised)):
        mon.register_callback(tool, event, handler)
    cases = map(f.harness.Case, sorted(directory.glob("protocol-p5f-*")))
    collected = {case.id: trace(case) for case in cases if case.kind == "function"}
    out.write_text(json.dumps(collected, sort_keys=True))
    all_arcs = {arc for recorded in collected.values() for arc in recorded}
    print(len(collected), "function cases", len(all_arcs), "arcs",
          {kind: sum(a.startswith(kind + " ") for a in all_arcs) for kind in ("L", "B", "R")})


if __name__ == "__main__":
    main(*map(pathlib.Path, sys.argv[1:]))
