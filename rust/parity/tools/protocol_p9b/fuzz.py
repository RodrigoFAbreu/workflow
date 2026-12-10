#!/usr/bin/env python3
"""State fuzz over the scenario builders' fields, exact oracle.

Each worker builds every fixture of FIXTURES.json (build_fixtures.py) once with
`parity.build_repo`. An input is one fixture with random changes to the fields the builders set:
the item's phase, governing version and active pointer, its review ledgers, its plan-review
binding record, its checkpoint, its approvals and gate evidence; the gate-policy file (absent,
the all-human file, a plan-only or technical-only human file, the no-require loosening, a file
equal to the default, one that is not JSON); the artifact declaration (legacy: the
`docs/ai-workflow/` prefix removed; the prefix or the exact toggle path declared); the review
feedback (removed, or a verdict of another status, role, content id or bundle); the installed
guide, the near-miss paths and a functional-review findings file. The frozen Python runs in
process (`p5a_op_next_action`, or `protocol_op_verify` for one input in five) and the debug shim
runs the same op: the two frames must be byte-equal. Then the changed files are restored.

Usage: fuzz.py FIXTURES.json N SEED SCRATCH   (needs the debug shim; SCRATCH, or TMPDIR if the
argument is omitted, must name an existing directory outside /tmp: there is no fallback)
"""
import collections
import concurrent.futures
import copy
import json
import os
import pathlib
import random
import subprocess
import sys
import tempfile
from types import SimpleNamespace

import recorder
import parity as harness
import parity_wrappers as wrappers
import workflow_gate_policy as g
import workflow_state as ws

SHIM = pathlib.Path(os.environ.get("PARITY_RUST_TARGET", recorder.WT / "rust/target/debug")) / "workflow-core-parity-shim"
STATE = recorder.STATE
POLICY = "docs/ai-workflow/GATE_POLICY.json"
GUIDE = "docs/ai-workflow/GATE_POLICY.md"
ARTIFACTS = "docs/ai-workflow/registry/wi-artifacts.json"
FEEDBACK = ".ai-review/wi/feedback/REVIEW_FEEDBACK.md"
FINDINGS = ".ai-review/wi/feedback/FUNCTIONAL_REVIEW.md"
PHASES = sorted(ws.KNOWN_PHASES)
POLICIES = [None, {"schema_version": 1, "human_approval": True},
            {"schema_version": 1, "gates": {"plan_approval": {"human": True}}},
            {"schema_version": 1, "gates": {"technical_approval": {"human": True}}},
            {"schema_version": 1, "gates": {"plan_approval": {"require": []}, "technical_approval": {"require": []}}},
            {"schema_version": 1}, "{not json"]


def frame(value):
    return ("#json\n" + json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":"))).encode()


def py_frame(fn, args):
    g.clear_caches()
    try:
        return frame(fn(*args))
    except Exception as exc:  # noqa: BLE001
        return f"#exception\n{type(exc).__name__}: {exc}".encode("utf-8", "replace")


def read(root, rel):
    path = root / rel
    return path.read_bytes() if path.is_file() else None


def write(root, rel, data):
    path = root / rel
    if data is None:
        path.unlink(missing_ok=True)
    else:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data if isinstance(data, bytes) else data.encode())


