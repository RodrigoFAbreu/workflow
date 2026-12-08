#!/usr/bin/env python3
"""Add the `utc-now` and `tmp-paths` normalizer locations to the `protocol-p7-cli-*` cases gen_cases.py
wrote into CASESDIR, in place, from one run of the Python side through the harness: `tmp-paths` at
every envelope location holding the run's temp root (a message naming the state path) and in the
ingest's stderr warning, and
`utc-now` at every string of a JSON
file the run left whose value is a stamp of the run's own clock (today's UTC date; the fixtures'
stamps are earlier) is declared at `file:PATH:$.json.path`. The envelope holds no stamp (a written
state's `basis.state_identity`, a digest over its stamps, is replaced by the case's own wrapper).

Run it with TMPDIR unset and under the D-013 memory cap, then `parity.py record CASESDIR`.
Usage: finalize.py CASESDIR"""
import datetime
import json
import pathlib
import re
import sys

PARITY = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
import parity as harness  # noqa: E402

STAMP = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z")


def stamps(node, today, path):
    if isinstance(node, dict):
        for k, v in node.items():
            yield from stamps(v, today, path + [k])
    elif isinstance(node, list):
        for i, v in enumerate(node):
            yield from stamps(v, today, path + [str(i)])
    elif isinstance(node, str) and STAMP.fullmatch(node) and node.startswith(today):
        yield path


def holding(node, needle, path):
    if isinstance(node, dict):
        for k, v in node.items():
            yield from holding(v, needle, path + [k])
    elif isinstance(node, list):
        for i, v in enumerate(node):
            yield from holding(v, needle, path + [str(i)])
    elif isinstance(node, str) and needle in node:
        yield path


def main(cases_dir):
    today = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d")
    total = 0
    for d in sorted(pathlib.Path(cases_dir).glob("protocol-p7-cli-*")):
        path = d / "case.json"
        c = json.loads(path.read_text())
        c["normalize"] = [u for u in c["normalize"] if u["name"] not in ("utc-now", "tmp-paths")]
        path.write_text(json.dumps(c, indent=2, ensure_ascii=False) + "\n")
        py = harness.run_side(harness.Case(d), "python")
        uses = []
        # the run's temp root in the envelope (a message naming the resolved state path)
        body = json.loads(py["stdout"].decode("utf-8"))
        for p in sorted(set(tuple(x) for x in holding(body, py["root"], []))):
            uses.append({"name": "tmp-paths", "where": "stdout:$." + ".".join(p)})
        # ... and in the ingest's warning (the absolute path of the baseline it could not write)
        if py["root"].encode() in py["stderr"]:
            assert py["stderr"].startswith(b"warning: "), d.name
            uses.append({"name": "tmp-paths", "where": "stderr:re:^warning: "})
        for rel, entry in sorted(py["files"].items()):
            if entry.get("type") != "file" or "data" not in entry:
                continue
            try:
                doc = json.loads(entry["data"].decode("utf-8"))
            except (UnicodeDecodeError, ValueError):
                continue
            for p in stamps(doc, today, []):
                assert all("." not in seg and ":" not in seg for seg in p), (d.name, rel, p)
                uses.append({"name": "utc-now", "where": "file:%s:$.%s" % (rel, ".".join(p))})
        c["normalize"] += uses
        total += len(uses)
        path.write_text(json.dumps(c, indent=2, ensure_ascii=False) + "\n")
    print("utc-now locations:", total)


if __name__ == "__main__":
    main(sys.argv[1])
