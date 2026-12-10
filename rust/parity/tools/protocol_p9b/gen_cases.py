#!/usr/bin/env python3
"""Generate the full protocol-p9b-* corpus from SCRATCH/fixtures.json (build_fixtures.py).

Each state's ops become function cases of the existing shim ops (no new op, wrapper or harness
change): `next` -> `p5a_op_next_action` (`protocol.op_next_action`), `verify` ->
`protocol_op_verify` (`protocol.op_verify`), `describe` -> `workflow_protocol.op_describe`
(`protocol.op_describe`), `rer` -> `protocol_op_record_external_result`
(`protocol.op_record_external_result`, the input file an ignored untracked file, `now` fixed, the
files the write leaves compared). `CLI` adds the thin command-line layer: `next-action`, `verify`
and `describe` through the script and the binary.

`--check OUTDIR` reads a recorded corpus back and asserts that every recorded Python answer is the
one build_fixtures.py took in the scratch repository (and its rebuilt check).

Usage: gen_cases.py FIXTURES.json OUTDIR [--check]
"""
import json
import pathlib
import sys

PREFIX = "protocol-p9b-"
NOW = "2026-05-06T07:08:09Z"
INPUT = ".ai-review/p9b-input/verdict.md"
SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
RELEASE = [{"name": "workflow-release", "where": "stdout:$.workflow_release"}]
OPS = {
    "next": ("parity_wrappers.p5a_op_next_action", "protocol.op_next_action"),
    "verify": ("parity_wrappers.protocol_op_verify", "protocol.op_verify"),
    "describe": ("workflow_protocol.op_describe", "protocol.op_describe"),
    "rer": ("parity_wrappers.protocol_op_record_external_result", "protocol.op_record_external_result"),
}
#: The command-line layer: (fixture, op) pairs, one or more per family, each a decision class.
CLI = [
    ("matrix-human-plan-approval", "next"), ("matrix-nofile-plan-approval", "next"),
    ("matrix-nofile-impl-external", "next"), ("matrix-nofile-functional", "next"),
    ("matrix-human-functional", "verify"), ("matrix-nofile-no-item", "next"),
    ("adopted-implementing", "next"), ("adopted-implementing", "verify"),
    ("v280-legacy-ready-at-2-2", "next"), ("v280-implementing-at-1-registry", "next"),
    ("update-nofile-plan-approval", "next"), ("update-acceptance-38e", "next"),
    ("legacy-toggle-committed", "next"), ("legacy-approval-file-only", "next"),
    ("legacy-external-prefix-declared", "next"), ("legacy-withdraw-plan-s5-gate", "next"),
    ("inflight-withdraw-implementation-s5-ingested", "next"), ("inflight-plan-approved", "verify"),
    ("unaware-14a", "next"), ("unaware-acceptance-38d-failure", "next"), ("verifyfile-invalid-file", "verify"),
    ("describe-empty-state", "describe"),
]


REGISTRY = "docs/ai-workflow/registry/wi-registry.json"
POLICY = "docs/ai-workflow/GATE_POLICY.json"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
FLOAT, SURROGATE, NESTING = "DIV-FLOAT", "DIV-LONE-SURROGATE", "DIV-NESTING"


def lists(n):
    return "[" * n + "]" * n


def with_key(text, literal):
    """The JSON object `text` with one more key, `"x"`, holding the JSON literal `literal`."""
    return json.dumps(json.loads(text), indent=2, ensure_ascii=False)[:-2] + ',\n  "x": ' + literal + "\n}\n"


def committed(spec, path):
    value = None
    for commit in spec["commits"]:
        value = commit["files"].get(path, value)
    return value


