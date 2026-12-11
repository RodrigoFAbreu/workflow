#!/usr/bin/env python3
"""Record slice P9c's histories (histories.py) into SCRATCH/fixtures.json: every protocol call of
each test as a step (`record.run_history`: snapped, answered, rebuilt with `parity.build_repo` and
rechecked), then deduplicated across histories (`record.dedup`).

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


def one(name, cls, method, scratch):
    start = time.time()
    body = dict(histories.ADDITIONS)[name] if cls is None else histories.body_of(cls, method)
    steps = record.run_history(scratch, name, body)
    return name, steps, time.time() - start


def main(argv):
    scratch = pathlib.Path(argv[0]).resolve()
    jobs = int(argv[argv.index("--jobs") + 1]) if "--jobs" in argv else 4
    only = set(argv[argv.index("--only") + 1:]) if "--only" in argv else set()
    every = histories.HISTORIES + [(name, None, None) for name, _ in histories.ADDITIONS]
    wanted = [h for h in every if not only or h[0] in only]
    recorded, failed = {}, []
    with concurrent.futures.ProcessPoolExecutor(jobs) as pool:
        work = {pool.submit(one, name, cls, method, str(scratch / ("w-" + name))): name
                for name, cls, method in wanted}
        for future in concurrent.futures.as_completed(work):
            try:
                name, steps, took = future.result()
                recorded[name] = steps
                print(name, len(steps), "steps, %.0f s" % took, flush=True)
            except Exception:  # noqa: BLE001
                failed.append((work[future], traceback.format_exc()))
    for name, text in failed:
        print("FAILED", name, text, file=sys.stderr)
    ordered = [step for name, _, _ in every if name in recorded for step in recorded[name]]
    unique, aliases = record.dedup(ordered)
    out = {"steps": unique, "aliases": aliases}
    (scratch / "fixtures.json").write_text(json.dumps(out, indent=1, sort_keys=True) + "\n")
    print(len(ordered), "steps,", len(unique), "unique,", len(failed), "histories failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
