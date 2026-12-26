#!/usr/bin/env python3
"""Write the m10a-* cases: running the retention script and checking its report.

    gen_m10a_cases.py           write every case.json
    gen_m10a_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. Each answer is a small script of its own
that prints given bytes and exits. The world is that of `fixtures/m6_world.py`: a call that writes anything leaves
WROTE.
"""
import argparse
import copy
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
SHIM = "{RUST_TARGET}/workflow-manager-parity-shim"
FOUND = {}
NAME = "scripts/workflow_retention.py"
OF_TARGET = [["write", f"t/{NAME}", "open(__file__ + '.ran', 'w').close()\n"]]
MAX = 2 ** 63 - 1


def case(label, op, args, world=None, defect=None, python=None):
    name = f"m10a-{label}"
    assert name not in FOUND, name
    spec = {"id": name, "kind": "function",
            "function": {"python": f"retention_wrappers.{python or op}", "rust_op": f"retention.{op}", "rust_shim": [SHIM]},
            "args": args}
    if world is not None:
        spec["function"]["rust_shim"] = ["{PYTHON}", "{COMPONENT}/fixtures/m6_world.py", SHIM]
        spec["kwargs"] = {"world": world}
    if defect:
        spec["defect"] = defect
    FOUND[name] = spec


def script(out=b"", err=b"", status=0):
    write = "".join(f"sys.{stream}.buffer.write({data!r})\n" for stream, data in (("stderr", err), ("stdout", out)) if data)
    return f"import sys\n{write}sys.exit({status})\n"


def scripts(label, texts, op="fetch", extra=(), defect=None, **call):
    """One call for each script text."""
    world = [*OF_TARGET, *extra, *(["write", f"s{n}/{NAME}", text] for n, text in enumerate(texts))]
    subject = {"target": "t"} if op == "fetch" else {"root": "t"}
    case(label, op, [[subject | {"script": f"{{W}}/s{n}/{NAME}"} | call for n in range(len(texts))]], world, defect)


def reports(label, found, **more):
    """`found` holds documents, or their JSON as text."""
    texts = [text if isinstance(text, str) else json.dumps(text) for text in found]
    scripts(label, [script(text.encode("utf-8")) for text in texts], **more)


def report(**changes):
    return {"schema_version": 1, "kind": "retention-report", "complete": True, "read_errors": [], "repository": "o/r",
            "archive_dir": "/a", "ttl_days": 30, "keep_recent": 3, "finished": [], "kept_recent": [],
            "not_finished": [], "totals": {"finished": 0, "finished_folder_bytes": 0, "archives": 0, "prunable": 0},
            "removing": []} | changes


def full():
    """A report with one entry in every list."""
    return report(complete=False, read_errors=[{"path": "/p", "error": "denied"}],
                  finished=[{"work_item_id": "f", "review_folder": {"present": True, "tracked_files": 1, "bytes": 7},
                             "archive": {"present": False, "readable": True}}],
                  kept_recent=[{"work_item_id": "k"}], not_finished=[{"work_item_id": "n", "reason": "open_phase"}],
                  totals={"finished": 1, "finished_folder_bytes": 7, "archives": 0, "prunable": 0}, removing=["r"])


BOOLS = [("complete",), ("finished", 0, "review_folder", "present"), ("finished", 0, "archive", "present"),
         ("finished", 0, "archive", "readable")]
INTS = [("ttl_days",), ("keep_recent",), ("finished", 0, "review_folder", "tracked_files"),
        ("finished", 0, "review_folder", "bytes"), ("totals", "finished"), ("totals", "finished_folder_bytes"),
        ("totals", "archives"), ("totals", "prunable")]
LISTS = [("read_errors",), ("finished",), ("kept_recent",), ("not_finished",)]
DICTS = [("finished", 0, "review_folder"), ("finished", 0, "archive"), ("totals",)]
STRINGS = {("read_errors", 0, "path"): 4096, ("read_errors", 0, "error"): 8192, ("repository",): 4096,
           ("archive_dir",): 4096, ("finished", 0, "work_item_id"): 256, ("kept_recent", 0, "work_item_id"): 256,
           ("not_finished", 0, "reason"): 256, ("not_finished", 0, "work_item_id"): 256}
VALUES = [None, True, 1, 1.0, "x", [], {}]


