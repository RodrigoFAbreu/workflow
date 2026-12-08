#!/usr/bin/env python3
"""Complete the `protocol-p8-*` cases gen_cases.py wrote into CASESDIR, in place, from one run of
each side through the harness (its hermetic environment, trees, fixtures and chmod maps):

- `workflow-release` at `stdout:$.workflow_release` on every case whose Python stdout is a JSON
  envelope, and at `stdout:$.result.workflow_release` on the ones that carry the release in their
  result (`describe`) (D-022);
- `tmp-paths` at every JSON location of the Python envelope whose string holds the run's
  temporary root (the resolved `--repo-root` in a message, a path in a check's detail), by its
  exact path (list indexes included);
- `py-runtime-exception` at stderr, with a note, when Python wrote a traceback (an
  `internal_error`);
- `"rust": null` when the Rust side answers that the operation is not ported yet (`next-action`,
  `reconcile`, `record-external-result` past a successful parse): those cases SKIP as
  `rust-missing` until their slice wires the operation.

Run it with TMPDIR unset (the recordings keep a `/tmp` root) and under the D-013 memory cap.
Usage: finalize.py CASESDIR"""
import json
import pathlib
import sys

PARITY = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
import parity as harness  # noqa: E402

NOTE = ("an internal_error: traceback.print_exc() writes the traceback, whose frames name machine paths; "
        "the Rust side prints the header and the exception's own line (D-005)")
NOT_PORTED = b"is not ported (step 6, slice"
# The Python side of an internal_error case: the script run as `__main__` with
# `traceback.print_exc` printing the header and the exception's own line only, so the recording
# names no machine path (the frames name the checkout and the stdlib).
RUNNER = (
    "import os, runpy, sys, traceback\n"
    "sys.argv = sys.argv[1:]\n"
    "sys.path.insert(0, os.path.dirname(sys.argv[0]))\n"
    "def print_exc(limit=None, file=None, chain=True):\n"
    "    (file or sys.stderr).write('Traceback (most recent call last):\\n'"
    " + traceback.format_exception_only(sys.exception())[-1])\n"
    "traceback.print_exc = print_exc\n"
    "runpy.run_path(sys.argv[0], run_name='__main__')\n"
)
SCRIPT = "{WF}/scripts/workflow_protocol.py"


def paths_holding(node, needle, path):
    if isinstance(node, dict):
        for k, v in node.items():
            yield from paths_holding(v, needle, path + [k])
    elif isinstance(node, list):
        for i, v in enumerate(node):
            yield from paths_holding(v, needle, path + [str(i)])
    elif isinstance(node, str) and needle in node:
        yield path


def main(cases_dir):
    stats = {"rust-null": 0, "tmp-paths": 0, "runtime": 0, "no-envelope": 0}
    for d in sorted(pathlib.Path(cases_dir).glob("protocol-p8-*")):
        path = d / "case.json"
        c = json.loads(path.read_text())
        c["normalize"] = []
        case = harness.Case(d)
        py = harness.run_side(case, "python")
        uses = []
        try:
            body = json.loads(py["stdout"].decode("utf-8"))
        except (UnicodeDecodeError, ValueError):
            body = None
            stats["no-envelope"] += 1
        if isinstance(body, dict):
            uses.append({"name": "workflow-release", "where": "stdout:$.workflow_release"})
            result = body.get("result")
            if isinstance(result, dict) and isinstance(result.get("workflow_release"), str):
                uses.append({"name": "workflow-release", "where": "stdout:$.result.workflow_release"})
            for p in sorted(set(tuple(x) for x in paths_holding(body, py["root"], []))):
                uses.append({"name": "tmp-paths", "where": "stdout:$." + ".".join(p)})
                stats["tmp-paths"] += 1
        if py["stderr"] and RUNNER not in c["argv"]["python"]:
            argv = c["argv"]["python"]
            at = argv.index(SCRIPT)
            assert argv[at - 1] == "{PYTHON}", c["id"]
            c["argv"]["python"] = argv[:at] + ["-c", RUNNER] + argv[at:]
            path.write_text(json.dumps(c, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
            case = harness.Case(d)
            py = harness.run_side(case, "python")
        if py["stderr"]:
            uses.append({"name": "py-runtime-exception", "where": "stderr"})
            if not c.get("defect"):
                c["runtime_exception_note"] = NOTE
            stats["runtime"] += 1
        else:
            c.pop("runtime_exception_note", None)
        c["normalize"] = uses
        rs = harness.run_side(case, "rust") if c["argv"]["rust"] is not None else None
        if rs is not None and NOT_PORTED in rs["stdout"]:
            c["argv"]["rust"] = None
            stats["rust-null"] += 1
        try:
            text = json.dumps(c, indent=2, ensure_ascii=False) + "\n"
            text.encode("utf-8")
        except UnicodeEncodeError:
            text = json.dumps(c, indent=2) + "\n"
        path.write_text(text, encoding="utf-8")
    print(stats)


if __name__ == "__main__":
    main(sys.argv[1])
