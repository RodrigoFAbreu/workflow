#!/usr/bin/env python3
"""Generate the full protocol-p9c-* corpus from SCRATCH/fixtures.json (build_fixtures.py).

Each unique recorded step becomes one function case of an existing shim op (no new op, wrapper or
harness change): `next` -> `p5a_op_next_action` (`protocol.op_next_action`; the `--work-item` and
`--expect-state-identity` forms), `reconcile` -> `p6_op_reconcile` (`protocol.op_reconcile`, the
decision file an ignored untracked file of the repository), `rer` ->
`protocol_op_record_external_result` (`protocol.op_record_external_result`, the input an ignored
untracked file, `now` fixed, an `origin` added by `setup` where the history had one, the written
files compared). Labels: `protocol-p9c-<history>-s<NN>-r<row>-<op>[-<value>]`, the value the
verdict a `rer` step records, the class a `reconcile` answers, `launch` for the identity check
before a launch, and the forge double's state where it is not the default.

`CLI` adds the thin command-line chain of each history: every fifth of the history's unique
steps (`next-action` and `reconcile`), and its first `record-external-result` with the
`workflow-release` and `utc-now` normalizers (the CLI's clock is the real one; a written state's
`basis.state_identity` is scrubbed by P7's `sh -c` wrapper on both sides). No history's write
prints a warning, so `tmp-paths` would match nothing, which the harness refuses as stale.
`--check OUTDIR` holds every recorded Python answer to the one the history saw.

Usage: gen_cases.py FIXTURES.json OUTDIR [--check]
"""
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "protocol_p9"))

import record  # noqa: E402

PREFIX = "protocol-p9c-"
SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
RELEASE = {"name": "workflow-release", "where": "stdout:$.workflow_release"}
OPS = {
    "next": ("parity_wrappers.p5a_op_next_action", "protocol.op_next_action"),
    "reconcile": ("parity_wrappers.p6_op_reconcile", "protocol.op_reconcile"),
    "rer": ("parity_wrappers.protocol_op_record_external_result", "protocol.op_record_external_result"),
}
PY = ["{PYTHON}", "{WF}/scripts/workflow_protocol.py"]
RS = ["{RUST_TARGET}/workflow-core-protocol-cli"]
#: P7's wrapper: the envelope's state identity hashes the stamps the real clock wrote.
SCRUB = ('out=$("$@"; code=$?; printf x; exit $code); code=$?; printf "%s" "${out%x}" | '
         'sed -E \'s/"state_identity": "[0-9a-f]{64}"/"state_identity": "<identity>"/\'; exit $code')
ADD_ORIGIN = "git remote add origin %s && " % record.ORIGIN
CLI_EVERY = 5


def token(value):
    return str(value).lower().replace("_", "-")


def label_of(step):
    op = step["op"]
    tail = op[0]
    answer = json.loads(step["answer"]) if not step["answer"].startswith("#") else {}
    if op[0] == "next" and op[2]:
        tail += "-launch"
    elif op[0] == "reconcile":
        tail += "-" + token(answer.get("class") or answer.get("ProtocolError", {}).get("code", "other"))
    elif op[0] == "rer":
        tail += "-" + token(answer.get("verdict") or op[1])
    if step.get("label"):
        tail += "-" + step["label"]
    forge = step.get("forge")
    if forge and forge != {"checks": "success", "review": None}:
        tail += "".join("-" + token(v) for v in (forge.get("review"), forge.get("checks")) if v and v != "success")
    return "%s%s-s%02d-r%s-%s" % (PREFIX, step["history"], step["n"], step["row"] or "none", tail)


def repo_of(step):
    repo = json.loads(json.dumps(step["repo"]))
    op = step["op"]
    if op[0] == "reconcile":
        repo.setdefault("untracked", {})[record.DECISION] = json.dumps(op[1])
    elif op[0] == "rer":
        repo.setdefault("untracked", {})[record.VERDICT] = op[2]
    return repo