def put(path, value, into=None):
    found = copy.deepcopy(into or full())
    holder = found
    for key in path[:-1]:
        holder = holder[key]
    if value is KeyError:
        del holder[path[-1]]
    else:
        holder[path[-1]] = value
    return found


def fields():
    for label, paths, good in (("bools", BOOLS, bool), ("ints", INTS, int), ("lists", LISTS, list),
                               ("dicts", DICTS, dict), ("strings", STRINGS, str)):
        reports(f"field-{label}", [put(path, value) for path in paths
                                   for value in (KeyError, *(v for v in VALUES if type(v) is not good))])
    reports("field-ints-range", [put(path, value) for path in INTS for value in (-1, MAX + 1, 10 ** 400)])
    good = [put(path, value) for path in INTS if path != ("totals", "finished") for value in (0, MAX)]
    reports("field-ints-good", good + [json.dumps(full()).replace('"ttl_days": 30', '"ttl_days": -0')])
    reports("field-strings-long", [put(path, ("é" if limit == 256 else "a") * (limit + more))
                                    for path, limit in STRINGS.items() for more in (0, 1)])
    reports("field-strings-control", [put(path, "a\x1b[31mb") for path in STRINGS])
    controls = ["\n", "\r", "\t", "\0", "\x1f", "\x7f", "\x80", "\x85", "\x9f", "\u2028", "\u2029"]
    reports("field-string-each-control", [put(("repository",), f"a{c}b") for c in controls])
    others = ["\xa0", "\xad", "\u200b", "\u202e", "\ufeff", "\ue000", "\uffff", "\U0010ffff", "😀", "\u0378", ""]
    reports("field-string-other-characters", [put(("repository",), f"a{c}b") for c in others])
    reports("field-long-before-control", [put(("repository",), "\n" * 4097)])
    entries = ("read_errors", "finished", "kept_recent", "not_finished")
    reports("field-entries", [put((key, 0), value) for key in entries for value in (None, 1, "x", [])])
    removing = [None, 1, {}, "x", [1], ["a", None], [["a"]], ["a", "b\n"], ["a" * 257], ["a" * 256, "b"], []]
    reports("field-removing", [put(("removing",), value) for value in (KeyError, *removing)])
    ids = [("invalid_id", "a\nb"), ("invalid_id", "a" * 300), ("invalid_id", 1), ("invalid_id\n", "a"),
           ("no_pull_request", "a\nb"), ("no_pull_request", "a" * 257)]
    reports("field-invalid-id", [put(("not_finished",), [{"work_item_id": i, "reason": r}]) for r, i in ids])
    totals = [put(("totals", "finished"), 2), put(("totals", "finished"), 0), put(("totals", "finished"), MAX),
              put(("finished",), [])]
    reports("field-totals-finished", totals)
    # Of two faults the one that is checked first is named.
    order = [path for path in (("complete",), ("read_errors", 0, "path"), ("read_errors", 0, "error"), ("repository",),
                               ("archive_dir",), ("ttl_days",), ("keep_recent",), ("finished", 0, "work_item_id"),
                               ("finished", 0, "review_folder", "present"), ("finished", 0, "archive", "readable"),
                               ("kept_recent", 0, "work_item_id"), ("not_finished", 0, "reason"),
                               ("not_finished", 0, "work_item_id"), ("totals", "finished"), ("totals", "prunable"),
                               ("removing", 0))]
    reports("field-order", [put(a, None, put(b, None)) for a, b in zip(order, order[1:])]
            + [put(("removing", 0), "\n", put(("totals", "finished"), 5))])


