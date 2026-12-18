#!/usr/bin/env python3
"""Measure frozen RT1 lines and branch directions with CPython's sys.monitoring.

Run from any directory as arcs.py CASESDIR SCRATCH OUT.json. Build each case through
the parity harness's fixture helpers, then invoke its wrapper inside this interpreter.
"""
import ast
import inspect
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
import parity_wrappers as wrappers  # noqa: E402
import workflow_retention as rt  # noqa: E402

FUNCTIONS = [
    rt.RetentionError.__init__, rt._Parser.error, rt._iso, rt._load_state, rt._anchor,
    rt._tracked_counts, rt._unreadable, rt._absent, rt._platform_ok, rt._open_review_root,
    rt._can_fail_walk, rt._is_link, rt._guard_walk, rt._review_folder, rt._archive_fact,
    rt._query, rt.build_report, rt._removing_ids, rt._assemble, rt._size, rt.render_text,
    rt._ttl_of, rt._parse, rt.main,
]


def codes_of(code):
    yield code
    for inner in code.co_consts:
        if isinstance(inner, CodeType):
            yield from codes_of(inner)


CODES = {code for fn in FUNCTIONS for code in codes_of(fn.__code__)}
MONITOR = sys.monitoring
TOOL = MONITOR.COVERAGE_ID
HITS = set()


def hit(kind):
    def record(code, location, *args):
        if code not in CODES:
            return MONITOR.DISABLE
        if kind == "raise":
            HITS.add((kind, code.co_qualname, type(args[0]).__name__))
        else:
            HITS.add((kind, code.co_qualname, location))
    return record


def run(case, scratch):
    with tempfile.TemporaryDirectory(prefix="arcs-", dir=scratch) as name:
        tmp = Path(name)
        home, cwd = tmp / "home", tmp / "cwd"
        home.mkdir()
        cwd.mkdir()
        (home / "empty-gitconfig").touch()
        env = harness.hermetic_env(case, home, {"GIT_CEILING_DIRECTORIES": str(tmp)})
        if case.cwd_tree and (case.dir / "input").is_dir():
            harness.materialise_tree(case.dir / "input", cwd)
        raw = json.loads((case.dir / "case.json").read_text())
        args, kwargs = raw.get("args", []), raw.get("kwargs", {})
        if case.repo is not None:
            labels = harness.sha_labels(harness.build_repo(case.id, case.repo, cwd, env))
            args = harness.substitute_shas(args, labels)
            kwargs = harness.substitute_shas(kwargs, labels)
        harness.apply_chmod(case, cwd)
        f = getattr(wrappers, raw["function"]["python"].split(".")[1])
        old_dir, old_env = os.getcwd(), dict(os.environ)
        try:
            os.chdir(cwd)
            os.environ.clear()
            os.environ.update(env)
            HITS.clear()
            try:
                f(*args, **kwargs)
            except Exception:
                pass  # Refusals count as executed.
            return sorted(HITS)
        finally:
            os.chdir(old_dir)
            os.environ.clear()
            os.environ.update(old_env)
            harness.restore_permissions(tmp)


def writer_dispatch_lines():
    source, first = inspect.getsourcelines(rt.main)
    main = ast.parse("".join(source)).body[0]
    return {first + i - 1
            for node in ast.walk(main)
            if isinstance(node, ast.If) and ast.unparse(node.test).startswith("args.command ==")
            for statement in node.body
            for i in range(statement.lineno, statement.end_lineno + 1)}


def main():
    cases_dir, scratch, out = map(Path, sys.argv[1:])
    MONITOR.use_tool_id(TOOL, "rt1-arcs")
    events = MONITOR.events
    event_names = {events.LINE: "line", events.BRANCH_LEFT: "left", events.BRANCH_RIGHT: "right",
                   events.RAISE: "raise"}
    for event, kind in event_names.items():
        MONITOR.register_callback(TOOL, event, hit(kind))
    MONITOR.set_events(TOOL, sum(event_names))
    result = {case.id: run(case, scratch) for case in harness.discover(cases_dir)
              if case.id.startswith("rt1-") and case.kind == "function"}
    out.write_text(json.dumps(result, indent=2) + "\n")

    seen = {tuple(hit) for hits in result.values() for hit in hits}
    other_commands = writer_dispatch_lines()
    total_lines = seen_lines = left_only = right_only = both = 0
    for code in sorted(CODES, key=lambda c: (c.co_firstlineno, c.co_qualname)):
        name = code.co_qualname
        body = {line for _, _, line in code.co_lines()
                if line is not None and line != code.co_firstlineno}
        if name == "main":
            body -= other_commands
        missing = sorted(l for l in body if ("line", name, l) not in seen)
        left = {n for kind, qn, n in seen if qn == name and kind == "left"}
        right = {n for kind, qn, n in seen if qn == name and kind == "right"}
        sites = {offset: line for start, end, line in code.co_lines()
                 for offset in range(start, end, 2)}
        print(f"{name} {len(body)-len(missing)}/{len(body)} lines; missing={missing}; "
              f"both={len(left & right)}; one-way="
              f"{[(offset, sites.get(offset)) for offset in sorted(left ^ right)]}")
        total_lines += len(body)
        seen_lines += len(body) - len(missing)
        left_only += len(left - right)
        right_only += len(right - left)
        both += len(left & right)
    print(f"{len(result)} cases, {seen_lines}/{total_lines} body lines, "
          f"{both} two-way and {left_only + right_only} one-way observed branch sites")


if __name__ == "__main__":
    main()
