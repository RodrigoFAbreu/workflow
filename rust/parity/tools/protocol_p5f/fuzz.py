#!/usr/bin/env python3
"""Compare Rust frames with Python at the exact registry boundary and, for
Rust decisions, with the original Python catalogue. Each worker builds its
own repository fixtures. Uses TMPDIR and the parity shim. Since slice P5f
the registry lists no pending row, so the boundary is the whole catalogue.

Usage: fuzz.py N SEED
"""
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from contextlib import contextmanager
import copy
import json
import os
import pathlib
import random
import re
import subprocess
import sys
import tempfile
from types import SimpleNamespace

import fixture as f
import parity_wrappers as wrappers

SHIM = pathlib.Path(os.environ.get("PARITY_RUST_TARGET", f.REPO / "rust/target/debug")) / "workflow-core-parity-shim"
REGISTRY = f.REPO / "rust/crates/workflow-core/src/protocol_rows.rs"
PENDING = dict(re.findall(r'\("([0-9a-z]+)", "(P5[a-z0-9-]+)"\)', REGISTRY.read_text()))
assert set(PENDING) <= set(f.p.ROWS_BY_ID)
ORIGINAL = {row: f.p.ROWS_BY_ID[row].predicate for row in PENDING}
WEIRD = (f.ABSENT, None, False, True, 0, 1, -1, 10**30, "", "1", "1 ", "current", "CURRENT",
         "open", "OPEN", "pending", "\0", [], ["x"], {}, {"x": 1})


def confused(rng):
    value = rng.choice(WEIRD)
    return value if value is f.ABSENT else copy.deepcopy(value)


def pending(row, slice_name):
    def raise_pending(ctx):
        raise NotImplementedError(f"workflow_protocol._row_{row} is not ported (step 6, slice {slice_name})")
    return raise_pending


@contextmanager
def exact_oracle():
    for row, slice_name in PENDING.items():
        f.p.ROWS_BY_ID[row].predicate = pending(row, slice_name)
    try:
        yield
    finally:
        for row, predicate in ORIGINAL.items():
            f.p.ROWS_BY_ID[row].predicate = predicate


def py_frame(fn, args):
    f.gp.clear_caches()
    try:
        value = fn(*args)
        body = json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
        return ("#json\n" + body).encode()
    except Exception as exc:
        return (f"#exception\n{type(exc).__name__}: {exc}").encode("utf-8", "replace")


def scenario(rng, version, phase, registry, history, labels):
    _, state, _ = f.state_for(version, phase, registry, history)
    item = state["work_items"][f.WI]
    if rng.random() < .45:
        acceptance = rng.choice(({}, {}, {"human": True}, {"requires_pr_approved": True},
                                 {"human": True, "requires_pr_approved": True}, {"required_flows": ["other"]}))
        outcome = rng.choice(("none", "passed", "failed", "pending", "green", "approved", "red", "report"))
        if outcome != "none":
            f.flow(item, labels, status="failed" if outcome == "failed" else "passed")
        if outcome in ("pending", "green", "approved", "red"):
            checks = {"pending": "pending", "red": "failure"}.get(outcome, "success")
            f.fact(item, labels, checks=checks, decision="APPROVED" if outcome == "approved" else "")
        if outcome == "report":
            f.fact(item, labels, reported=True)
        return state, {f.STATE: f.dumps(state), f.POLICY: f.dumps(f.policy(**acceptance)),
                       f.REVIEW: None, f.MARKER: None, f.CHECKLIST: f.CHECKLIST_TEXT if history == "current" else None}
    if rng.random() < .75:
        f.flow(item, labels, status=rng.choice(("passed", "passed", "failed", "PASSED")),
               head=rng.choice(("anchor", "anchor", "anchor", "base")))
    if rng.random() < .62:
        f.fact(item, labels, seq=rng.randrange(1, 5), state=rng.choice(("OPEN", "OPEN", "OPEN", "CLOSED", "MERGED", "NONE")),
               checks=rng.choice(("success", "pending", "failure")),
               decision=rng.choice(("", "", "APPROVED", "CHANGES_REQUESTED")))
    if rng.random() < .33:
        f.fact(item, labels, reported=True, seq=rng.randrange(1, 5), number=rng.choice((7, 9)))
    for _ in range(rng.randrange(3)):
        key = rng.choice(("base_commit", "implementation_revision", "registry_path", "plan_approval",
                          "technical_approval", "reviewed_implementation_head", "gate_evidence",
                          "checkpoints", "work_item_id", "work_item_type"))
        f.edit(item, {key: confused(rng)})
    ev = item.get("gate_evidence")
    if isinstance(ev, dict) and rng.random() < .4:
        slot = rng.choice(("pr", "pr_reported", "functional", "pr_keys"))
        value = ev.get(slot)
        if isinstance(value, dict) and rng.random() < .7:
            key = rng.choice(tuple(value) or ("unknown",))
            f.edit(value, {key: confused(rng)})
        else:
            f.edit(ev, {slot: confused(rng)})
    disk_layout = rng.choice(("scoped", "scoped", "scoped", "scoped", "scoped",
                              "ScOpEd", "SCOPED", f.ABSENT, 1, None, [], ["scoped"]))
    disk = f.h.base_state(wi=f.h.base_work_item())
    f.edit(disk["work_items"][f.WI], {"feedback_layout": disk_layout})
    return state, {
        f.STATE: f.dumps(disk),
        f.POLICY: rng.choice((None, f.dumps(f.policy(human=True)), f.dumps(f.policy(requires_pr_approved=True)),
                             f.dumps(f.policy(human=True, requires_pr_approved=True)),
                             f.dumps(f.policy(required_flows=["main", "other"])), "{bad")),
        f.REVIEW: rng.choice((None, None, None, f.REVIEW_TEXT, "", b"\xff")),
        f.MARKER: rng.choice((None, None, f.blob(f.REVIEW_TEXT), "", "\t", b"\xff", f.blob(f.REVIEW_TEXT) + "\r\n",
                              f.blob(f.REVIEW_TEXT) + "\r", "\ufeff" + f.blob(f.REVIEW_TEXT),
                              f.blob(f.REVIEW_TEXT).upper())),
        f.CHECKLIST: rng.choice((f.CHECKLIST_TEXT, f.CHECKLIST_TEXT, f.CHECKLIST_TEXT, None, "", "edit\n",
                                 f.CHECKLIST_TEXT.replace("\n", "\r"), "\ufeff" + f.CHECKLIST_TEXT))
                     if history == "current" else None,
    }


