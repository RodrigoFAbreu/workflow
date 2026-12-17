"""Argument and error-attribute adapters for frozen Workflow backlog functions."""
import base64 as _base64
import pathlib as _pathlib
import threading as _threading

import workflow_backlog as _bk


def _input(value):
    if isinstance(value, dict):
        if "points" in value:
            return "".join(map(chr, value["points"]))
        if "repeat" in value:
            pattern, count = value["repeat"]
            return pattern * count
        return _base64.b64decode(value["b64"])
    return value


def _call(attributes, func, *args):
    try:
        return func(*args)
    except (_bk.BacklogError, _bk.BacklogFormatError) as exc:
        if not attributes:
            raise
        return {"class": type(exc).__name__, "str": str(exc), "attrs": vars(exc)}


def bk1_parse(input, *, attributes=False):
    raw = _input(input)
    parser = _bk.parse_backlog_bytes if isinstance(raw, bytes) else _bk.parse_backlog
    return _call(attributes, parser, raw)


def bk1_path(root, rel, *, unlisted=False):
    if not unlisted:
        return _bk.path_problem(_pathlib.Path(root), rel)

    answers = []

    def probe():
        tid = str(_threading.get_native_id())
        answer = _bk.path_problem("/proc", tid)
        answers.append(None if answer is None else answer.replace(tid, "<tid>"))

    thread = _threading.Thread(target=probe)
    thread.start()
    thread.join()
    return answers[0]


def bk1_validate(data, lines, root=".", *, attributes=False):
    return _call(attributes, _bk.validate_backlog, data, lines, _pathlib.Path(root))


def bk1_parse_and_validate(input, root=".", file="the backlog file", *, attributes=False):
    return _call(attributes, _bk.parse_and_validate, _input(input), _pathlib.Path(root), file)


def bk1_select(data, *, attributes=False):
    return _call(attributes, _bk.select_next, data)


def bk1_edit(text, id, status, release=None, *, parsed=None, attributes=False):
    def edit():
        data, lines = _bk.parse_backlog(text) if parsed is None else parsed
        return _bk.set_status_text(text, data, lines, id, status, release)
    return _call(attributes, edit)


def bk1_roadmap(data, file, roadmap, *, attributes=False):
    return _call(attributes, _bk.render_roadmap, data, file, roadmap)