#: The one site P9b's states reach that no earlier slice pinned at its operation: `verify`'s reads
#: of the item's registry (`validate_state(state, repo_root=...)`, `state_valid`) and of the gate
#: policy (`gate_policy`, the working-tree file and an adoption's committed state blob). Python
#: reads what the Rust readers refuse; Rust fails closed (the reader's `ValueError`, an exception
#: frame; `internal_error` at the CLI). `None` marks the agreeing boundary neighbour of a pin.
PINS = [
    ("verify-registry-float", REGISTRY, "1.5", FLOAT),
    ("verify-registry-lone-surrogate", REGISTRY, '"\\ud800"', SURROGATE),
    ("verify-registry-nesting-1001-levels", REGISTRY, lists(1000), NESTING),
    ("verify-registry-nesting-128-levels", REGISTRY, lists(127), None),
    ("verify-policy-float", POLICY, "1.5", FLOAT),
    ("verify-policy-lone-surrogate", POLICY, '"\\ud800"', SURROGATE),
    ("verify-policy-nesting-1001-levels", POLICY, lists(1000), NESTING),
    ("verify-policy-nesting-128-levels", POLICY, lists(127), NESTING),
    ("verify-policy-nesting-127-levels", POLICY, lists(126), None),
]
PIN_FIXTURE = "matrix-human-plan-approval"
CLI_PINS = ("verify-registry-float", "verify-policy-float")


def pin_cases(fixtures):
    out = []
    for name, path, literal, defect in PINS:
        fixture = json.loads(json.dumps(fixtures[PIN_FIXTURE]))
        spec = fixture["repo"]
        spec.setdefault("unstaged", {})[path] = with_key(committed(spec, path), literal)
        label = name + ("-divergence" if defect else "")
        made = [function_case(f"{PREFIX}pin-{label}", PIN_FIXTURE, fixture, ("verify",))]
        if name in CLI_PINS:
            made.append(cli_case(f"{PREFIX}pin-cli-{label}", PIN_FIXTURE, fixture, ("verify",)))
        for case in made:
            if defect:
                case["defect"] = defect
            out.append(case)
    # an adoption's committed state blob holding a float, the working tree's state clean
    fixture = json.loads(json.dumps(fixtures["adopted-implementing"]))
    spec = fixture["repo"]
    clean = committed(spec, STATE)
    spec["commits"].append({"id": "float-state", "message": "a state blob with a float\n",
                            "files": {STATE: with_key(clean, "1.5")}})
    spec.setdefault("unstaged", {})[STATE] = clean
    case = function_case(f"{PREFIX}pin-verify-policy-history-state-float-divergence", "adopted-implementing",
                         fixture, ("verify",))
    case["defect"] = FLOAT
    out.append(case)
    # a committed version of the policy file holding a float, the working tree's file deleted
    fixture = json.loads(json.dumps(fixtures[PIN_FIXTURE]))
    spec = fixture["repo"]
    spec["commits"].append({"id": "float-policy", "message": "a policy version with a float\n",
                            "files": {POLICY: with_key(committed(spec, POLICY), "1.5")}})
    spec["deleted"] = [*spec.get("deleted", []), POLICY]
    case = function_case(f"{PREFIX}pin-verify-policy-committed-version-float-divergence", PIN_FIXTURE, fixture,
                         ("verify",))
    case["defect"] = FLOAT
    out.append(case)
    return out


def probe_cases(fixtures):
    """The probe that the item-field mutants' sites are unreachable through `op_next_action`: its
    state validation refuses an item whose `work_item_id` field is not its state key
    (`state_invalid`), before any row reads the field."""
    out = []
    for key in ("matrix-nofile-plan-approval", "unaware-acceptance-38e"):
        fixture = json.loads(json.dumps(fixtures[key]))
        spec = fixture["repo"]
        state = json.loads(spec.get("unstaged", {}).get(STATE) or committed(spec, STATE))
        state["work_items"]["wi"]["work_item_id"] = "other"
        spec.setdefault("unstaged", {})[STATE] = json.dumps(state, indent=2, sort_keys=True) + "\n"
        op = next(op for op in fixture["ops"] if op[0] == "next")
        out.append(function_case(f"{PREFIX}probe-{key}-id-field-other-next", key, fixture, op))
    return out