def valid():
    reports("report-good", [report(), full(), put(("removing",), KeyError), report(kept_recent=[{"work_item_id": "k"}] * 3)])
    text = json.dumps(full())
    extra = [text[:-1] + tail for tail in (
        ', "new": {"x": [1.5, NaN, -Infinity, 1e400, -0.0, 123456789012345678901234567890]}}',
        ', "repository": "last"}', ', "repository": 1}', ', "é\\ud83d\\ude00": "\\u0000"}',
        ', "x": ' + "[" * 300 + "]" * 300 + "}")]
    reports("report-extra-and-repeated-keys", [*extra, '{"repository": 1, ' + text[1:]])
    reports("report-space-around", [" \t\r\n" + text + "\n\n", text + "\x0b", "\xa0" + text])
    spaces = 300_000
    scripts("report-large-output", [
        f"import sys\nsys.stderr.write('e' * {spaces})\nsys.stderr.flush()\nsys.stdout.write(' ' * {spaces} + {text!r})\n",
        f"import sys\nsys.stdout.write(' ' * {spaces} + {text!r})\nsys.stdout.flush()\nsys.stderr.write('e' * {spaces})\n"])
    warned = [script(text.encode(), b"warning: something\n"), script(text.encode(), b"\xff\x1b"),
              script(text.encode(), b"error: a: b\nnext step: c\n")]
    scripts("report-with-warnings", warned)


def documents():
    text = json.dumps(report())
    broken = ["", " ", "not json", "[1]", "1", "null", '"x"', "NaN", text + "x", text + text, text[:-1], "\ufeff" + text,
              text.replace('"', "'"), text.replace("o/r", "o\nr"), text.replace("30", "030"),
              text.replace("30", "1" * 4301)]
    nested = "import sys\nsys.stdout.write('[' * 200_000 + ']' * 200_000)\n"
    scripts("not-an-object", [*(script(found.encode("utf-8")) for found in broken), nested])
    scripts("not-utf-8", [script(data) for data in (b"\xff\xfe{}", text.encode("utf-16"), b'{"kind": "\xed\xa0\x80"}',
                                                    text.encode()[:-1] + b"\xc3")])
    kinds = [None, "", "other", "Retention-report", "retention-report\n", 1, 1.5, True, [], {"a": "b" * 50}, "y" * 38,
             "y" * 39, "x" * 5000, "a\x1b[31m\u2028b", "it's", 'it\'s "x"', "\u202e" * 50, 10 ** 400, ["x"] * 50]
    reports("kind", [report(kind=kind) for kind in kinds] + [{}, {"schema_version": 2}])
    reports("kind-nested", [json.dumps(report()).replace('"retention-report"', "[" * 900 + "]" * 900)])
    versions = [0, 2, -1, True, False, None, "1", 1.0, 1.5, [1], {}, 10 ** 400, float("nan")]
    reports("schema-version", [report(schema_version=version) for version in versions]
            + [{"kind": "retention-report"}, {"kind": "retention-report", "schema_version": 1}])
    deep = ("[" * 1001 + "]" * 1001)
    reports("report-deep", [text.replace('"retention-report"', deep)], defect="DIV-NESTING")
    lone = [put(path, "a\ud800") for path in STRINGS] + [put(("removing",), ["\udc00"]), report(kind="\ud800"),
                                                         report(phase="\ud800"), report() | {"\ud800": 1},
                                                         put(("not_finished",), [{"work_item_id": "\ud800",
                                                                                  "reason": "invalid_id"}])]
    reports("report-lone-surrogate", lone, defect="DIV-LONE-SURROGATE")


def forge():
    def failed(*reasons, **more):
        return report(not_finished=[{"work_item_id": f"w{n}", "reason": r} for n, r in enumerate(reasons)], **more)

    limited, missing = "query_failed:rate_limited", "query_failed:gh_missing"
    one = full()["finished"]
    reports("forge-not-queried", [
        failed(limited), failed(limited, limited, limited), failed(missing), failed(limited, missing),
        failed("open_phase", missing, "query_failed:forge_timeout"), failed("query_failed:"), failed("query_failed:a:b"),
        failed(missing, "no_pull_request"), failed(missing, "pr_not_merged:OPEN"), failed(missing, "pr_not_merged"),
        failed("query_failed"), failed("open_phase"), failed(missing, kept_recent=[{"work_item_id": "k"}]),
        failed(missing, finished=one, totals=full()["totals"]), failed(missing, complete=False)])


