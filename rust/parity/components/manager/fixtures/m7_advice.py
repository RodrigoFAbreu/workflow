#!/usr/bin/env python3
"""The published Manager's `advice`, for the Rust side of an m7-* case.

    m7_advice.py ORACLE    one JSON question [function, arguments] a line, one JSON answer a line

`advice.py` is not ported yet, so the shim asks this for the step texts that the report prints.
"""
import json
import sys
import types


def answer(function, args):
    from workflow_manager import advice, compatibility

    if function == "page":
        pages = {"update-manager": advice.PAGE_UPDATE_MANAGER, "data": advice.PAGE_DATA,
                 "check-before-update": ("update.md", "check-before-you-update")}
        return advice.page(*pages[args[0]])
    if function == "data_step":
        repo, files = args
        files = tuple(compatibility.DataFile(*found) for found in files)
        return advice.data_step(compatibility._data_context(repo, files))
    if function == "coverage_step":
        return advice.coverage_step(*args)
    if function == "not_a_directory":
        collisions = [types.SimpleNamespace(detail=detail) for detail in args[0]]
        return advice._not_a_directory_tail(types.SimpleNamespace(collisions=collisions))
    raise ValueError(f"unknown question {function!r}")


def main(argv):
    sys.path.insert(0, argv[0])
    for line in sys.stdin:
        print(json.dumps(answer(*json.loads(line))), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