def op_name(op):
    return op[0]


def function_case(cid, key, fixture, op):
    py, rs = OPS[op[0]]
    repo = json.loads(json.dumps(fixture["repo"]))
    kwargs = {}
    if op[0] == "next":
        args = [".", op[1], None]
    elif op[0] == "verify":
        args = ["."]
    elif op[0] == "describe":
        args = [".", None]
    else:
        repo.setdefault("untracked", {})[INPUT] = op[2]
        args = [".", "wi", op[1], INPUT, op[3]]
        kwargs = {"now": NOW}
    return {"id": cid, "kind": "function", "description": f"{key} {op[0]}",
            "function": {"python": py, "rust_op": rs, "rust_shim": SHIM},
            "args": args, "kwargs": kwargs, "env": {},
            "normalize": RELEASE if op[0] == "describe" else [], "cwd_tree": False, "repo": repo}


def cli_case(cid, key, fixture, op):
    command = {"next": "next-action", "verify": "verify", "describe": "describe"}[op[0]]
    extra = ["--work-item", op[1]] if op[0] == "next" and op[1] else []
    return {"id": cid, "kind": "cli", "description": f"{key} {command} (CLI)",
            "argv": {"python": ["{PYTHON}", "{WF}/scripts/workflow_protocol.py", command, *extra],
                     "rust": ["{RUST_TARGET}/workflow-core-protocol-cli", command, *extra]},
            "cwd_tree": False, "env": {}, "normalize": RELEASE, "repo": fixture["repo"]}


def cases(fixtures):
    out = []
    for key, fixture in sorted(fixtures.items()):
        for n, op in enumerate(fixture["ops"]):
            out.append((function_case(f"{PREFIX}{key}-{op[0]}", key, fixture, op), key, n))
    for key, name in CLI:
        fixture = fixtures[key]
        n = next(i for i, op in enumerate(fixture["ops"]) if op[0] == name)
        out.append((cli_case(f"{PREFIX}cli-{key}-{name}", key, fixture, fixture["ops"][n]), key, n))
    out.extend((case, None, None) for case in pin_cases(fixtures) + probe_cases(fixtures))
    ids = [case["id"] for case, _, _ in out]
    assert len(ids) == len(set(ids)), "duplicate ids"
    return out


def decision_of(text):
    """(row, disposition, reason code) of a `next` answer, or the answer's kind."""
    body = json.loads(text)
    result = body["result"] if isinstance(body, dict) and "ok" in body else body
    if isinstance(result, dict) and "row" in result:
        return result["row"], result["disposition"], (result.get("reason") or {}).get("code")
    if isinstance(result, dict) and "healthy" in result:
        return ("verify", result["healthy"], tuple(c["status"] for c in result["checks"]))
    return ("other", json.dumps(result, sort_keys=True))


def check(fixtures, outdir):
    wrong, checked = [], 0
    for case, key, n in cases(fixtures):
        if key is None:
            continue
        op = fixtures[key]["ops"][n]
        if op[0] == "rer":
            continue
        stdout = (outdir / case["id"] / "expected" / "stdout").read_text()
        text = stdout if case["kind"] == "cli" else stdout.split("\n", 1)[1]
        got, want = decision_of(text), decision_of(fixtures[key]["answers"][n])
        checked += 1
        if got != want:
            wrong.append((case["id"], want, got))
    assert not wrong, "\n".join(map(repr, wrong))
    print("checked", checked, "recorded answers against the builder's")


def main(argv):
    fixtures = json.loads(pathlib.Path(argv[0]).read_text())
    outdir = pathlib.Path(argv[1])
    if "--check" in argv[2:]:
        check(fixtures, outdir)
        return
    made = cases(fixtures)
    for case, _, _ in made:
        dest = outdir / case["id"]
        dest.mkdir(parents=True)
        (dest / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(len(made), "cases")


if __name__ == "__main__":
    main(sys.argv[1:])