def exits():
    refusal = b"error: repository_unknown: no origin\nnext step: add an origin\n"
    said = [refusal, b"next step: b\nerror: a: c\n", b"x\n" + refusal + b"error: z: y\nnext step: w\n",
            refusal.replace(b"\n", b"\r\n"), refusal.replace(b"\n", b"\x0b"), refusal.replace(b"\n", b"\xe2\x80\xa8"),
            b"error: a: \nnext step: \n", b"error: a: b: c\nnext step:  d \n", b"error: a_1: \xff\x1b[31m\nnext step: \xc3"]
    scripts("refused", [script(err=err, status=2) for err in said])
    other = [b"", b"\n \t\n", b"oops\nmore", b"error: a: b", b"next step: a", b" error: a: b\nnext step: c",
             b"error: a-b: c\nnext step: d", b"error: a:c\nnext step: d", b"error: : c\nnext step: d",
             "error: é: c\nnext step: d".encode(), "error: ١: c\nnext step: d".encode(), b"Error: a: b\nnext step: c",
             b"error: a: b\nnext step:c"]
    scripts("refused-without-a-refusal", [script(err=err, status=2) for err in other]
            + [script(json.dumps(report()).encode(), b"", 2), script(refusal, b"", 2)])
    lines = [b"", b"boom", b"\n\n  boom  \nlater", b"\x1c\x1d\xc2\x85\xe3\x80\x80x\xe3\x80\x80\n", b"\xff\xfe", b"a\rb",
             b"\x1b[31mred", refusal]
    scripts("other-status", [script(err=err, status=status) for status, err in zip((1, 77, 3, 1, 1, 255, 1, 1), lines)])
    signals = [f"import os, sys\nsys.stderr.write('last\\n')\nsys.stderr.flush()\nos.kill(os.getpid(), {n})\n"
               for n in (9, 15, 6)]
    scripts("ended-by-a-signal", signals + ["raise SystemExit(256 + 7)\n"])


def targets():
    good = ["write", f"s/{NAME}", script(json.dumps(report()).encode())]

    def fetched(label, world, *names, script=f"{{W}}/s/{NAME}"):
        case(label, "fetch", [[{"target": name, "script": script} for name in names]], [good, *world])

    fetched("target-without-a-script", [["mkdir", "t"], ["mkdir", "it's"], ["mkdir", f"d/{NAME}"], ["mkdir", "e/scripts"],
                                        ["write", "f/scripts", ""]],
            "t", "t/", "./t/../t", "it's", "d", "e", "f", "absent", "b:n\xe9", "", ".")
    fetched("target-with-a-link", [["write", f"real/{NAME}", ""], ["symlink", f"../../real/{NAME}", f"a/{NAME}"],
                                   ["symlink", "../real/scripts", "b/scripts"], ["symlink", "nowhere", f"c/{NAME}"],
                                   ["symlink", "real", "alias"], ["symlink", "loop", "loop"]],
            "a", "b", "c", "alias", "loop")
    seen = ("import json, sys\nsys.stdout.write(json.dumps(" + repr(report())
            + " | {'argv': [a.replace('{W}', '<w>') for a in sys.argv]}))\n")
    case("target-names", "fetch", [[{"target": name, "script": f"{{W}}/s/{NAME}"} for name in
                                    ("t", "{W}/t", "t/../t/.", "alias", "a b")]],
         [*OF_TARGET, ["symlink", "t", "alias"], ["write", f"a b/{NAME}", ""],
          ["write", f"s/{NAME}", seen]])
    case("script-folder-missing", "fetch", [[{"target": "t", "script": f"none/{NAME}"}]], OF_TARGET,
         defect="DIV-RETENTION-NOT-STARTED")
    case("launch-folder-missing", "launch", [[{"root": "t", "script": script} for script in
                                              (f"none/{NAME}", "none/./x/../y.py", "file/x.py", "none//it's/x.py")]],
         [*OF_TARGET, ["write", "file", ""]])


SEEN = """import json, os, sys
hide = lambda text: text.replace("{W}", "<w>")
print(json.dumps({
    "argv": [hide(a) for a in sys.argv], "cwd": hide(os.getcwd()), "input": sys.stdin.read(),
    "null": os.path.samestat(os.fstat(0), os.stat("/dev/null")),
    "flags": [sys.flags.isolated, sys.flags.dont_write_bytecode],
    "leads": [os.getpgrp() == os.getpid(), os.getsid(0) == os.getpid()],
    "env": {name: os.environ.get(name) for name in ("KEEP", "EMPTY", "GIT_DIR", "PYTHONPATH", "GONE")},
    "beside": os.path.dirname(os.path.abspath(__file__)) in sys.path}))
"""


