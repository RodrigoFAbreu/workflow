#!/usr/bin/env python3
"""Measure where CPython's ast.parse stops on deep inputs, within D-013's bounds.

Usage (run it inside a memory-capped scope, as D-013 requires):

    systemd-run --user --scope -q -p MemoryMax=5G -p MemorySwapMax=1G -- \\
        python3 -I tools/depth_probe.py STACK_KB [SHAPE ...]

For each shape it bisects the first failing nesting depth over 1..20000 and
prints the exception. Every probe is a child `prlimit --stack=STACK_KB*1024
python3 -I tools/depth_probe.py --probe SHAPE N`, with a 120 s timeout; sources
stay under 200 KB; there is no unlimited stack and no unbounded loop. The
divergence entries DIV-PYAST-CSTACK and DIV-PYAST-AST-DEPTH were measured with
STACK_KB 8192 (the default) and 1024 (the one smaller value).
Python standard library only.
"""
import ast
import os
import subprocess
import sys

MAX_N = 20000
MAX_SOURCE = 200_000
TIMEOUT = 120

SHAPES = {
    "minus": lambda n: "-" * n + "1\n",
    "not": lambda n: "not " * n + "x\n",
    "lambda": lambda n: "lambda: " * n + "x\n",
    "power": lambda n: "2**" * n + "2\n",
    "ifexp": lambda n: "x if y else " * n + "z\n",
    "elif": lambda n: "if a: pass\n" + "elif a: pass\n" * n,
    "binop": lambda n: "a" + "+b" * n + "\n",
    "attr": lambda n: "a" + ".b" * n + "\n",
    "call": lambda n: "a" + "()" * n + "\n",
}


def probe_here(shape: str, n: int) -> str:
    if not 1 <= n <= MAX_N:
        raise SystemExit("depth out of bounds")
    src = SHAPES[shape](n)
    if len(src) > MAX_SOURCE:
        raise SystemExit("source too large")
    try:
        ast.parse(src)
        return "OK"
    except BaseException as e:  # noqa: BLE001 - the outcome is what is measured
        return type(e).__name__ + ": " + str(e)[:80]


def probe(stack_kb: int, shape: str, n: int) -> str:
    cmd = ["prlimit", f"--stack={stack_kb * 1024}", sys.executable, "-I", os.path.abspath(__file__),
           "--probe", shape, str(n)]
    r = subprocess.run(cmd, capture_output=True, text=True, timeout=TIMEOUT)
    return r.stdout.strip() or f"exit {r.returncode}: {r.stderr.strip()[-80:]}"


def main(argv: list[str]) -> int:
    if argv[:1] == ["--probe"]:
        print(probe_here(argv[1], int(argv[2])))
        return 0
    if not argv:
        print(__doc__, file=sys.stderr)
        return 2
    stack_kb = int(argv[0])
    for shape in argv[1:] or list(SHAPES):
        if probe(stack_kb, shape, MAX_N) == "OK":
            print(f"{shape}: OK up to {MAX_N}", flush=True)
            continue
        lo, hi = 1, MAX_N
        while lo < hi:
            mid = (lo + hi) // 2
            if probe(stack_kb, shape, mid) == "OK":
                lo = mid + 1
            else:
                hi = mid
        print(f"{shape}: first failure at {lo}: {probe(stack_kb, shape, lo)}", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
