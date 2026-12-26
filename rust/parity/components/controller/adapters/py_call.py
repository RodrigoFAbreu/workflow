#!/usr/bin/env python3
"""Python side of a Controller `function` case (../README.md, "Frames").

Usage: py_call.py --path DIR [--path DIR ...] DOTTED.FUNCTION
Stdin: JSON {"args": [...], "kwargs": {...}} (both optional).

Exit status 0 means that a frame was written. A bad request, a failed import or a result
the frames cannot carry exits 2 with a message on stderr and no frame.
"""
import importlib
import json
import re
import sys

FLOAT_KEY = "__float__"
#: A dict key that is FLOAT_KEY after any number of added underscores.
MARKED = re.compile(r"_*" + FLOAT_KEY)


class BadCase(Exception):
    """The case, not the Controller, is wrong."""


def encode(value):
    """`value` as plain JSON: a float is {"__float__": repr}, and a real key that looks like
    the marker gets one more leading underscore."""
    if value is None or isinstance(value, (bool, int, str)):
        return value
    if isinstance(value, float):
        return {FLOAT_KEY: float.__repr__(value)}
    if isinstance(value, (list, tuple)):
        return [encode(item) for item in value]
    if isinstance(value, dict):
        out = {}
        for key, item in value.items():
            if not isinstance(key, str):
                raise BadCase("the result has the non-string key %r; convert it in a wrapper" % (key,))
            out["_" + key if MARKED.fullmatch(key) else key] = encode(item)
        return out
    raise BadCase("the result holds a %s; convert it in a wrapper" % type(value).__name__)


def decode(value):
    """The inverse of `encode`, for arguments."""
    if isinstance(value, list):
        return [decode(item) for item in value]
    if not isinstance(value, dict):
        return value
    if FLOAT_KEY in value:
        text = value[FLOAT_KEY]
        try:
            number = float(text) if isinstance(text, str) and len(value) == 1 else None
        except ValueError:
            number = None
        if number is None or repr(number) != text:
            raise BadCase("%r is not {%r: repr of a float}" % (value, FLOAT_KEY))
        return number
    return {key[1:] if MARKED.fullmatch(key) else key: decode(item) for key, item in value.items()}


def compact(value):
    """Compact JSON of an encoded value, in insertion order: the order is part of the result."""
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode("utf-8")


def refuse_number(text):
    raise BadCase("the bare number %s; write {%r: %r}" % (text, FLOAT_KEY, text))


def resolve(dotted):
    parts = dotted.split(".")
    for cut in range(len(parts) - 1, 0, -1):
        name = ".".join(parts[:cut])
        try:
            obj = importlib.import_module(name)
        except ModuleNotFoundError as exc:
            if exc.name != name:
                raise
            continue
        for attr in parts[cut:]:
            obj = getattr(obj, attr)
        return obj
    raise ImportError("cannot resolve " + dotted)


def is_refusal(exc):
    errors = sys.modules.get("controller.errors")
    return errors is not None and isinstance(exc, errors.ControllerError)


def outcome(func, args, kwargs):
    """Call `func`; return (frame tag, payload)."""
    try:
        result = func(*args, **kwargs)
    except BadCase:
        raise
    except Exception as exc:
        if is_refusal(exc):
            return "refusal", compact({"class": type(exc).__name__, "code": encode(exc.code),
                                       "message": encode(exc.message), "evidence": encode(exc.evidence)})
        return "exception", ("%s: %s" % (type(exc).__name__, exc)).encode("utf-8")
    if isinstance(result, (bytes, bytearray)):
        return "bytes", bytes(result)
    if isinstance(result, str):
        return "str", result.encode("utf-8")
    return "json", compact(encode(result))


def main(argv):
    paths, rest = [], list(argv)
    while len(rest) > 1 and rest[0] == "--path":
        paths.append(rest[1])
        rest = rest[2:]
    if len(rest) != 1 or rest[0] == "--path":
        sys.stderr.write("usage: py_call.py [--path DIR]... DOTTED.FUNCTION\n")
        return 2
    sys.path[:0] = paths
    try:
        request = json.loads(sys.stdin.read() or "{}", parse_float=refuse_number, parse_constant=refuse_number)
        args = [decode(value) for value in request.get("args", [])]
        kwargs = {name: decode(value) for name, value in request.get("kwargs", {}).items()}
        tag, payload = outcome(resolve(rest[0]), args, kwargs)
    except Exception as exc:
        sys.stderr.write("py_call: %s: %s\n" % (type(exc).__name__, exc))
        return 2
    sys.stdout.buffer.write(b"#" + tag.encode("ascii") + b"\n" + payload)
    sys.stdout.buffer.flush()
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except SystemExit as stop:
        if not isinstance(stop.code, str):      # a wrapper's scene says in words why it cannot go on
            raise
        import scene_setup

        scene_setup.report(stop.code)
        sys.exit(scene_setup.FAILED)
