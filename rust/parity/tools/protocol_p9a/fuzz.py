#!/usr/bin/env python3
"""Exact-oracle fuzz of `reconcile` at the functional and completion phases (slice P9a).

Each input is a pair of states on slice P5f's repository fixtures (`fixture.state_for`: the
checklist committed or absent). The before state draws the version, the functional flow, the
stored and reported pull-request facts and the gate policy file; the frozen Python's `next-action`
on it is the decision. The after state redraws the phase (the functional and completion phases and
the implementation phases a reopen reaches), the active pointer, the evidence and the policy, and
sometimes the version. `--work-item` is absent, the item, or another id. The frozen Python's
`reconcile` (in process) and the Rust shim's `protocol.reconcile` answer the same input, and their
frames must be equal byte for byte. Half the inputs go through the decision file instead
(`op_reconcile` on `.ai-review/decision.json`: indented, compact, CRLF, the next-action envelope,
a BOM, trailing data). Every catalogue row is ported, so no row is patched.

Usage: fuzz.py N SEED [--workers W] (N at most 20,000; worker j draws from seed + j); TMPDIR is
the scratch root.
"""
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
import argparse
import copy
import json
import os
from pathlib import Path
import random
import subprocess
import sys
import tempfile
from types import SimpleNamespace

TOOLS = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(TOOLS / "protocol_p5f"))

import fixture as f  # noqa: E402  (slice P5f's)
import parity_wrappers as wrappers  # noqa: E402

