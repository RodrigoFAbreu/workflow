#!/usr/bin/env python3
"""Build slice P9b's fixtures (scenarios.py) into SCRATCH/fixtures.json.

For each state a scenario snaps: the parity `repo` object (recorder.snapshot), the ops its cases
run, and the frozen Python's answers to them in the scratch repository. Then every fixture is
rebuilt with `parity.build_repo` and checked: the same HEAD, and the same answers (the repository
root replaced by `<ROOT>`) from the rebuilt repository, which has no `origin`, no `.git/config`
identity and no `scripts/`. The write ops (`rer`) are answered in the rebuilt repository only.

Usage: build_fixtures.py SCRATCH [--jobs N] [--only NAME ...]
"""
import concurrent.futures
import json
import os
import pathlib
import shutil
import sys
import traceback

import recorder

ANSWER_NOW = "2026-05-06T07:08:09Z"


def answer(root, op):
    """The frozen Python's answer to `op` at `root`, as the wrappers give it (JSON text)."""
    import parity_wrappers as wrappers
    import workflow_gate_policy as g
    import workflow_protocol as wp
    g.clear_caches()
    try:
        if op[0] == "next":
            value = wrappers.p5a_op_next_action(str(root), op[1], None)
        elif op[0] == "verify":
            value = wrappers.protocol_op_verify(str(root))
        elif op[0] == "describe":
            value = wp.op_describe(root, None)
        elif op[0] == "rer":
            path = root / ".ai-review" / "p9b-input" / "verdict.md"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(op[2])
            value = wrappers.protocol_op_record_external_result(str(root), recorder.WI, op[1], str(path), op[3],
                                                                now=ANSWER_NOW)
        else:
            raise AssertionError(op)
        text = json.dumps(value, sort_keys=True)
    except Exception as exc:  # noqa: BLE001 -- recorded as the harness records a frame
        text = "#exception %s: %s" % (type(exc).__name__, exc)
    return text.replace(str(root), "<ROOT>")


def run_scenario(index, scratch, only, probe=False):
    """The states of scenario `index`. With `probe`, `scripts/` is committed as the Python tests
    commit it and only the answers are taken (no snapshot, no rebuild). The process environment
    `recorder.prepare` replaces is restored on exit."""
    saved = dict(os.environ)
    try:
        return _run_scenario(index, scratch, only, probe)
    finally:
        os.environ.clear()
        os.environ.update(saved)


def _run_scenario(index, scratch, only, probe):
    import scenarios
    import workflow_test_harness as h
    env, tmp = recorder.prepare(scratch)
    name, family, contexts, build = scenarios.all_scenarios()[index]
    label = f"{family}-{name}"
    if only and label not in only:
        return {}
    out = {}

    def snap(suffix, ops):
        key = label + ("-" + suffix if suffix else "")
        assert key not in out, key
        answers = [None if op[0] == "rer" else answer(repo.root, op) for op in ops]
        if probe:
            out[key] = {"family": family, "ops": ops, "answers": answers}
            return
        spec, head = recorder.snapshot(repo.root)
        out[key] = {"family": family, "scenario": name, "repo": spec, "head": head, "ops": ops,
                    "answers": answers}

    import contextlib
    with contextlib.ExitStack() as stack:
        stack.enter_context(recorder.recording(tmp, scripts=probe))
        for context in contexts:
            stack.enter_context(context())
        repo = stack.enter_context(h.ScratchRepo())
        build(repo, snap)
    if probe:
        return out
    # the check: rebuilt by the harness, the same HEAD and the same answers
    for key, fixture in out.items():
        dest = pathlib.Path(scratch) / "check" / key
        head = recorder.rebuild(fixture["repo"], dest, env)
        assert head == fixture["head"], (key, head, fixture["head"])
        for n, op in enumerate(fixture["ops"]):
            got = answer(dest, op)
            if op[0] == "rer":
                fixture["answers"][n] = got
                head = recorder.rebuild(fixture["repo"], dest, env)
            else:
                assert got == fixture["answers"][n], (key, op, fixture["answers"][n][:600], got[:600])
        shutil.rmtree(dest)
    return out


def main(argv):
    scratch = pathlib.Path(argv[0]).resolve()
    jobs = int(argv[argv.index("--jobs") + 1]) if "--jobs" in argv else 4
    only = set(argv[argv.index("--only") + 1:]) if "--only" in argv else set()
    import scenarios
    total = len(scenarios.all_scenarios())
    fixtures, failed = {}, []
    with concurrent.futures.ProcessPoolExecutor(jobs) as pool:
        work = {pool.submit(run_scenario, i, str(scratch / ("w%d" % i)), only): i for i in range(total)}
        for future in concurrent.futures.as_completed(work):
            try:
                fixtures.update(future.result())
            except Exception:  # noqa: BLE001
                failed.append((work[future], traceback.format_exc()))
    for index, text in sorted(failed):
        print("FAILED scenario", index, text, file=sys.stderr)
    (scratch / "fixtures.json").write_text(json.dumps(dict(sorted(fixtures.items())), indent=1, sort_keys=True) + "\n")
    print(len(fixtures), "states;", len(failed), "scenarios failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
