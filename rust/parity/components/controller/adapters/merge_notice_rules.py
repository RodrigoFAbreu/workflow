"""The recording programs of the `c24h-merge-*` cases: those of `trunk_wrappers.py`, and a rule can also have

    until    a file of the scene: the program waits until it is there, before it does or answers anything

so that a scene holds the Controller at one program for as long as it needs, without a time.
"""
import time
from pathlib import Path

import trunk_wrappers
from branch_wrappers import run_gh  # for the recorder

Scene = trunk_wrappers.Scene
LIMIT = 60


def answer(plan, rule, program, argv, earlier):
    end = time.monotonic() + LIMIT
    while "until" in rule and not Path(plan["root"], rule["until"]).exists():
        if time.monotonic() > end:
            return b"", b"the scene never let this program go on\n", 97
        time.sleep(0.02)
    return trunk_wrappers.answer(plan, rule, program, argv, earlier)
