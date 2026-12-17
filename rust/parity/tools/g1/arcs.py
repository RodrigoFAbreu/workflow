#!/usr/bin/env python3
"""Measure line hits, directional branch arcs, and raises in frozen G1 bodies.

Use --cases-from and --out to rerun the corpus. Coverage runs instrument the
body separately from the executable parity runs, which use the original flags
and input without any instrumentation.
"""

import argparse
import dis
import json
from pathlib import Path
import subprocess
import sys
import types


def code_objects(code):
    yield code
    for value in code.co_consts:
        if isinstance(value, types.CodeType):
            yield from code_objects(value)


def probe():
    destination, name, original_argv0, *argv = sys.argv[1:]
    sys.argv[:] = [original_argv0, *argv]
    code = compile(sys.stdin.buffer.read(), name, "exec")
    codes = set(code_objects(code))
    mon = sys.monitoring
    tool = mon.COVERAGE_ID
    mon.use_tool_id(tool, "g1-arcs")
    events = mon.events
    hits = set()

    def record(event):
        def observe(owner, offset, detail=None):
            if owner in codes:
                prefix = (owner.co_qualname, owner.co_firstlineno, event, offset)
                if event == "raise":
                    hits.add((*prefix, type(detail).__name__, str(detail)))
                else:
                    hits.add(prefix)
        return observe

    for event, label in [
        (events.LINE, "line"), (events.BRANCH_LEFT, "left"),
        (events.BRANCH_RIGHT, "right"), (events.RAISE, "raise"),
    ]:
        mon.register_callback(tool, event, record(label))
    mon.set_events(tool, events.LINE | events.BRANCH_LEFT | events.BRANCH_RIGHT | events.RAISE)
    try:
        exec(code, {"__name__": "__main__"})
    finally:
        mon.set_events(tool, 0)
        Path(destination).write_text(json.dumps(sorted(hits)))


def instrument(destination, helper):
    def execute(argv, *, input, env, stderr):
        flags = list(argv[1:])
        if input is None:
            index = flags.index("-c")
            source, *args = flags[index + 1:]
            original_argv0 = "-c"
        else:
            index = flags.index("-")
            args = flags[index + 1:]
            source = input.decode("utf-8")
            original_argv0 = "-"
        launcher = ("import runpy; "
                    f"runpy.run_path({__file__!r})['probe']()")
        return subprocess.run(
            [argv[0], *flags[:index], "-c", launcher, destination, helper, original_argv0, *args],
            input=source.encode(), env=env, stderr=stderr,
        )
    return execute


def possible(body, helper):
    possible_lines = set()
    possible_arcs = set()
    main = compile(body, helper, "exec")
    for owner in code_objects(main):
        prefix = (owner.co_qualname, owner.co_firstlineno)
        for _, lineno in dis.findlinestarts(owner):
            if lineno:
                possible_lines.add((*prefix, "line", lineno))
        for ins in dis.get_instructions(owner):
            if ins.opname.startswith(("POP_JUMP_IF", "FOR_ITER")):
                for direction in ("left", "right"):
                    possible_arcs.add((*prefix, direction, ins.offset))
    return possible_lines, possible_arcs


def reference_adapter():
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "adapters/g1"))
    import reference

    return reference


def main():
    reference = reference_adapter()
    import parity

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cases-from", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    tool = str(Path(__file__).resolve())
    by_helper = {}
    per_case = {}
    frozen = reference.frozen_scripts() / "prepare-ai-review.sh"
    for case_id in args.cases_from.read_text().splitlines():
        case = parity.Case(parity.CASES_DIR / case_id)
        argv = case.spec["argv"]["python"]
        helper = argv[3]
        data = args.out.with_suffix(".child.json")
        original = argv[1:]
        case.spec["argv"]["python"] = [argv[0], tool, "--probe", str(data), *original[1:]]
        try:
            result = parity.run_side(case, "python")
            if not data.exists():
                raise RuntimeError(f"{case_id}: {result['stderr'].decode(errors='replace')}")
            hits = json.loads(data.read_text())
        finally:
            data.unlink(missing_ok=True)
        per_case[case_id] = hits
        by_helper.setdefault(helper, set()).update(tuple(hit) for hit in hits)
    for helper, hits in sorted(by_helper.items()):
        flags, body = reference.extract(frozen, helper)
        source = body if body is not None else flags[-1].encode()
        lines, arcs = possible(source, helper)
        print(f"{helper}: lines {len(lines & hits)}/{len(lines)}, "
              f"arcs {len(arcs & hits)}/{len(arcs)}")
        for missing in sorted((lines | arcs) - hits):
            print("  missed", *missing)
    args.out.write_text(json.dumps(per_case, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "--probe":
        reference = reference_adapter()
        data, path, helper, *argv = sys.argv[2:]
        sys.exit(reference.run(path, helper, argv, instrument(data, helper)))
    main()
