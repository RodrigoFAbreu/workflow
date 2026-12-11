#!/usr/bin/env python3
"""Self-check of the P9 recorder's API (`protocol_p9/record.py`) on the points slice P9d relies on.

1. A per-step clock end to end: `TestAutomaticLifecycle`'s start (`seed_lifecycle`,
   `_AutoLifecycle`, up to and through row 14a's `plan.satisfy`) recorded with
   `clock=lambda n: "2026-05-06T07:08:%02dZ" % (n % 60)`. `run_history` must pass (each step
   rebuilt and replayed with its own `now`), each `record-external-result` step must carry its
   clock value, its stamps must name it, and its function case must pass it as `now`. With
   `--parity OUTDIR` the steps' function cases are also recorded by the harness and checked
   against the debug shim (`parity.py record`, then `check --require-rust`).
2. `Session.after` wrapped before the driver is built records the writer's state; wrapped after,
   it raises (the driver bound its writer methods at construction) instead of recording nothing.
3. `session()` restores the process environment on exit.

Usage: selfcheck.py SCRATCH [--parity OUTDIR]
"""
import json
import os
import pathlib
import subprocess
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "protocol_p9"))

import record  # noqa: E402

def clock(n):
    """The per-step clock of the review's failing input."""
    return "2026-05-06T07:08:%02dZ" % (n % 60)


def automatic_start(rec):
    import workflow_protocol_test as t
    import workflow_test_harness as h
    test = t.TestAutomaticLifecycle("test_the_item_is_planned_implemented_and_accepted_with_no_person")
    with h.ScratchRepo() as repo:
        t.seed_lifecycle(repo)
        run = t._AutoLifecycle(test, repo)
        decision = run.step_to("14a")
        assert (decision["row"], decision["disposition"]) == ("14a", "validation"), decision
        run.run(decision)
        assert run.trace[-1] == ("14a", "plan.satisfy", "progress"), run.trace[-1]


def after_before_construction(rec):
    import workflow_protocol_test as t
    import workflow_test_harness as h
    test = t.TestAutomaticLifecycle("test_the_item_is_planned_implemented_and_accepted_with_no_person")
    with h.ScratchRepo() as repo:
        t.seed_lifecycle(repo)
        with rec.after(t._AutoLifecycle, "plan_satisfy", [("next", t.WI, None)], "after-satisfy"):
            run = t._AutoLifecycle(test, repo)
            run.run(run.step_to("14a"))


def after_after_construction(rec):
    import workflow_protocol_test as t
    import workflow_test_harness as h
    test = t.TestAutomaticLifecycle("test_the_item_is_planned_implemented_and_accepted_with_no_person")
    with h.ScratchRepo() as repo:
        t.seed_lifecycle(repo)
        run = t._AutoLifecycle(test, repo)
        decision = run.step_to("14a")
        with rec.after(t._AutoLifecycle, "plan_satisfy", [("next", t.WI, None)], "after-satisfy"):
            run.run(decision)


def main(argv):
    scratch = pathlib.Path(argv[0]).resolve()
    import importlib.util
    spec = importlib.util.spec_from_file_location(  # this directory's, not slice P9b's of the same name
        "p9c_gen_cases", pathlib.Path(__file__).resolve().parent / "gen_cases.py")
    gen_cases = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(gen_cases)
    # 1. the per-step clock
    steps = record.run_history(str(scratch / "clock"), "clock", automatic_start, clock=clock)
    writes = [s for s in steps if s["op"][0] == "rer"]
    assert writes, "no record-external-result step"
    for step in writes:
        assert step["now"] == clock(step["n"]) != record.NOW, step["now"]
        assert step["stamps"], (step["n"], "no stamp")
        case = gen_cases.function_case("protocol-p9c-selfcheck-%02d" % step["n"], step)
        assert case["kwargs"]["now"] == step["now"], case["kwargs"]
    print("1. per-step clock: %d steps rebuilt and replayed, %d writes at %s" % (
        len(steps), len(writes), [s["now"] for s in writes]))
    if "--parity" in argv:
        out = pathlib.Path(argv[argv.index("--parity") + 1]).resolve()
        out.mkdir(parents=True)
        for step in steps:
            case = gen_cases.function_case("protocol-p9c-selfcheck-s%02d-%s" % (step["n"], step["op"][0]), step)
            (out / case["id"]).mkdir()
            (out / case["id"] / "case.json").write_text(json.dumps(case, indent=2) + "\n")
        parity = record.WT / "rust/parity/parity.py"
        for command in (["record", str(out), "--jobs", "4"], ["check", str(out), "--jobs", "4", "--require-rust"]):
            p = subprocess.run([sys.executable, str(parity), *command], capture_output=True, text=True)
            summary = [line for line in p.stdout.splitlines() if line.startswith("summary:")]
            print("   parity.py %s: %s" % (command[0], summary))
            assert p.returncode == 0 and summary and "FAIL" not in summary[-1] and "ERROR" not in summary[-1], \
                p.stdout[-2000:]
    # 2. Session.after
    steps = record.run_history(str(scratch / "after"), "after", after_before_construction)
    taken = [s for s in steps if s["label"] == "after-satisfy"]
    assert len(taken) == 1 and json.loads(taken[0]["answer"])["row"] == "23", taken
    try:
        record.run_history(str(scratch / "after2"), "after2", after_after_construction)
    except AssertionError as exc:
        assert "recorded no step" in str(exc), exc
    else:
        raise AssertionError("Session.after on a built driver recorded nothing and did not raise")
    print("2. Session.after: 1 step before construction (row 23); refused after construction")
    # 3. the environment
    before = dict(os.environ)
    with record.session(str(scratch / "env"), "env"):
        assert os.environ.get("GIT_CEILING_DIRECTORIES"), "the session's environment is hermetic"
    assert dict(os.environ) == before, "session() left the environment changed"
    print("3. session(): the environment restored")
    print("selfcheck OK")


if __name__ == "__main__":
    main(sys.argv[1:])
