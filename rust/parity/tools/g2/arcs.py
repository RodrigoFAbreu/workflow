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
ALIASES = {230: (205, 206), 580: (484, 485)}
# These command substitutions are reported at the loop's closing delimiter.
STRUCTURAL_HITS = {753, 828}
# Selected condition line -> first same-process locations reached in the
# taken arm or when bypassing it. Use both xtrace process and line numbers.
BRANCH_WITNESSES = {
    142: (143, 146),
    151: (154, 159),
    159: (160, 164),
    164: (165, 169),
    175: (176, 182),
    190: (191, 204),
    204: (230, 256),
    272: (273, 280),
    286: (287, 289),
    289: (290, 292),
    292: (293, None),
    305: (306, 308),
    324: (325, 337),
    327: (328, 326),
    345: (346, 351),
    347: (348, 351),
    361: (362, 377),
    377: (378, 470),
    474: (475, 580),
    476: (479, 481),
    582: (583, 599),
    599: (600, 610),
    613: (614, 611),
    641: (642, 644),
    717: (720, 723),
    740: (741, 744),
    744: (745, 749),
    762: (763, 777),
    778: (779, 858),
    806: (807, 810),
    810: (811, 814),
    814: (815, 818),
    818: (819, 822),
    822: (823, 826),
    859: (860, 863),
    863: (864, 938),
    938: (939, 1011),
    1011: (1012, 1028),
    1028: (1029, 1059),
    1061: (1064, 1084),
    1134: (1135, 1169),
    1147: (1148, 1152),
    1152: (1153, 1169),
    1169: (1170, 1177),
}
PYTHON_RANGES = ((207, 229), (379, 401), (486, 579), (601, 608), (675, 687),
                 (764, 773), (941, 997), (1013, 1027), (1030, 1051))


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
    calls = range(694, 703)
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
