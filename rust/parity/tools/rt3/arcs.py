#!/usr/bin/env python3
"""Measure frozen RT3 body lines and branches with CPython sys.monitoring.

Usage: arcs.py CASESDIR SCRATCH OUT.json
"""

import json
import os
from pathlib import Path
import sys
import tempfile
from types import CodeType

PARITY = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
from oracle import frozen_scripts  # noqa: E402

sys.path[:0] = [str(PARITY / "adapters"), str(frozen_scripts())]
import parity as harness  # noqa: E402
import workflow_retention as rt  # noqa: E402
from wrappers.rt3 import rt3_main  # noqa: E402


SHARED = [
    rt._refuse, rt._stray_message, rt._stray_io, rt._leave_step, rt._entry_error,
    rt._chain_parts, rt._unsafe_component, rt._walk_chain, rt._lstat_raw, rt._lstat_at,
    rt._git_tracked, rt._underneath, rt._fsync, rt._remove_quietly, rt._check_id,
    rt._select_destination, rt._select_finished, rt._lstat_at_path, rt._is_real_dir, rt._scan,
]
ARCHIVE = [
    rt._index_unsafe, rt._index_ids, rt._open_index, rt._judge_archive_side,
    rt.archive_item.__wrapped__, rt._apply, rt._undo,
]
REMOVE = [
    rt._same_device, rt._bad_archive, rt._mismatch, rt._stopped, rt._remove_tree,
    rt._drop_container, rt._restore, rt._open_removing, rt._judge_removal_archive,
    rt._leftover_note, rt._before_the_rename, rt._has_leftover, rt._add_leftover_note,
    rt._select_removal, rt.remove_item.__wrapped__, rt._flow,
]
PRUNE = [
    rt._seen_by_report, rt._prune_select, rt._unchanged, rt._unexaminable,
    rt._check_unchanged, rt._stop_after, rt._prune_delete, rt.prune_archives.__wrapped__,
]
CLI = [rt.render_archive_text, rt.render_remove_text, rt.render_prune_text, rt._parse, rt.main]


def codes_of(code):
    yield code
    for inner in code.co_consts:
        if isinstance(inner, CodeType):
            yield from codes_of(inner)


def identity(code):
    return f"{code.co_qualname}:{code.co_firstlineno}"


def run(case, scratch, hits):
    with tempfile.TemporaryDirectory(prefix="rt3-arcs-", dir=scratch) as name:
        tmp = Path(name)
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").touch()
        env = harness.hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
        if (case.dir / "input").is_dir():
            harness.materialise_tree(case.dir / "input", cwd)
        harness.apply_chmod(case, cwd)
        old_dir, old_env = os.getcwd(), dict(os.environ)
        try:
            os.chdir(cwd)
            os.environ.clear()
            os.environ.update(env)
            hits.clear()
            rt3_main(*case.spec["args"])
            return sorted(hits)
        finally:
            os.chdir(old_dir)
            os.environ.clear()
            os.environ.update(old_env)
            harness.restore_permissions(tmp)


def summary(group, seen):
    totals = [0, 0, 0, 0]
    for code in sorted(group, key=identity):
        label = identity(code)
        possible = {line for _, _, line in code.co_lines()
                    if line is not None and line != code.co_firstlineno}
        branches = {(start, end) for start, left, right in code.co_branches() for end in (left, right)}
        missing = sorted(line for line in possible if ("line", label, line) not in seen)
        absent = sorted(arc for arc in branches if ("arc", label, *arc) not in seen)
        lines, arcs = len(possible) - len(missing), len(branches) - len(absent)
        sites = {offset: line for start, end, line in code.co_lines() for offset in range(start, end, 2)}
        print(f"{label} {lines}/{len(possible)} lines, {arcs}/{len(branches)} arcs"
              f" | lines {missing} | arcs {[(start, end, sites.get(start)) for start, end in absent]}")
        for i, count in enumerate((lines, len(possible), arcs, len(branches))):
            totals[i] += count
    return totals


def main():
    cases_dir, scratch, out = map(Path, sys.argv[1:])
    groups = {name: {code for fn in functions for code in codes_of(fn.__code__)}
              for name, functions in (("shared", SHARED), ("archive", ARCHIVE),
                                      ("remove", REMOVE), ("prune", PRUNE), ("cli", CLI))}
    codes = {code: identity(code) for group in groups.values() for code in group}
    monitor = sys.monitoring
    tool = monitor.COVERAGE_ID
    events = monitor.events
    hits = set()

    def hit_line(code, line):
        hits.add(("line", codes[code], line))

    def hit_arc(code, start, end):
        hits.add(("arc", codes[code], start, end))

    def hit_raise(code, _offset, exc):
        if code in codes:
            hits.add(("raise", codes[code], type(exc).__name__))

    monitor.use_tool_id(tool, "rt3-arcs")
    monitor.register_callback(tool, events.LINE, hit_line)
    monitor.register_callback(tool, events.BRANCH_LEFT, hit_arc)
    monitor.register_callback(tool, events.BRANCH_RIGHT, hit_arc)
    monitor.register_callback(tool, events.RAISE, hit_raise)
    monitor.set_events(tool, events.RAISE)
    for code in codes:
        monitor.set_local_events(tool, code, events.LINE | events.BRANCH_LEFT | events.BRANCH_RIGHT)
    rows = {case.id: run(case, scratch, hits) for case in harness.discover(cases_dir)
            if case.id.startswith("rt3-") and case.kind == "function"}
    out.write_text(json.dumps(rows, indent=2) + "\n")

    seen = {tuple(hit) for case_hits in rows.values() for hit in case_hits}
    for group, group_codes in groups.items():
        lines, total_lines, arcs, total_arcs = summary(group_codes, seen)
        print(f"{group}: {len(rows)} cases, {lines}/{total_lines} body lines, {arcs}/{total_arcs} branch arcs")


if __name__ == "__main__":
    main()
