#!/usr/bin/env python3
"""Measure A2e step and frozen engine branches with CPython 3.14 sys.monitoring.

Usage: arcs.py SCRATCH OUT.json. The Python side of each recorded A2e case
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
FROZEN = {
    "workflow_state.py": set("""
        promote_legacy_work_item discover_current_functional_checklist_evidence
        load_config assert_default_admits_new_work_item create_remediation_child_work_item
        mark_pr_key_applied mark_technical_approval_stale validate_user_confirmation
        resolve_own_registry_completion_status milestone_complete_gate_reachable
        assert_finding_dispositions_recorded assert_human_acceptance_pr_approved
        complete_work_item satisfy_acceptance_gate acceptance_satisfied_by_trailer
        write_finding_dispositions_record _stage_state_for_commit
    """.split()),
    "workflow_fingerprint.py": {
        "ensure_feedback_dir", "resolve_feedback_path_contract",
        "assert_functional_review_not_already_consumed", "mark_functional_review_consumed",
    },
    "workflow_backlog.py": {"cmd_preflight_accept", "cmd_accept"},
}


def selected(code):
    file = Path(code.co_filename).name
    return ((file == "steps_a2e.py" and code.co_name != "<module>")
            or code.co_qualname.partition(".")[0] in FROZEN.get(file, ()))




def label(code):
    return f"{Path(code.co_filename).name}:{code.co_qualname}@{code.co_firstlineno}"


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
    mon.use_tool_id(tool, "a2e-arcs")
    for event, kind in [(events.LINE, "line"), (events.BRANCH_LEFT, "left"), (events.BRANCH_RIGHT, "right")]:
        mon.register_callback(tool, event, observe(kind))
    mon.set_events(tool, events.LINE | events.BRANCH_LEFT | events.BRANCH_RIGHT)
    sys.argv = [script, *args]
    sys.path.insert(0, str(Path(script).parent))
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

    frozen = Path(frozen_scripts())
    sources = [frozen / module for module in FROZEN]
    sources.append(PARITY / "tools/steps/steps_a2e.py")
    compiled = [compile(path.read_bytes(), str(path), "exec") for path in sources]
    cases = [harness.Case(path) for path in sorted((PARITY / "cases").glob("a2e-*"))]
    harness.python_scripts()
    harness.run_root()

    with tempfile.TemporaryDirectory(prefix="a2e-arcs-", dir=scratch) as root:
        def observe(case):
            output = Path(root) / case.id
            original = case.command

            def command(side, shas=None):
                argv, stdin = original(side, shas)
                pos = next(i for i, arg in enumerate(argv)
                           if Path(arg).name == "step.py")
                argv[pos:pos] = [str(Path(__file__).resolve()), "--child", str(output)]
                return argv, stdin

            case.command = command
            result = harness.run_side(case, "python")
            expected = int((case.expected / "exit_code").read_text())
            if not output.exists() or result["exit_code"] != expected:
                raise RuntimeError(f"{case.id}: monitoring failed: {result['stderr']!r}")
            return case.id, json.loads(output.read_text())

        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            report = dict(pool.map(observe, cases))
    target.write_text(json.dumps(report, indent=0, sort_keys=True) + "\n")
    seen = {tuple(obs) for case in report.values() for obs in case}
    total_lines = hit_lines = total_branches = hit_branches = 0
    for code in (code for module in compiled for code in codes(module)):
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