def run_worker(n, seed):
    rng = random.Random(seed)
    counts, mismatches = Counter(), []
    with tempfile.TemporaryDirectory(prefix="fuzz-p5f-") as raw:
        tmp = pathlib.Path(raw)
        home = tmp / "home"
        home.mkdir()
        (home / "empty-gitconfig").touch()
        env = f.harness.hermetic_env(SimpleNamespace(env={}), home, {"GIT_CEILING_DIRECTORIES": raw})
        os.environ.update(env)
        fixtures = {}
        for history, registry in (("current", "terminal"), ("current", "outstanding"),
                                  ("current", "none"), ("absent", "terminal"),
                                  ("duplicate", "terminal"), ("side", "terminal")):
            spec, _, labels = f.fixture(registry, history)
            root = tmp / f"{history}-{registry}"
            root.mkdir()
            built = f.harness.build_repo("fuzz", f.harness.parse_repo("fuzz", spec), root, env)
            assert f.harness.sha_labels(built) == labels
            fixtures[(history, registry)] = (root, labels)
        for index in range(n):
            history, registry = rng.choice(
                [("current", "terminal")] * 12 + [("current", "outstanding"), ("current", "none"),
                 ("absent", "terminal"), ("duplicate", "terminal"), ("side", "terminal")])
            root, labels = fixtures[(history, registry)]
            phase = rng.choice([f.AFR] * 8 + [f.DONE] * 3 + ["IMPLEMENTING", "APPLYING_REVIEW_FEEDBACK"])
            counts["p5f-phase-inputs"] += phase in (f.AFR, f.DONE)
            version = rng.choice(f.VERSIONS)
            state, files = scenario(rng, version, phase, registry, history, labels)
            for path, content in files.items():
                target = root / path
                if content is None:
                    target.unlink(missing_ok=True)
                else:
                    f.put(root, path, content)
            family = rng.choice(("decide", "decide", "evaluate_catalogue"))
            args = [str(root), state, f.WI]
            py = getattr(wrappers, "p5a_" + family)
            with exact_oracle():
                want = py_frame(py, args)
            got = subprocess.run([SHIM], cwd=root, env=env, input=json.dumps({
                "op": "protocol." + family, "args": args, "kwargs": {},
            }).encode(), capture_output=True, timeout=60, check=True).stdout
            original = py_frame(py, args) if got.startswith(b"#json\n") else want
            if want.startswith(b"#json\n"):
                body = json.loads(want.split(b"\n", 1)[1])
                decision = body.get("decision", body)
                counts[decision.get("row", "json") + ":" + decision.get("reason", {}).get("code", "")] += 1
            else:
                counts[want.split(b"\n", 1)[1].split(b":", 1)[0].decode()] += 1
            if got != want or (got.startswith(b"#json\n") and got != original):
                if len(mismatches) < 12:
                    mismatches.append((index, family, phase, version, history, registry, state, files,
                                       want, original, got))
                counts["mismatch"] += 1
    return counts, mismatches


def main(n, seed):
    workers = min(4, n)
    counts = Counter()
    with ProcessPoolExecutor(workers) as pool:
        for work in [pool.submit(run_worker, n // workers + (j < n % workers), seed + j)
                     for j in range(workers)]:
            totals, mismatches = work.result()
            counts.update(totals)
            for mismatch in mismatches:
                print(repr(mismatch))
    print("inputs", n, "seed", seed, "P5f phase inputs", counts.pop("p5f-phase-inputs", 0),
          "mismatches", counts["mismatch"])
    print(dict(sorted(counts.items())))
    return bool(counts["mismatch"])


if __name__ == "__main__":
    sys.exit(main(*map(int, sys.argv[1:])))
