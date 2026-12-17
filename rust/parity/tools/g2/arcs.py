#!/usr/bin/env python3
"""Measure frozen Bash line hits and selected conditional arms with PS4 traces."""

import argparse
import json
from pathlib import Path
import re
import sys

from gen_cases import CASES
from parity import Case, run_side
from oracle import frozen_scripts

HIT = re.compile(rb"^\++(\d+):(\d+): ", re.MULTILINE)
# Bash reports a command substitution containing a heredoc at its closing
# parentheses. Attribute the command and assignment to their source starts.
ALIASES = {105: (81, 82), 453: (358, 359)}
# These command substitutions are reported at the loop's closing delimiter.
STRUCTURAL_HITS = {625, 699}
# Selected condition line -> first same-process locations reached in the
# taken arm or when bypassing it. Use both xtrace process and line numbers.
BRANCH_WITNESSES = {
    33: (34, 37),
    42: (45, 50),
    50: (51, 55),
    55: (56, 60),
    60: (61, 64),
    66: (67, 80),
    80: (105, 131),
    147: (148, 155),
    161: (162, 164),
    164: (165, 167),
    167: (168, None),
    180: (181, 183),
    199: (200, 212),
    202: (203, 201),
    220: (221, 226),
    222: (223, 226),
    236: (237, 252),
    252: (253, 344),
    348: (349, 453),
    350: (353, 355),
    455: (456, 472),
    472: (473, 482),
    485: (486, 483),
    513: (514, 516),
    589: (592, 595),
    612: (613, 616),
    616: (617, 621),
    634: (635, 648),
    649: (650, 729),
    677: (678, 681),
    681: (682, 685),
    685: (686, 689),
    689: (690, 693),
    693: (694, 697),
    730: (731, 734),
    734: (735, 809),
    809: (810, 881),
    881: (882, 897),
    897: (898, 927),
    929: (932, 952),
    1002: (1003, 1037),
    1015: (1016, 1020),
    1020: (1021, 1037),
    1037: (1038, 1045),
}
PYTHON_RANGES = ((83, 104), (254, 275), (360, 452), (474, 480), (547, 559),
                 (636, 644), (812, 867), (883, 896), (899, 919))


def candidates(script):
    """Shell statement lines with a measurable PS4 trace, excluding Python bodies."""
    result = set()
    continuation = False
    for number, line in enumerate(script.read_text().splitlines(), 1):
        content = line.strip()
        if any(start <= number <= end for start, end in PYTHON_RANGES):
            continue
        if continuation:
            continuation = content.endswith("\\")
            continue
        continuation = content.endswith("\\")
        if not content or content.startswith("#") or content.endswith("() {"):
            continue
        if content in {"fi", "else", "esac", ";;", "{", "}", ")", "done"}:
            continue
        if content.startswith(("} >", "done <", "plan | implementation |", "ok)")):
            continue
        # Patterns have no trace of their own unless they contain a command.
        if content.endswith(")") and not content.startswith(("echo ", "printf ", "[[ ", "if ", "while ")):
            if not ("=$(" in content or content.startswith("((")):
                continue
        if content.endswith(");") or re.match(r"^\S+\) (continue|ctx_refusal=)", content):
            continue
        result.add(number)
    return result


def process_lines(trace):
    by_pid = {}
    for pid, line in HIT.findall(trace):
        sequence = by_pid.setdefault(pid, [])
        line = int(line)
        if not sequence or sequence[-1] != line:
            sequence.append(line)
    return by_pid.values()


def line_hits(sequences):
    hits = {line for sequence in sequences for line in sequence}
    return {mapped for raw in hits for mapped in ALIASES.get(raw, (raw,))} - STRUCTURAL_HITS - {1}


def edges(sequences):
    # git_lists_path runs as a function in the caller's process. Attribute
    # its caller's branch to the first trace after that function returns.
    calls = range(566, 575)
    outer = [[line for line in sequence if line not in calls] for sequence in sequences]
    return {(a, b) for sequence in outer
            for a, b in zip(sequence, sequence[1:] + [None])}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cases-from", type=Path, required=True)
    parser.add_argument("--traces", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    opt = parser.parse_args()
    traces = opt.traces.resolve()
    traces.mkdir(parents=True, exist_ok=True)
    script = frozen_scripts() / "prepare-ai-review.sh"
    for case_id in opt.cases_from.read_text().splitlines():
        case = Case(CASES / case_id)
        trace = traces / f"{case_id}.trace"
        trace.unlink(missing_ok=True)
        case.env["PARITY_G2_TRACE"] = str(trace)
        result = run_side(case, "python")
        if not trace.exists():
            raise RuntimeError(f"{case_id} produced no Bash trace: {result['stderr']!r}")
    traces = {trace.stem: list(process_lines(trace.read_bytes())) for trace in traces.glob("*.trace")}
    by_case = {name: sorted(line_hits(sequences)) for name, sequences in traces.items()}
    all_hits = set().union(*map(set, by_case.values()))
    observed_edges = set().union(*(edges(sequences) for sequences in traces.values()))
    possible = candidates(script)
    arms = {line: [target for target in targets if (line, target) in observed_edges]
            for line, targets in BRANCH_WITNESSES.items()}
    measured = all_hits & possible
    summary = {
        "source_lines": len(script.read_text().splitlines()),
        "traced_source_locations": len(all_hits),
        "statement_lines": len(possible),
        "statement_lines_hit": len(measured),
        "statement_lines_missed": sorted(possible - all_hits),
        "trace_locations_outside_candidates": sorted(all_hits - possible),
        "witnesses_by_case": by_case,
        "branch_arms": arms,
    }
    print(f"{len(measured)}/{len(possible)} estimated statement lines, "
          f"{len(all_hits)}/{summary['source_lines']} physical source locations")
    arms_hit = sum(map(len, arms.values()))
    print(f"{arms_hit}/{2 * len(arms)} conditional arm witnesses")
    print("Missed statement lines:", sorted(possible - all_hits))
    for label, hits in arms.items():
        if len(hits) != 2:
            print("  partial conditional:", label, hits)
    opt.out.write_text(json.dumps(summary, indent=2) + "\n")


if __name__ == "__main__":
    main()
