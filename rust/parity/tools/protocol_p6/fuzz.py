#!/usr/bin/env python3
"""Exact-oracle fuzz for reconcile, including the current pending catalogue rows."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import random
import shutil
import subprocess
import tempfile
from types import SimpleNamespace

from common import (
    CONFIG, IDENTITY, NOW, PUBLISHED, REJECTED, REPO, REPO_FIXTURE, STATE, VERSIONS,
    config, decision, dumps, gp, harness, in_directory, item, pending_rows, protocol, put, state,
    wrappers, ws,
)

WORDS = ["", " ", "wi", "WI", "PLANNING\n", "ＰLANNING", "1", "2.2 ", "é", "C1"]
PHASES = sorted(ws.KNOWN_PHASES)
MISSES = [None, False, True, 0, 1, -1, 10 ** 30, [], {}, *WORDS]
EMISSIONS = sorted(
    (row.row_id, phase, version)
    for row in protocol.CATALOGUE if not row.no_item and row.disposition in ("automatic", "validation")
    for phase, version in row.pairs
)
MUTABLE = [
    ("row",), ("disposition",), ("snapshot",), ("basis",), ("action",), ("action", "id"),
    ("action", "arguments"), ("action", "arguments", "work_item_id"), ("action", "invocation"),
    ("action", "allowed_results"), ("action", "worker", "fresh_session"), ("basis", "phase"),
    ("basis", "state_identity"), ("basis", "checkpoints"), ("basis", "work_item_id"),
    ("basis", "state_revision"), ("basis", "head_commit"), ("snapshot", "phase"),
    ("snapshot", "governing_workflow_version"), ("snapshot", "plan_revision"),
    ("snapshot", "implementation_revision"), ("snapshot", "work_item_ids"),
]


def json_value(rng, depth=0):
    if depth < 2:
        mode = rng.randrange(6)
        if mode == 0:
            return [json_value(rng, depth + 1) for _ in range(rng.randrange(3))]
        if mode == 1:
            return {rng.choice(WORDS): json_value(rng, depth + 1) for _ in range(rng.randrange(3))}
    return rng.choice(MISSES)


def mutate(rng, d, path):
    node = d
    for field in path[:-1]:
        if not isinstance(node.get(field), dict):
            return
        node = node[field]
    field = path[-1]
    old = node.get(field)
    mode = rng.randrange(8)
    if mode == 0:
        node.pop(field, None)
    elif mode == 1 and isinstance(old, str):
        node[field] = rng.choice([old.upper(), old.lower(), old + "\n", " " + old, old[:-1]])
    elif mode == 2 and isinstance(old, bool):
        node[field] = int(old)
    else:
        node[field] = json_value(rng)


def sample(rng):
    row, phase, gv = rng.choice(EMISSIONS)
    if rng.random() < 0.27:
        row, phase, gv = "7", rng.choice(["PLANNING", "AMENDING_PLAN"]), rng.choice(VERSIONS[1:])
    start = rng.random() < 0.16
    d = decision("1") if start else decision(row, phase, gv)
    action = d["action"]["id"]
    edges = [e for e in protocol.EDGES[action]["edges"] if e["from"] == (None if start else phase)]
    if edges and rng.random() < 0.65:
        edge = rng.choice(edges)
        target, version = edge["to"], rng.choice(edge["versions"])
    else:
        target = rng.choice([*PHASES, phase, "PLANNING", "PLANNING", "IMPLEMENTING"])
        version = rng.choice(VERSIONS)
    if target is None:
        st = state(None)
    else:
        wi = item(target, version, base_commit=rng.choice(["HEAD", "missing", None, ["HEAD"]]))
        st = state("wi", wi=wi)
        if rng.random() < 0.15:
            extra = item("MILESTONE_COMPLETE", work_item_id="other")
            st["work_items"]["other"] = extra
        if rng.random() < 0.22:
            st["active_work_item_id"] = rng.choice([None, "wi", "other", "absent"])
        if rng.random() < 0.25:
            wi["checkpoints"] = {key: {"status": rng.choice(["COMPLETE", "IN_PROGRESS", "PENDING", "PENDING"])}
                                 for key in ["C2", "C1"][:rng.randrange(3)]}
            wi["last_completed_checkpoint_id"] = rng.choice(["C1", "C2", None])
        if rng.random() < 0.15:
            wi["plan_review_binding"] = rng.choice([None, PUBLISHED, {}, []])
        if rng.random() < 0.18:
            wi["implementation_revision"] = json_value(rng)
        if rng.random() < 0.15:
            wi[rng.choice(["phase", "governing_workflow_version", "checkpoints", "parent_work_item_id",
                           "work_item_id", "state_revision", "work_item_type", "plan_revision"])] = json_value(rng)
    if start and rng.random() < 0.42:
        d["snapshot"]["work_item_ids"] = sorted(rng.sample(["other", "wi", "z"], rng.randrange(4)))
    if not start and rng.random() < 0.26:
        d["basis"]["checkpoints"] = {k: rng.choice(["IN_PROGRESS", "COMPLETE", "PENDING", json_value(rng)])
                                     for k in rng.sample(["C1", "C2"], rng.randrange(3))}
        d["basis"]["state_identity"] = rng.choice([IDENTITY, "0" * 64, "f" * 64])
    if rng.random() < 0.44:
        for path in rng.sample(MUTABLE, rng.randrange(1, 5)):
            mutate(rng, d, path)
    if rng.random() < 0.035:
        d = json_value(rng)
    if rng.random() < 0.05:
        st[rng.choice(["work_items", "schema_version", "active_work_item_id"])] = json_value(rng)
    files = {STATE: dumps(st), CONFIG: config(rng.choice(VERSIONS))}
    if rng.random() < 0.22:
        files.update(REJECTED)
    if rng.random() < 0.05:
        files[rng.choice([STATE, CONFIG])] = rng.choice(["{", "null", "[]", "false", b"\xff", dumps(json_value(rng))])
    if rng.random() < 0.035:
        files.pop(rng.choice([STATE, CONFIG]), None)
    wid = rng.choice([None] * 16 + ["wi"] * 4 + ["other", True, ["wi"], "wi\n"])
    return d, wid, files, rng.random() < 0.54


def python_frame(d, kwargs):
    gp.clear_caches()
    try:
        result = wrappers.p6_reconcile(".", d, **kwargs)
        return b"#json\n" + json.dumps(result, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
    except Exception as e:
        return b"#exception\n" + f"{type(e).__name__}: {e}".encode("utf-8", "replace")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("count", type=int)
    parser.add_argument("seed", type=int)
    args = parser.parse_args()
    if not 1 <= args.count <= 20000:
        parser.error("count must be between 1 and 20000")
    rng = random.Random(args.seed)
    target = Path(os.environ.get("PARITY_RUST_TARGET", REPO / "rust/target/debug")).resolve()
    shim = target / "workflow-core-parity-shim"
    outcomes = Counter()
    saved_env = dict(os.environ)
    with tempfile.TemporaryDirectory(prefix="p6-fuzz-") as scratch:
        root = Path(scratch)
        home, template, work = (root / part for part in ("home", "template", "work"))
        home.mkdir()
        template.mkdir()
        (home / "empty-gitconfig").touch()
        env = harness.hermetic_env(SimpleNamespace(env={}), home,
                                    {"GIT_CEILING_DIRECTORIES": str(root), "TMPDIR": str(root)})
        harness.build_repo("fuzz", harness.parse_repo("fuzz", REPO_FIXTURE), template, env)
        for i in range(args.count):
            d, wid, files, with_git = sample(rng)
            work.mkdir()
            try:
                if with_git:
                    shutil.copytree(template / ".git", work / ".git", symlinks=True)
                for rel, data in files.items():
                    put(work, rel, data)
                kwargs = dict(now=NOW, work_item_id=wid)
                payload = dict(op="protocol.reconcile", args=[".", d], kwargs=kwargs)
                os.environ.clear()
                os.environ.update(env)
                with in_directory(work):
                    with pending_rows():
                        expected = python_frame(d, kwargs)
                    if expected.startswith(b"#json\n") and python_frame(d, kwargs) != expected:
                        raise AssertionError(f"unpatched Python drift at sample {i}: {d!r}")
                result = subprocess.run([shim], input=json.dumps(payload).encode(),
                                        capture_output=True, cwd=work, env=env, timeout=30)
                if result.returncode or result.stderr or result.stdout != expected:
                    outcomes["mismatch"] += 1
                    print(f"sample {i}, git {with_git}\n{payload!r}\n{files!r}\n"
                          f"Python {expected!r}\nRust {result.stdout!r} ({result.returncode}) {result.stderr!r}",
                          flush=True)
                elif b"\nNotImplementedError: workflow_protocol._row_" in expected:
                    outcomes["pending row"] += 1
                elif expected.startswith(b"#exception\n"):
                    outcomes["native exception"] += 1
                else:
                    value = json.loads(expected.partition(b"\n")[2])
                    outcomes[value["class"] if "class" in value else "ProtocolError"] += 1
            finally:
                os.environ.clear()
                os.environ.update(saved_env)
                shutil.rmtree(work)
            if (i + 1) % 5000 == 0:
                print(i + 1, dict(outcomes), flush=True)
    print(f"seed {args.seed}, {args.count} cases, {outcomes['mismatch']} mismatches: {dict(outcomes)}")
    raise SystemExit(bool(outcomes["mismatch"]))


if __name__ == "__main__":
    main()