def change_state(rng, state):
    item = (state.get("work_items") or {}).get("wi")
    if rng.random() < .15:
        state["active_work_item_id"] = rng.choice((None, "wi"))
    if not isinstance(item, dict):
        return
    for _ in range(rng.randrange(1, 4)):
        field = rng.choice(("phase", "phase", "gv", "ledger", "binding", "checkpoint", "approval", "evidence",
                            "revision"))
        if field == "phase":
            item["phase"] = rng.choice(PHASES)
        elif field == "gv":
            item["governing_workflow_version"] = rng.choice(("1", "2.1", "2.2"))
        elif field == "ledger":
            key = rng.choice(("plan_review_stages", "implementation_review_stages"))
            stages = item.get(key)
            if isinstance(stages, dict) and stages and rng.random() < .6:
                stages.pop(rng.choice(sorted(stages)))
            else:
                item[key] = rng.choice((None, {}))
        elif field == "binding":
            record = item.get("plan_review_binding")
            if isinstance(record, dict) and rng.random() < .7:
                record["status"] = rng.choice(("CONSUMED", "PUBLISHED", "BOUND", "bound"))
            else:
                item.pop("plan_review_binding", None)
        elif field == "checkpoint":
            item["checkpoints"] = rng.choice(({}, {"C1": {"status": "COMPLETE", "start_commit": item.get("base_commit")}},
                                              {"C1": {"status": "IN_PROGRESS", "start_commit": item.get("base_commit")}},
                                              {"C1": {"status": "NEEDS_REVALIDATION",
                                                      "start_commit": item.get("base_commit")}}))
        elif field == "approval":
            key = rng.choice(("plan_approval", "technical_approval"))
            if isinstance(item.get(key), dict) and rng.random() < .5:
                item[key]["status"] = rng.choice(("STALE", "CURRENT", "current"))
            else:
                item[key] = None
        elif field == "evidence":
            item.pop("gate_evidence", None)
        else:
            key = rng.choice(("plan_revision", "implementation_revision"))
            item[key] = rng.choice((1, 2, 0))


def change_declarations(rng, text):
    declarations = json.loads(text)
    choice = rng.choice(("legacy", "prefix", "exact", "legacy-exact", "legacy-prefix"))
    for stage in ("plan_stage", "implementation_stage"):
        section = declarations.get(stage)
        if not isinstance(section, dict):
            continue
        if choice.startswith("legacy"):
            section.get("excluded_prefixes", {}).pop("docs/ai-workflow/", None)
        if choice.endswith("prefix"):
            section.setdefault("excluded_prefixes", {})["docs/ai-workflow/"] = "the gate policy file lives here"
        if choice.endswith("exact"):
            section.setdefault("excluded_paths", {})[POLICY] = "the gate policy file"
    return json.dumps(declarations) + "\n"


def change_feedback(rng, text):
    if text is None or rng.random() < .3:
        return None
    swaps = [("Status: APPROVE", "Status: REVISE"), ("Status: REVISE", "Status: APPROVE"),
             ("Status: APPROVE", "Status: BLOCK"), ("MANUAL_EXTERNAL", "LOCAL"), ("Work item: wi", "Work item: other")]
    old, new = rng.choice(swaps)
    out = text.replace(old, new)
    if rng.random() < .3:
        lines = out.splitlines(keepends=True)
        out = "".join(line for line in lines if not line.startswith(("Reviewed bundle ID", "review_content_id")))
    return out


def scenario(rng, root, original):
    """The changed files {path: bytes or None}; `original` holds the fixture's own bytes."""
    files = {}
    state_bytes = original.get(STATE)
    if state_bytes is not None and rng.random() < .8:
        state = json.loads(state_bytes)
        change_state(rng, state)
        files[STATE] = json.dumps(state, indent=2, sort_keys=True) + "\n"
    if rng.random() < .45:
        body = rng.choice(POLICIES)
        files[POLICY] = None if body is None else body if isinstance(body, str) else json.dumps(body) + "\n"
    if original.get(ARTIFACTS) is not None and rng.random() < .3:
        files[ARTIFACTS] = change_declarations(rng, original[ARTIFACTS].decode())
    if rng.random() < .3:
        current = original.get(FEEDBACK)
        files[FEEDBACK] = change_feedback(rng, current.decode() if current else None)
    if rng.random() < .15:
        files[GUIDE] = "# gate policy guide\n"
    if rng.random() < .1:
        files[rng.choice(("docs/ai-workflow.notes", POLICY + ".orig"))] = "near miss\n"
    if rng.random() < .1:
        files[FINDINGS] = "# Functional review\n"
    return files


