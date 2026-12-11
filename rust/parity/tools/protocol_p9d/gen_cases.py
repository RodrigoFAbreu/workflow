#!/usr/bin/env python3
"""Generate the full protocol-p9d-* corpus from SCRATCH/fixtures.json (build_fixtures.py), with
slice P9c's case builders (`protocol_p9c/gen_cases.py`: the function cases of the existing shim
ops `p5a_op_next_action`, `p6_op_reconcile` and `protocol_op_record_external_result`, and the
command-line chain of each history; no new op, wrapper or harness change). A
`record-external-result` case passes its step's own clock value as `now`.

Labels: `protocol-p9d-<history>-s<NN>-r<row>-<op>[-<value>][-w-<writer>][-<forge>]`: the value the
verdict a `rer` step records (or the kind of evidence), the class a `reconcile` answers, `launch`
for the identity check before a launch, `w-<writer>` for a state a writer left
(`histories.writer_snaps`), and the forge double's review and checks where they are not the
default (`changes-requested`, `approved`, `pending`, `failure`).

`--check OUTDIR` holds every recorded Python answer to the one the history saw.

Usage: gen_cases.py FIXTURES.json OUTDIR [--check]
"""
import json
import pathlib
import sys

import importlib.util

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "protocol_p9"))

import record  # noqa: E402,F401  (sys.path)


def _p9c():
    """Slice P9c's `gen_cases.py`, loaded under its own name (this module has the same file name)."""
    spec = importlib.util.spec_from_file_location("p9c_gen_cases", HERE.parent / "protocol_p9c" / "gen_cases.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


p9c = _p9c()

PREFIX = "protocol-p9d-"


def label_of(step):
    """Slice P9c's label with this slice's prefix (a `rer` of evidence names its kind)."""
    op = step["op"]
    tail = op[0]
    answer = json.loads(step["answer"]) if not step["answer"].startswith("#") else {}
    if op[0] == "next" and op[2]:
        tail += "-launch"
    elif op[0] == "reconcile":
        tail += "-" + p9c.token(answer.get("class") or answer.get("ProtocolError", {}).get("code", "other"))
    elif op[0] == "rer":
        tail += "-" + p9c.token(answer.get("verdict") or op[1])
    if step.get("label"):
        tail += "-" + step["label"]
    forge = step.get("forge")
    if forge and forge != {"checks": "success", "review": None}:
        tail += "".join("-" + p9c.token(v) for v in (forge.get("review"), forge.get("checks")) if v and v != "success")
    return "%s%s-s%02d-r%s-%s" % (PREFIX, step["history"], step["n"], step["row"] or "none", tail)


def cases(fixtures):
    steps = fixtures["steps"]
    out = [(p9c.function_case(label_of(step), step), step) for step in steps]
    for step in p9c.chain(steps):
        out.append((p9c.cli_case(label_of(step).replace(PREFIX, PREFIX + "cli-", 1), step), step))
    import pins
    out += [(case, None) for case in pins.pin_cases(steps, sys.modules[__name__])]
    ids = [case["id"] for case, _ in out]
    assert len(ids) == len(set(ids)), "duplicate ids"
    return out


#: the builders pins.py uses
function_case, cli_case, repo_of = p9c.function_case, p9c.cli_case, p9c.repo_of


def check(fixtures, outdir):
    wrong, checked = [], 0
    for case, step in cases(fixtures):
        if step is None:
            continue
        stdout = (outdir / case["id"] / "expected" / "stdout").read_text()
        text = stdout if case["kind"] == "cli" else stdout.split("\n", 1)[1]
        if case["kind"] == "cli" and step["op"][0] == "rer":
            text = text.replace('"<identity>"', '"%s"' % ("0" * 64))
        got, want = p9c.decision_of(text), p9c.decision_of(step["answer"])
        checked += 1
        if got != want:
            wrong.append((case["id"], want, got))
    assert not wrong, "\n".join(map(repr, wrong))
    print("checked", checked, "recorded answers against the histories'")


def main(argv):
    fixtures = json.loads(pathlib.Path(argv[0]).read_text())
    outdir = pathlib.Path(argv[1])
    if "--check" in argv[2:]:
        check(fixtures, outdir)
        return
    made = cases(fixtures)
    for case, _ in made:
        dest = outdir / case["id"]
        dest.mkdir(parents=True)
        (dest / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(len(made), "cases")


if __name__ == "__main__":
    main(sys.argv[1:])