def launches():
    world = [*OF_TARGET, ["write", f"s/{NAME}", SEEN], ["write", "s/scripts/json.py", "raise SystemExit(9)\n"],
             ["env", "KEEP", "b:\xe9 x"], ["env", "EMPTY", ""], ["env", "GIT_DIR", "/x"], ["env", "PYTHONPATH", "/y"]]
    case("launch-what-it-gets", "launch",
         [[{"root": "t", "script": f"s/{NAME}", "args": args} | more for args, more in (
             ([], {"script": f"{{W}}/s/{NAME}"}), (["archive", "a b", "", "--apply", "-c", "é"], {"script": f"{{W}}/s/./{NAME}"}))]],
         world)
    # The script's own interpreter sets LC_CTYPE too: what counts is the environment that it was started with.
    given = ("import json\npairs = dict(pair.split('=', 1) for pair in open('/proc/self/environ').read().split('\\0') if pair)\n"
             "print(json.dumps({name: pairs.get(name) for name in ('LANG', 'LC_ALL', 'LC_CTYPE')}))\n")
    case("launch-in-the-c-locale", "launch", [[{"root": "t", "script": f"{{W}}/s/{NAME}"}]],
         [*OF_TARGET, ["write", f"s/{NAME}", given], ["env", "LC_ALL", None], ["env", "LANG", "C"]],
         python="launch_from_a_new_manager")
    raw = [script(bytes(range(256)), bytes(range(255, -1, -1)), 5), "import sys\nsys.stderr.write('e' * 70_000)\nsys.stdout.write('o' * 70_000)\n"]
    scripts("launch-bytes", raw, op="launch")
    child = "import subprocess, sys\nsubprocess.Popen([sys.executable, '-c', {!r}])\n"
    waits = "import time; time.sleep(60)"
    stubborn = "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(60)"
    slow = [waits, stubborn, child.format(waits), child.format(stubborn), child.format(waits) + waits]
    scripts("launch-too-long", slow, op="launch", timeout=1)
    printed = script(json.dumps(report()).encode()).replace("sys.exit(0)\n", "sys.stdout.flush()\n")
    scripts("fetch-too-long", [waits, printed + child.format(waits)], timeout=1)


def pythons():
    old = [["write", "bin/python3", "#!/bin/sh\necho 3.10\n"], ["chmod", "bin/python3", "755"]]
    silent = [["write", "bin/python3", "#!/bin/sh\necho no such version >&2\nexit 127\n"], ["chmod", "bin/python3", "755"]]
    for label, made in (("missing", []), ("old", old), ("silent", silent), ("not-executable", old[:1])):
        reports(f"python-{label}", [report()], extra=[*made, ["env", "PATH", "{W}/bin"]], defect="DIV-RETENTION-PYTHON")


def small():
    case("constants", "constants", [], defect="DIV-RETENTION-NOT-STARTED")
    for label, target in (("plain", "/t"), ("quoted", "/it's here"), ("not-utf-8", "b:/n\xe9"), ("empty", "")):
        case(f"notes-{label}", "notes", [target], [])
    keys = ["2.21.0", "02.021.000", "2.21", "2.21.0.1", "2.21.0\n", "2.21.0\n\n", "\n2.21.0", "v2.21.0", "2..0", "", "٢.٢١.٠",
            "2.21.²", "2.21.-1", "2.21.0-rc1", " 2.21.0", None, 2, ["2.21.0"], "2.21." + "9" * 400, "1.1." + "1" * 4301]
    case("release-keys", "release_keys", [keys])


def generate():
    if not FOUND:
        for group in (small, valid, documents, fields, forge, exits, targets, launches, pythons):
            group()
    return {name: json.dumps(spec, indent=1) + "\n" for name, spec in FOUND.items()}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    wanted = generate()
    stale = [p.parent.name for p in CASES.glob("m10a-*/case.json") if p.parent.name not in wanted]
    for name, text in wanted.items():
        path = CASES / name / "case.json"
        if not path.is_file() or path.read_text(encoding="utf-8") != text:
            stale.append(name)
            if not options.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
    if options.check and stale:
        print(f"stale: {' '.join(sorted(stale))}; run tools/gen_m10a_cases.py", file=sys.stderr)
        return 1
    print(f"{len(wanted)} m10a cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
