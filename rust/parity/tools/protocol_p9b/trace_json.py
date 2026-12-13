#!/usr/bin/env python3
"""Every JSON document the frozen Python decodes while the corpus's function cases run: each
`json.loads`/`json.load` call, the file it decodes (the last file read whose content it is: the
working tree, a `git show` of a committed version, or the case's own input) and the scripts
function that called it. The answer is the list of file families P9b's states reach, which the
divergence pins of slices P3, P5c, P5f, P6 and P7 must cover.

Usage: trace_json.py CASESDIR OUT.json
"""
import collections
import contextlib
import json
import pathlib
import subprocess
import sys
import traceback

import inproc

SCRIPTS = str(inproc.recorder.frozen_scripts())
LAST = {"path": None, "data": None}
SEEN = collections.Counter()
CURRENT = {"case": None}


def family(path):
    name = pathlib.PurePosixPath(path).name
    if name == "WORKFLOW_STATE.json":
        return "state"
    if name == "GATE_POLICY.json":
        return "gate-policy"
    for suffix in ("-registry.json", "-artifacts.json", "-mapping.json"):
        if name.endswith(suffix):
            return suffix[1:-5]
    return name


def caller():
    for frame in reversed(traceback.extract_stack()[:-2]):
        if frame.filename.startswith(SCRIPTS):
            return f"{pathlib.Path(frame.filename).stem}.{frame.name}"
    return "?"


@contextlib.contextmanager
def hook():
    loads, load, read_text, read_bytes, run = (json.loads, json.load, pathlib.Path.read_text,
                                               pathlib.Path.read_bytes, subprocess.run)

    def remember(path, data):
        LAST.update(path=str(path), data=data)
        return data

    def traced_loads(s, *args, **kwargs):
        text = s.decode("utf-8", "surrogatepass") if isinstance(s, (bytes, bytearray)) else s
        data = LAST["data"]
        data = data.decode("utf-8", "surrogatepass") if isinstance(data, (bytes, bytearray)) else data
        source = family(LAST["path"]) if data is not None and text == data else "?"
        SEEN[(source, caller(), CURRENT["case"].rsplit("-", 1)[-1])] += 1
        return loads(s, *args, **kwargs)

    def traced_load(fp, *args, **kwargs):
        return traced_loads(remember(getattr(fp, "name", "?"), fp.read()), *args, **kwargs)

    def traced_run(argv, *args, **kwargs):
        out = run(argv, *args, **kwargs)
        if isinstance(argv, (list, tuple)) and "show" in argv and out.stdout is not None:
            remember("git:" + str(argv[-1]).split(":", 1)[-1], out.stdout)
        return out

    def traced_read_text(self, *args, **kwargs):
        return remember(self, read_text(self, *args, **kwargs))

    def traced_read_bytes(self):
        return remember(self, read_bytes(self))

    patches = ((json, "loads", traced_loads), (json, "load", traced_load), (subprocess, "run", traced_run),
               (pathlib.Path, "read_text", traced_read_text), (pathlib.Path, "read_bytes", traced_read_bytes))
    try:
        for owner, attr, value in patches:
            setattr(owner, attr, value)
        yield
    finally:
        for owner, attr, value in ((json, "loads", loads), (json, "load", load), (subprocess, "run", run),
                                   (pathlib.Path, "read_text", read_text), (pathlib.Path, "read_bytes", read_bytes)):
            setattr(owner, attr, value)


def main(directory, out):
    for case in inproc.function_cases(directory):
        CURRENT["case"] = case.id
        inproc.run(case, hook)
    rows = sorted([*key, n] for key, n in SEEN.items())
    pathlib.Path(out).write_text(json.dumps(rows, indent=1) + "\n")
    by_family = collections.defaultdict(set)
    for (source, where, op), _ in SEEN.items():
        by_family[source].add(where)
    for source, where in sorted(by_family.items()):
        print(source, sorted(where))


if __name__ == "__main__":
    main(*sys.argv[1:])
