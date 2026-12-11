#!/usr/bin/env python3
"""Python side of a parity `function` case.

Usage: py_call.py --path DIR [--path DIR ...] DOTTED.FUNCTION
Stdin: JSON {"args": [...], "kwargs": {...}} (both optional).

Imports the function, calls it, and writes ONE framed result to stdout. The
first line names the frame, the rest is the payload:

    #bytes\\n<raw bytes>            result was bytes
    #str\\n<utf-8 text>             result was str (no added newline)
    #json\\n<compact JSON>          anything else (sort_keys, ensure_ascii=False,
                                   separators (",", ":"), no trailing newline)
    #exception\\n<Class>: <message> the call (or the JSON encoding) raised

The exit status is 0 for every frame; the frame carries the outcome. Anything
that goes wrong before the call (bad usage, import failure) exits 2 with a
message on stderr and no frame.
"""
import importlib
import json
import sys


def _resolve(dotted):
    parts = dotted.split(".")
    if parts[0] == "wrappers":
        raise ImportError("%s: a function case names its function through parity_wrappers, "
                          "not through a slice module" % dotted)
    for cut in range(len(parts) - 1, 0, -1):
        try:
            obj = importlib.import_module(".".join(parts[:cut]))
        except ModuleNotFoundError as exc:
            if exc.name and exc.name.split(".")[0] != parts[0]:
                raise
            continue
        for attr in parts[cut:]:
            obj = getattr(obj, attr)
        return obj
    raise ImportError("cannot resolve " + dotted)


def _frame(tag, payload):
    sys.stdout.buffer.write(b"#" + tag.encode() + b"\n" + payload)
    sys.stdout.buffer.flush()
    return 0


def main(argv):
    paths, rest = [], list(argv)
    while rest and rest[0] == "--path":
        if len(rest) < 2:
            sys.stderr.write("py_call: --path needs a value\n")
            return 2
        paths.append(rest[1])
        rest = rest[2:]
    if len(rest) != 1:
        sys.stderr.write("usage: py_call.py --path DIR... DOTTED.FUNCTION\n")
        return 2
    for p in reversed(paths):
        sys.path.insert(0, p)
    payload = json.loads(sys.stdin.read() or "{}")
    try:
        func = _resolve(rest[0])
    except Exception as exc:
        sys.stderr.write("py_call: %s: %s\n" % (type(exc).__name__, exc))
        return 2
    try:
        result = func(*payload.get("args", []), **payload.get("kwargs", {}))
        if isinstance(result, (bytes, bytearray)):
            return _frame("bytes", bytes(result))
        if isinstance(result, str):
            return _frame("str", result.encode("utf-8"))
        text = json.dumps(result, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
        return _frame("json", text.encode("utf-8"))
    except Exception as exc:
        return _frame("exception", ("%s: %s" % (type(exc).__name__, exc)).encode("utf-8", "replace"))


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
