#!/usr/bin/env python3
"""Measure frozen backlog IO and CLI branches with CPython 3.14 sys.monitoring.

Usage: arcs.py SCRATCH OUT.json. The Python side of each recorded BK2 case
runs through the parity harness with a monitoring wrapper.
"""
import atexit
import concurrent.futures
import dis
import json
import os
from pathlib import Path
import runpy
import sys
import tempfile
from types import CodeType

PARITY = Path(__file__).resolve().parents[2]
NAMES = set("""
_declaration_error _config_backlog load_declaration check_declaration_conflict _conflict_error
_sha _abs _read_backlog _publish_mode _write_atomic _snapshot _file_snapshot _clear _restore
_split_lines _marker_lines _page_state _builtin_replaceable _generator_failed
_run_declared_generator _generator_resolvable _generate_page _stale check_page
_item _acceptable cmd_status cmd_next cmd_preflight_accept _with_recovery cmd_accept
cmd_generate cmd_check _Parser.error _release_arg build_parser _default_root main
""".split())


def selected(code):
    if Path(code.co_filename).name != "workflow_backlog.py":
        return False
    return any(code.co_qualname == name or code.co_qualname.startswith(name + ".") for name in NAMES)


def label(code):
    return f"{code.co_qualname}@{code.co_firstlineno}"


def child():
    out, script, *args = sys.argv[2:]
    observations = set()
    mon = sys.monitoring
    tool = mon.COVERAGE_ID
    events = mon.events

    def observe(kind):
        def event(code, offset, *_):
            if selected(code):
                observations.add((label(code), kind, offset))
                return None
            return mon.DISABLE
        return event

    atexit.register(lambda: Path(out).write_text(json.dumps(sorted(observations))))
    mon.use_tool_id(tool, "bk2-arcs")
    for event, kind in [(events.LINE, "line"), (events.BRANCH_LEFT, "left"), (events.BRANCH_RIGHT, "right")]:
        mon.register_callback(tool, event, observe(kind))
    mon.set_events(tool, events.LINE | events.BRANCH_LEFT | events.BRANCH_RIGHT)
    sys.argv = [script, *args]
    runpy.run_path(script, run_name="__main__")


def codes(code):
    if selected(code):
        yield code
    for value in code.co_consts:
        if isinstance(value, CodeType):
            yield from codes(value)


def main():
    scratch, target = map(lambda x: Path(x).resolve(), sys.argv[1:])
    os.environ["TMPDIR"] = str(scratch)
    sys.path.insert(0, str(PARITY))
    sys.dont_write_bytecode = True
    import parity as harness
    from oracle import frozen_scripts

    source = Path(frozen_scripts()) / "workflow_backlog.py"
    compiled = compile(source.read_bytes(), str(source), "exec")
    cases = [harness.Case(path) for path in sorted((PARITY / "cases").glob("bk2-*"))]
    harness.python_scripts()
    harness.run_root()

    with tempfile.TemporaryDirectory(prefix="bk2-arcs-", dir=scratch) as root:
        def observe(case):
            output = Path(root) / case.id
            original = case.command

            def command(side, shas=None):
                argv, stdin = original(side, shas)
                pos = next(i for i, arg in enumerate(argv)
                           if Path(arg).name in {"py_call.py", "launch.py"})
                argv[pos:pos] = [str(Path(__file__).resolve()), "--child", str(output)]
                return argv, stdin

            case.command = command
            result = harness.run_side(case, "python")
            if not output.exists():
                raise RuntimeError(f"{case.id}: monitoring failed: {result['stderr']!r}")
            return case.id, json.loads(output.read_text())

        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            report = dict(pool.map(observe, cases))
    target.write_text(json.dumps(report, indent=0, sort_keys=True) + "\n")
    seen = {tuple(obs) for case in report.values() for obs in case}
    total_lines = hit_lines = total_branches = hit_branches = 0
    for code in codes(compiled):
        name = label(code)
        offsets = {ins.offset: ins.positions.lineno for ins in dis.get_instructions(code)}
        lines = {line for _, _, line in code.co_lines() if line is not None} - {code.co_firstlineno}
        branches = {ins.offset for ins in dis.get_instructions(code) if ins.opname.startswith("POP_JUMP_IF") or ins.opname == "FOR_ITER"}
        observed = {(kind, offset) for key, kind, offset in seen if key == name}
        missing_lines = sorted(line for line in lines if ("line", line) not in observed)
        missing_dirs = [(offset, offsets[offset], kind) for offset in sorted(branches)
                        for kind in ("left", "right") if (kind, offset) not in observed]
        total_lines += len(lines)
        hit_lines += len(lines) - len(missing_lines)
        total_branches += len(branches) * 2
        hit_branches += 2 * len(branches) - len(missing_dirs)
        print(f"{name}: missing lines {missing_lines}; missing branch directions {missing_dirs}")
    print(f"{len(report)} cases, {hit_lines}/{total_lines} lines, {hit_branches}/{total_branches} branch directions")


if __name__ == "__main__":
    if sys.argv[1] == "--child":
        child()
    else:
        main()
