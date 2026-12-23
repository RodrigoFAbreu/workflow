#!/usr/bin/env python3
"""Regenerate the per-case cost table from full-mode CI parity reports."""

import argparse
import json
import math
import sys
from collections import defaultdict
from pathlib import Path
from statistics import median

import components
from parity import SHARD_COSTS_FILE, parse_shard


def run_costs(directory, component=components.WORKFLOW):
    costs = {"both": {}, "check": {}}
    shards = {"both": [], "check": []}
    for path in sorted(directory.rglob("*.json")):
        try:
            report = json.loads(path.read_text("utf-8"))
            if report.get("component", components.WORKFLOW) != component:
                continue
            command = report["command"]
            if command not in costs or report["exit_code"] != 0:
                raise ValueError("expected a successful both or check report")
            shards[command].append(parse_shard(report["shard"]))
            for case_id, status, seconds in report["cases"]:
                if (not isinstance(case_id, str) or case_id in costs[command]
                        or status not in ("PASS", "DIVERGED", "SKIP")
                        or not math.isfinite(seconds) or seconds < 0):
                    raise ValueError(f"invalid or duplicate timing for case {case_id!r}")
                costs[command][case_id] = round(seconds * 1000)
        except (OSError, ValueError, TypeError, KeyError, AttributeError, argparse.ArgumentTypeError) as exc:
            raise ValueError(f"{path}: {exc}") from exc

    for command, found in shards.items():
        if not found or sorted(found) != [(i, len(found)) for i in range(1, len(found) + 1)]:
            raise ValueError(f"{directory}: expected a complete set of {command} shards")
    if not costs["both"] or costs["both"].keys() != costs["check"].keys():
        raise ValueError(f"{directory}: both and check must cover the same nonempty corpus")
    return {case_id: both + costs["check"][case_id] for case_id, both in costs["both"].items()}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", nargs="+", type=Path, help="one directory of parity-report artifacts per CI run")
    parser.add_argument("--output", type=Path, help="cost table to write or check (default: the component's)")
    parser.add_argument("--component", default=components.WORKFLOW, help="the component whose reports to read")
    parser.add_argument("--check", action="store_true", help="report drift without rewriting the cost table")
    args = parser.parse_args(argv)

    try:
        component = components.get(args.component)
        args.output = args.output or (SHARD_COSTS_FILE if component.is_workflow else component.costs)
        samples = defaultdict(list)
        for directory in sorted({path.resolve() for path in args.runs}):
            for case_id, ms in run_costs(directory, component.name).items():
                samples[case_id].append(ms)
        costs = {case_id: max(1, round(median(timings))) for case_id, timings in samples.items()}
        generated = (json.dumps(costs, indent=1, sort_keys=True) + "\n").encode("utf-8")
        if args.check:
            if not args.output.is_file() or args.output.read_bytes() != generated:
                print(f"{args.output}: shard costs differ from the input reports", file=sys.stderr)
                return 1
            print(f"{args.output}: matches the input reports ({len(costs)} cases)")
        else:
            args.output.write_bytes(generated)
            print(f"{args.output}: wrote costs for {len(costs)} cases")
    except (OSError, ValueError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