def function_case(cid, step, repo=None):
    op = step["op"]
    py, rs = OPS[op[0]]
    kwargs = {}
    if op[0] == "next":
        args = [".", op[1], op[2]]
    elif op[0] == "reconcile":
        args = [".", record.DECISION]
        if op[2]:
            kwargs = {"work_item_id": op[2]}
    else:
        args = [".", record.WI, op[1], record.VERDICT, op[3]]
        kwargs = {"now": step.get("now", record.NOW)}  # the step's own clock value
        if step["origin"]:
            kwargs["setup"] = record.SETUP_ORIGIN
    return {"id": cid, "kind": "function", "description": "%s step %d %s" % (step["history"], step["n"], op[0]),
            "function": {"python": py, "rust_op": rs, "rust_shim": SHIM},
            "args": args, "kwargs": kwargs, "env": {}, "normalize": [], "cwd_tree": False,
            "repo": repo if repo is not None else repo_of(step)}


def cli_argv(step):
    op = step["op"]
    if op[0] == "next":
        return ["next-action", *(["--work-item", op[1]] if op[1] else []),
                *(["--expect-state-identity", op[2]] if op[2] else [])]
    if op[0] == "reconcile":
        return ["reconcile", "--decision", record.DECISION, *(["--work-item", op[2]] if op[2] else [])]
    return ["record-external-result", "--work-item", record.WI, "--kind", op[1], "--input", record.VERDICT]


def cli_case(cid, step, repo=None):
    argv = cli_argv(step)
    py, rs = PY + argv, RS + argv
    normalize = [RELEASE]
    if step["op"][0] == "rer":
        wrap = (ADD_ORIGIN if step["origin"] else "") + SCRUB
        py, rs = ["sh", "-c", wrap, "sh", *py], ["sh", "-c", wrap, "sh", *rs]
        normalize += [{"name": "utc-now", "where": where} for where in step["stamps"]]
    return {"id": cid, "kind": "cli", "description": "%s step %d %s (CLI)" % (step["history"], step["n"], argv[0]),
            "argv": {"python": py, "rust": rs}, "cwd_tree": False, "env": {}, "normalize": normalize,
            "repo": repo if repo is not None else repo_of(step)}


def chain(steps):
    """The CLI layer: per history, every CLI_EVERY-th of its unique next/reconcile steps and its
    first record-external-result."""
    out, by_history = [], {}
    for step in steps:
        by_history.setdefault(step["history"], []).append(step)
    for history, own in by_history.items():
        calls = [s for s in own if s["op"][0] != "rer"]
        out += calls[::CLI_EVERY]
        out += [s for s in own if s["op"][0] == "rer"][:1]
    return out


def cases(fixtures):
    steps = fixtures["steps"]
    out = [(function_case(label_of(step), step), step) for step in steps]
    for step in chain(steps):
        out.append((cli_case(label_of(step).replace(PREFIX, PREFIX + "cli-", 1), step), step))
    import pins
    out += [(case, None) for case in pins.pin_cases(steps, sys.modules[__name__])]
    ids = [case["id"] for case, _ in out]
    assert len(ids) == len(set(ids)), "duplicate ids"
    return out


def decision_of(text):
    body = json.loads(text)
    if isinstance(body, dict) and "ok" in body:
        body = body["result"] if body["ok"] else {"ProtocolError": {"code": body["error"]["code"]}}
    if isinstance(body, dict) and "row" in body:
        return body["row"], body["disposition"], body["reason"]["code"], (body.get("basis") or {}).get("head_commit")
    if isinstance(body, dict) and "class" in body:
        return "reconcile", body["class"], body["next"] and body["next"]["row"]
    if isinstance(body, dict) and "ProtocolError" in body:
        return "error", body["ProtocolError"]["code"]
    return "other", body.get("stage"), body.get("verdict")


def check(fixtures, outdir):
    wrong, checked = [], 0
    for case, step in cases(fixtures):
        if step is None:
            continue
        stdout = (outdir / case["id"] / "expected" / "stdout").read_text()
        text = stdout if case["kind"] == "cli" else stdout.split("\n", 1)[1]
        if case["kind"] == "cli" and step["op"][0] == "rer":
            text = text.replace('"<identity>"', '"%s"' % ("0" * 64))
            want = decision_of(step["answer"])
            got = decision_of(text)
        else:
            got, want = decision_of(text), decision_of(step["answer"])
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