PHASES = [f.AFR] * 5 + [f.DONE] * 4 + ["FIXING_FUNCTIONAL_FINDINGS", "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
                                       "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "IMPLEMENTING"]
DECISION = ".ai-review/decision.json"
POLICIES = [None, None, None, f.policy(human=True), f.policy(requires_pr_approved=True), {"schema_version": 1},
            f.gpt.PLAN_HUMAN, "{bad"]


def evidence(rng, item, labels):
    if rng.random() < .7:
        f.flow(item, labels, status=rng.choice(("passed", "passed", "passed", "failed")))
    if rng.random() < .65:
        f.fact(item, labels, seq=rng.randrange(1, 4), state=rng.choice(("OPEN", "OPEN", "OPEN", "MERGED", "NONE")),
               checks=rng.choice(("success", "success", "pending", "failure")),
               decision=rng.choice(("", "", "APPROVED", "CHANGES_REQUESTED")))
    if rng.random() < .3:
        f.fact(item, labels, reported=True, seq=rng.randrange(1, 4),
               checks=rng.choice(("success", "failure")))


def tree(rng, history, version, phase, wid_active=True):
    _, state, labels = f.state_for(version, phase, "terminal", history)
    item = state["work_items"][f.WI]
    evidence(rng, item, labels)
    if phase == f.DONE or not wid_active:
        state["active_work_item_id"] = None
    policy = rng.choice(POLICIES)
    return state, policy


def write(root, state, policy, checklist):
    """The state, the policy file (absent for None) and the checklist's working copy (as committed
    for None, else that text)."""
    (root / f.CHECKLIST).parent.mkdir(parents=True, exist_ok=True)
    (root / f.CHECKLIST).write_text(f.CHECKLIST_TEXT if checklist is None else checklist)
    (root / f.STATE).parent.mkdir(parents=True, exist_ok=True)
    (root / f.STATE).write_text(f.dumps(state))
    path = root / f.POLICY
    if policy is None:
        path.unlink(missing_ok=True)
    else:
        path.write_text(policy if isinstance(policy, str) else f.dumps(policy))


def frame(call):
    f.gp.clear_caches()
    try:
        value = call()
        return b"#json\n" + json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()
    except Exception as e:  # noqa: BLE001
        return b"#exception\n" + f"{type(e).__name__}: {e}".encode("utf-8", "replace")


def run_worker(count, seed):
    """`count` inputs drawn from `random.Random(seed)`: (outcomes, mismatches, first reports)."""
    rng = random.Random(seed)
    reports = []
    shim = Path(os.environ.get("PARITY_RUST_TARGET", f.REPO / "rust/target/debug")) / "workflow-core-parity-shim"
    outcomes = Counter()
    mismatches = 0
    saved_env, start = dict(os.environ), os.getcwd()
    with tempfile.TemporaryDirectory(prefix="p9a-fuzz-") as raw:
        tmp = Path(raw)
        home = tmp / "home"
        home.mkdir()
        (home / "empty-gitconfig").touch()
        env = f.harness.hermetic_env(SimpleNamespace(env={}), home, {"GIT_CEILING_DIRECTORIES": raw})
        roots = {}
        for history in ("current", "absent"):
            spec, _, labels = f.fixture("terminal", history)
            root = tmp / history
            root.mkdir()
            built = f.harness.build_repo("fuzz", f.harness.parse_repo("fuzz", spec), root, env)
            assert f.harness.sha_labels(built) == labels
            roots[history] = root
        try:
            os.environ.clear()
            os.environ.update(env)
            for i in range(count):
                history = rng.choice(("current", "current", "current", "absent"))
                root = roots[history]
                os.chdir(root)
                version = rng.choice(f.VERSIONS)
                # A gate or blocked decision is refused by reconcile's request check: redraw the
                # before state (up to four times) for a decision reconcile accepts, most of the time.
                for _ in range(5):
                    before_phase = rng.choice((f.AFR, f.AFR, f.AFR, f.DONE))
                    state, policy = tree(rng, history, version, before_phase)
                    edited = rng.choice((None, None, "edited\n"))
                    write(root, state, policy, edited)
                    ask = f.WI if before_phase == f.DONE or rng.random() < .2 else None
                    f.gp.clear_caches()
                    try:
                        d = f.p.op_next_action(Path("."), argparse.Namespace(work_item=ask,
                                                                             expect_state_identity=None))
                    except Exception:  # noqa: BLE001 -- a refused decision gives no input
                        d = None
                        continue
                    if d["disposition"] in ("automatic", "validation") or rng.random() < .1:
                        break
                if d is None:
                    outcomes["no decision"] += 1
                    continue
                if rng.random() < .1:
                    d = copy.deepcopy(d)
                    d["disposition"] = rng.choice(("automatic", "validation", "external_gate", "human_gate"))
                after_version = version if rng.random() < .9 else rng.choice(f.VERSIONS)
                after_phase = rng.choice(PHASES)
                state, policy = tree(rng, history, after_version, after_phase, wid_active=rng.random() < .85)
                write(root, state, policy, rng.choice((None, None, edited)))
                wid = rng.choice([None] * 6 + [f.WI] * 3 + ["other"])
                if rng.random() < .5:
                    # through the decision file: `op_reconcile` reads it (text forms of the reader)
                    text = rng.choice((json.dumps(d, indent=2), json.dumps(d), json.dumps(d).replace(",", ",\r\n"),
                                       json.dumps({"operation": "next-action", "result": d}),
                                       "\ufeff" + json.dumps(d), json.dumps(d) + "\n}"))
                    (root / DECISION).parent.mkdir(parents=True, exist_ok=True)
                    (root / DECISION).write_text(text, encoding="utf-8")
                    want = frame(lambda: wrappers.p6_op_reconcile(".", DECISION, work_item_id=wid))
                    payload = {"op": "protocol.op_reconcile", "args": [".", DECISION], "kwargs": {"work_item_id": wid}}
                else:
                    want = frame(lambda: wrappers.p6_reconcile(".", d, work_item_id=wid))
                    payload = {"op": "protocol.reconcile", "args": [".", d], "kwargs": {"work_item_id": wid}}
                got = subprocess.run([str(shim)], input=json.dumps(payload).encode(), capture_output=True,
                                     cwd=root, env=env, timeout=60)
                if got.returncode or got.stderr or got.stdout != want:
                    mismatches += 1
                    if mismatches <= 5:
                        reports.append(f"seed {seed} sample {i}\n{payload!r}\nPython {want[:600]!r}\n"
                                       f"Rust {got.stdout[:600]!r} ({got.returncode}) {got.stderr[:300]!r}")
                elif want.startswith(b"#exception\n"):
                    outcomes["exception"] += 1
                else:
                    value = json.loads(want.partition(b"\n")[2])
                    key = value.get("class") or "ProtocolError:" + str(value.get("ProtocolError", {}).get("code"))
                    outcomes[f"{d['row']}->{key}"] += 1
        finally:
            os.chdir(start)
            os.environ.clear()
            os.environ.update(saved_env)
    return outcomes, mismatches, reports


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("count", type=int)
    parser.add_argument("seed", type=int)
    parser.add_argument("--workers", type=int, default=4, help="worker processes; worker j uses seed + j")
    args = parser.parse_args()
    if not 1 <= args.count <= 20000:
        parser.error("count must be between 1 and 20000")
    workers = min(args.workers, args.count)
    outcomes, mismatches = Counter(), 0
    with ProcessPoolExecutor(workers) as pool:
        jobs = [pool.submit(run_worker, args.count // workers + (j < args.count % workers), args.seed + j)
                for j in range(workers)]
        for job in jobs:
            counts, bad, reports = job.result()
            outcomes.update(counts)
            mismatches += bad
            for report in reports:
                print(report, flush=True)
    print(f"seed {args.seed}, {args.count} inputs, {workers} workers, {mismatches} mismatches")
    print(dict(sorted(outcomes.items())))
    return bool(mismatches)


if __name__ == "__main__":
    sys.exit(main())