def run_worker(fixtures_path, keys, n, seed, scratch):
    rng = random.Random(seed)
    fixtures = json.loads(pathlib.Path(fixtures_path).read_text())
    counts, mismatches = collections.Counter(), []
    saved = dict(os.environ)
    with tempfile.TemporaryDirectory(prefix="fuzz-p9b-", dir=scratch) as raw:
        tmp = pathlib.Path(raw)
        home = tmp / "home"
        home.mkdir()
        (home / "empty-gitconfig").touch()
        env = harness.hermetic_env(SimpleNamespace(env={}), home, {"GIT_CEILING_DIRECTORIES": raw})
        os.environ.clear()
        os.environ.update(env)
        roots = {}
        for key in keys:
            root = tmp / key
            root.mkdir()
            harness.build_repo(key, harness.parse_repo(key, fixtures[key]["repo"]), root, env)
            roots[key] = root
        watched = (STATE, POLICY, ARTIFACTS, FEEDBACK, GUIDE, FINDINGS, "docs/ai-workflow.notes", POLICY + ".orig")
        originals = {key: {rel: read(root, rel) for rel in watched} for key, root in roots.items()}
        for index in range(n):
            key = rng.choice(keys)
            root = roots[key]
            files = scenario(rng, root, originals[key])
            for rel, data in files.items():
                write(root, rel, data)
            try:
                state = json.loads((root / STATE).read_text()) if (root / STATE).is_file() else {}
                pointer = state.get("active_work_item_id") if isinstance(state, dict) else None
                if rng.random() < .2:
                    op, fn, args = "protocol.op_verify", wrappers.protocol_op_verify, [str(root)]
                else:
                    item = None if pointer is not None and rng.random() < .7 else "wi"
                    op, fn, args = "protocol.op_next_action", wrappers.p5a_op_next_action, [str(root), item, None]
                want = py_frame(fn, args)
                got = subprocess.run([SHIM], cwd=root, env=env, input=json.dumps(
                    {"op": op, "args": args, "kwargs": {}}).encode(), capture_output=True, timeout=120,
                    check=True).stdout
                if want.startswith(b"#json\n"):
                    body = json.loads(want.split(b"\n", 1)[1])
                    if "row" in body:
                        counts[f"row {body['row']}:{body['reason']['code']}"] += 1
                    elif "healthy" in body:
                        counts[f"verify healthy={body['healthy']}"] += 1
                    else:
                        counts["error " + str(body.get("ProtocolError", {}).get("code"))] += 1
                else:
                    counts["exception " + want.split(b"\n", 1)[1].split(b":", 1)[0].decode()] += 1
                if got != want:
                    counts["mismatch"] += 1
                    if len(mismatches) < 10:
                        mismatches.append((index, key, op, files, want[:400], got[:400]))
            finally:
                for rel in files:
                    write(root, rel, originals[key][rel])
    os.environ.clear()
    os.environ.update(saved)
    return counts, mismatches


def scratch_dir(argument):
    raw = argument or os.environ.get("TMPDIR")
    if not raw:
        raise SystemExit("fuzz.py: pass a scratch directory (or set TMPDIR); there is no /tmp fallback")
    path = pathlib.Path(raw).resolve()
    if not path.is_dir():
        raise SystemExit("fuzz.py: %s is not a directory" % path)
    return str(path)


def main(fixtures_path, n, seed, scratch=None):
    n, seed = int(n), int(seed)
    scratch = scratch_dir(scratch)
    keys = sorted(json.loads(pathlib.Path(fixtures_path).read_text()))
    workers = 4
    counts = collections.Counter()
    with concurrent.futures.ProcessPoolExecutor(workers) as pool:
        jobs = [pool.submit(run_worker, fixtures_path, keys, n // workers + (j < n % workers), seed + j, scratch)
                for j in range(workers)]
        for job in jobs:
            totals, mismatches = job.result()
            counts.update(totals)
            for mismatch in mismatches:
                print("MISMATCH", repr(mismatch))
    print("inputs", n, "seed", seed, "fixtures", len(keys), "mismatches", counts["mismatch"])
    print(dict(sorted(counts.items())))
    return 1 if counts["mismatch"] else 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
