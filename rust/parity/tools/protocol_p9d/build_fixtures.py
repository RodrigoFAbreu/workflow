#!/usr/bin/env python3
"""Record slice P9d's histories (histories.py) into SCRATCH/fixtures.json: every protocol call of
each test as a step (`record.run_history`: snapped, answered, rebuilt with `parity.build_repo` and
rechecked), the writer-half histories with the states their writers leave
(`histories.writer_snaps`), then deduplicated across histories (`record.dedup`). Each
`record-external-result` step runs at its own clock value (`clock`), which the step keeps as
`now`; a second run gives a byte-identical `fixtures.json`.

Usage: build_fixtures.py SCRATCH [--jobs N] [--only HISTORY ...]
"""
import concurrent.futures
import json
import pathlib
import sys
import time
import traceback

import histories
import record


def clock(n):
    """The per-step clock of the `record-external-result` steps (and so of the stamps they
    write): step n's own value."""
    return "2026-05-06T07:%02d:%02dZ" % (n // 60 % 60, n % 60)


def every():
    return ([(name, cls, method, False) for name, cls, method in histories.LIFECYCLES]
            + [(name, cls, method, True) for name, cls, method in histories.WRITER_HALVES]
            + [(name, None, None, True) for name, _ in histories.ADDITIONS])


def body_for(name, cls, method, snaps):
    return dict(histories.ADDITIONS)[name] if cls is None else histories.body_of(cls, method, snaps)


def one(name, cls, method, snaps, scratch):
    start = time.time()
    steps = record.run_history(scratch, name, body_for(name, cls, method, snaps), clock=clock)
    return name, steps, time.time() - start


def main(argv):
    scratch = pathlib.Path(argv[0]).resolve()
    jobs = int(argv[argv.index("--jobs") + 1]) if "--jobs" in argv else 4
    only = set(argv[argv.index("--only") + 1:]) if "--only" in argv else set()
    wanted = [h for h in every() if not only or h[0] in only]
    recorded, failed = {}, []
    with concurrent.futures.ProcessPoolExecutor(jobs) as pool:
        work = {pool.submit(one, *h, str(scratch / ("w-" + h[0]))): h[0] for h in wanted}
        for future in concurrent.futures.as_completed(work):
            try:
                name, steps, took = future.result()
                recorded[name] = steps
                print(name, len(steps), "steps, %.0f s" % took, flush=True)
            except Exception:  # noqa: BLE001
                failed.append((work[future], traceback.format_exc()))
    for name, text in failed:
        print("FAILED", name, text, file=sys.stderr)
    ordered = [step for h in every() if h[0] in recorded for step in recorded[h[0]]]
    unique, aliases = record.dedup(ordered)
    out = {"steps": unique, "aliases": aliases}
    (scratch / "fixtures.json").write_text(json.dumps(out, indent=1, sort_keys=True) + "\n")
    print(len(ordered), "steps,", len(unique), "unique,", len(failed), "histories failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
