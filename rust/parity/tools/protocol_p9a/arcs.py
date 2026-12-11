#!/usr/bin/env python3
"""Measure branch, line and raise arcs of the frozen Python on the P9a corpus (full or kept): the
reconcile functions of slice P6, the `next-action` engine and the catalogue's row predicates. The
cases are the `protocol-p9a-*` cases and the `protocol-p6-*` pair cases P9a adds (`--prefix`)."""

import argparse
from contextlib import redirect_stderr
from io import StringIO
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "protocol_p6"))
from common import gp, harness, in_directory, protocol, wrappers  # noqa: E402  (slice P6's)

FUNCTIONS = (protocol.read_decision, protocol.validate_decision, protocol._same_phase_proof,
             protocol._reconcile_result, protocol.reconcile, protocol.op_reconcile, protocol.edge_is_legal,
             protocol.decide, protocol.evaluate_catalogue, protocol.op_next_action,
             *(row.predicate for row in protocol.CATALOGUE))


def _materialise(src, dst):
    """The harness's materialiser: `src` copied into `dst` with the stored names decoded."""
    import os as _os
    import sys as _sys
    _sys.path.insert(0, _os.path.dirname(_os.path.dirname(_os.path.dirname(_os.path.abspath(__file__)))))
    import parity as _parity
    _parity.materialise_tree(src, dst)


def code_objects(code):
    yield code
    for nested in code.co_consts:
        if hasattr(nested, "co_code"):
            yield from code_objects(nested)


def measure(cases, kept=None, prefixes=("protocol-p9a-",)):
    names = {code: f"{f.__name__}:{code.co_firstlineno}:{code.co_name}"
             for f in FUNCTIONS for code in code_objects(f.__code__)}
    mon = sys.monitoring
    tool = mon.COVERAGE_ID
    events = mon.events
    mon.use_tool_id(tool, "protocol-p9a-arcs")
    found = set()

    def track(kind):
        def hit(code, *data):
            if code not in names:
                return mon.DISABLE
            found.add(f"{kind} {names[code]} {' '.join(map(str, data))}")
        return hit

    def raised(code, offset, exc):
        if code in names:
            template = re.sub(r"'(?:[^'\\]|\\.)*'", "''", str(exc))
            template = re.sub(r"[a-f0-9]{40,64}", "SHA", template)
            template = re.sub(r"\d+", "N", template)
            found.add(f"R {names[code]} {offset} {type(exc).__name__} {template}")

    for event, callback in (
        (events.BRANCH_LEFT, track("B")), (events.BRANCH_RIGHT, track("B")),
        (events.LINE, track("L")), (events.RAISE, raised),
    ):
        mon.register_callback(tool, event, callback)
    arcs = {}
    saved_env = dict(os.environ)
    try:
        for directory in sorted(d for d in cases.iterdir() if d.name.startswith(prefixes)):
            case = harness.Case(directory)
            if kept is not None and case.id not in kept:
                continue
            with tempfile.TemporaryDirectory(prefix="p9a-arcs-") as tmp:
                root = Path(tmp)
                cwd, home = root / "cwd", root / "home"
                cwd.mkdir()
                home.mkdir()
                if case.cwd_tree:
                    _materialise(directory / "input", cwd)
                env = harness.hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": str(root), "TMPDIR": tmp})
                labels = None
                if case.repo:
                    labels = harness.sha_labels(harness.build_repo(case.id, case.repo, cwd, env))
                harness.apply_chmod(case, cwd)
                try:
                    os.environ.clear()
                    os.environ.update(env)
                    gp.clear_caches()
                    found.clear()
                    with in_directory(cwd):
                        mon.set_events(tool, events.BRANCH_LEFT | events.BRANCH_RIGHT | events.LINE | events.RAISE)
                        try:
                            if case.kind == "cli":
                                with redirect_stderr(StringIO()):
                                    protocol.run(case.spec["argv"]["python"][2:])
                            else:
                                module, name = case.spec["function"]["python"].split(".")
                                func = getattr(wrappers if module == "parity_wrappers" else protocol, name)
                                func(*harness.substitute_shas(case.spec["args"], labels),
                                     **harness.substitute_shas(case.spec["kwargs"], labels))
                        except Exception:
                            pass
                        finally:
                            mon.set_events(tool, 0)
                            mon.restart_events()
                    arcs[case.id] = sorted(found)
                finally:
                    os.environ.clear()
                    os.environ.update(saved_env)
                    harness.restore_permissions(root)
    finally:
        mon.free_tool_id(tool)
    return arcs


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cases", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--kept", type=Path)
    parser.add_argument("--prefix", action="append", help="case id prefixes (default protocol-p9a-)")
    args = parser.parse_args()
    arcs = measure(args.cases, set(args.kept.read_text().splitlines()) if args.kept else None,
                   tuple(args.prefix or ("protocol-p9a-",)))
    all_arcs = set().union(*map(set, arcs.values()))
    args.out.write_text(json.dumps(arcs, indent=2) + "\n")
    print(f"{len(arcs)} cases, {len(all_arcs)} arcs", {k: sum(a.startswith(k) for a in all_arcs) for k in "BLR"})
