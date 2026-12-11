#!/usr/bin/env python3
"""History fuzz of slice P9c, exact oracle: random histories driven by the frozen test module's
own drivers through the P9 recorder (`protocol_p9/record.py`), with the frozen Python and the
debug shim compared byte for byte at every protocol call.

A history is one of five shapes, each with random verdict scripts (`REVISE` rounds before an
`APPROVE`, now and then a `BLOCK`), random forge states and, for the policy shape, a random gate
policy:
  - `h22`: `_seed_unrouted(repo, "2.2" or "2.1")`, `_Lifecycle` (TestLifecycleEndToEnd2_2's);
  - `human`: the all-human run with an `origin` (`_AutoLifecycle(audited=False)`), then a
    reported fact of a random forge state (checks success, pending or failure; review none,
    approved or changes requested) and the drive on from there (TestAllHumanLifecycle's);
  - `policy`: `seed_lifecycle(repo, policy)` with no file (the default), the technical gate
    human, the plan gate human or the all-human file, `_AutoLifecycle` (audited reviews), a random
    forge state, then a reported fact as above;
  - `v1plan`, `v1impl`: TestLifecycleEndToEndV1's two seeds, random verdicts.
At each hooked call (`next-action`, `reconcile`, `record-external-result`) the Python wrapper's
frame (in process) and the shim's (a subprocess) are taken on the same repository; a
`record-external-result` runs on two copies, and the files each leaves are compared too. A
history ends when its driver does (complete, blocked, a refusal loop, a stop of the test's own
assertions); every call up to there is compared. An exception of the oracle itself (the shim
crashing or timing out) is a failure, counted as a mismatch (`oracle_crash`), and so is the
recorder's own check failing (`recorder_disagreement`); neither is filed as an end.

Usage: fuzz.py N SEED SCRATCH [--workers 4]   (needs the debug shim; SCRATCH an existing
directory outside /tmp)
"""
import collections
import concurrent.futures
import json
import os
import pathlib
import random
import shutil
import subprocess
import sys
import time
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "protocol_p9"))

import record  # noqa: E402

SHIM = pathlib.Path(os.environ.get("PARITY_RUST_TARGET", record.WT / "rust/target/debug")) / "workflow-core-parity-shim"
FORGE_CHECKS = ("success", "pending", "failure")
FORGE_REVIEWS = (None, "approved", "changes_requested")
PLAN_HUMAN = {"schema_version": 1, "gates": {"plan_approval": {"human": True}}}


def frame(value):
    if isinstance(value, str):
        return b"#str\n" + value.encode("utf-8")
    return ("#json\n" + json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":"))).encode()


def call_spec(op, setup):
    """(python function, rust op, args, kwargs) of `op`, as the case calls it."""
    import parity_wrappers as wrappers
    if op[0] == "next":
        fn, rust, args, kwargs = wrappers.p5a_op_next_action, "protocol.op_next_action", [".", op[1], op[2]], {}
    elif op[0] == "reconcile":
        fn, rust, args = wrappers.p6_op_reconcile, "protocol.op_reconcile", [".", record.DECISION]
        kwargs = {"work_item_id": op[2]} if op[2] else {}
    else:
        fn, rust = wrappers.protocol_op_record_external_result, "protocol.op_record_external_result"
        args, kwargs = [".", record.WI, op[1], record.VERDICT, op[3]], {"now": record.NOW}
        if setup:
            kwargs["setup"] = setup
    return fn, rust, args, kwargs


def python_frame(root, fn, args, kwargs):
    """The Python wrapper's frame at `root` (in process, the cwd the repository)."""
    import workflow_gate_policy as g
    g.clear_caches()
    start = pathlib.Path.cwd()
    os.chdir(root)
    try:
        want = frame(fn(*args, **kwargs))
    except Exception as exc:  # noqa: BLE001
        want = f"#exception\n{type(exc).__name__}: {exc}".encode("utf-8", "replace")
    finally:
        os.chdir(start)
    return want


def files_of(root):
    return {p.relative_to(root).as_posix(): p.read_bytes() for p in pathlib.Path(root).rglob("*")
            if p.is_file() and ".git" not in p.relative_to(root).parts}


class Compare:
    def __init__(self, scratch):
        self.scratch = pathlib.Path(scratch)
        self.counts = collections.Counter()
        self.mismatches = []
        self.history = None

    def shim(self, root, rust, args, kwargs):
        return subprocess.run([str(SHIM)], cwd=root, input=json.dumps(
            {"op": rust, "args": args, "kwargs": kwargs}).encode(), capture_output=True, timeout=300,
            check=True).stdout

    def __call__(self, step, root):
        """The comparison at one call. Any exception of the oracle itself (the shim failing or
        timing out, a frame that cannot be read, the copies) is a failure, counted as a mismatch
        and as an `oracle_crash`, never as the history's end: the test's own call then runs."""
        try:
            self.compare(step, root)
        except Exception as exc:  # noqa: BLE001
            self.counts["calls"] += 1
            self.counts["mismatch"] += 1
            self.counts["oracle_crash"] += 1
            if len(self.mismatches) < 10:
                self.mismatches.append((self.history, step["n"], step["op"][0], "oracle crash",
                                        "%s: %s" % (type(exc).__name__, str(exc)[:400]), ""))

    def compare(self, step, root):
        op = step["op"]
        root = pathlib.Path(root)
        made = None
        if op[0] == "reconcile":
            made = root / record.DECISION
            made.parent.mkdir(parents=True, exist_ok=True)
            made.write_text(json.dumps(op[1]))
        try:
            if op[0] == "rer":
                want, got, extra = self.write_step(root, op, step["origin"])
            else:
                fn, rust, args, kwargs = call_spec(op, None)
                want = python_frame(root, fn, args, kwargs)
                got, extra = self.shim(root, rust, args, kwargs), ""
        finally:
            if made is not None:
                made.unlink()
                if not any(made.parent.iterdir()):
                    made.parent.rmdir()
        self.counts["calls"] += 1
        self.counts[op[0]] += 1
        self.counts[outcome(want)] += 1
        if want != got or extra:
            self.counts["mismatch"] += 1
            if len(self.mismatches) < 10:
                self.mismatches.append((self.history, step["n"], op[0], want[:400], got[:400], extra))

    def write_step(self, root, op, origin):
        """The write on two copies of `root` (the same path in turn): Python's frame and files,
        then the shim's."""
        copy = self.scratch / "rer-copy"
        results = []
        for side in ("python", "rust"):
            shutil.rmtree(copy, ignore_errors=True)
            shutil.copytree(root, copy, symlinks=True)
            if origin:
                subprocess.run([record.base.REAL_GIT, "remote", "remove", "origin"], cwd=copy, check=True)
            (copy / record.VERDICT).parent.mkdir(parents=True, exist_ok=True)
            (copy / record.VERDICT).write_text(op[2])
            setup = record.SETUP_ORIGIN if origin else None
            fn, rust, args, kwargs = call_spec(op, setup)
            out = python_frame(copy, fn, args, kwargs) if side == "python" else self.shim(copy, rust, args, kwargs)
            results.append((out, files_of(copy)))
        shutil.rmtree(copy, ignore_errors=True)
        (want, wfiles), (got, gfiles) = results
        differ = sorted(p for p in set(wfiles) | set(gfiles) if wfiles.get(p) != gfiles.get(p))
        return want, got, ", ".join(differ)


def outcome(text):
    if text.startswith(b"#json\n"):
        body = json.loads(text.split(b"\n", 1)[1])
        if "row" in body:
            return f"row {body['row']}:{body['reason']['code']}"
        if "class" in body:
            return f"reconcile {body['class']}"
        if "ProtocolError" in body:
            return "error " + body["ProtocolError"]["code"]
        return "other"
    if text.startswith(b"#str\n"):
        body = json.loads(text.split(b"\n", 1)[1])
        return "rer " + str(body.get("stage")) + ("/" + body["verdict"] if body.get("verdict") else "")
    return "exception " + text.split(b"\n", 1)[1].split(b":", 1)[0].decode()


def script(rng, rounds=2):
    out = ["REVISE"] * rng.randint(0, rounds)
    if rng.random() < .05:
        out.insert(rng.randint(0, len(out)), "BLOCK")
    return out + ["APPROVE"] * 8


def verdicts(rng):
    return {"plan.local": script(rng), "plan.manual": script(rng), "implementation.local": script(rng),
            "implementation.manual": script(rng)}


def forge(rng):
    return {"checks": rng.choice(FORGE_CHECKS), "review": rng.choice(FORGE_REVIEWS)}


def history(rng, shape):
    """The body of one random history of `shape`."""
    def body(rec):
        import workflow_protocol_test as t
        import workflow_test_harness as h
        test = unittest.TestCase()
        with h.ScratchRepo() as repo:
            if shape == "h22":
                t._seed_unrouted(repo, rng.choice(("2.2", "2.2", "2.1")))
                t._Lifecycle(test, repo, verdicts(rng)).drive()
            elif shape == "v1plan":
                h.seed_bundle_item(repo, governing_workflow_version="1", phase="AWAITING_EXTERNAL_PLAN_REVIEW")
                h.generate_plan_bundle(repo)
                t._Lifecycle(test, repo, {"plan.manual": script(rng)}).drive(until="blocked")
            elif shape == "v1impl":
                h.seed_bundle_item(repo, governing_workflow_version="1", phase="SELF_REVIEWING_IMPLEMENTATION",
                                   registry_path=None)
                repo.commit("implement", filename=h.BUNDLE_ITEM_IMPLEMENTATION_PATH)
                h.generate_implementation_bundle(repo)
                t._Lifecycle(test, repo, {"implementation.manual": script(rng)}).drive()
            else:
                if shape == "human":
                    t._seed_unrouted(repo, "2.2")
                    h.git(repo, "remote", "add", "origin", record.ORIGIN)
                    run = t._AutoLifecycle(test, repo, verdicts(rng), audited=False)
                else:
                    policy = rng.choice((None, t.TECHNICAL_HUMAN, PLAN_HUMAN, h.ALL_HUMAN_GATE_POLICY))
                    t.seed_lifecycle(repo, policy)
                    run = t._AutoLifecycle(test, repo, verdicts(rng))
                    run.pr = forge(rng)
                final = run.drive()
                assert final["disposition"] == "complete", final
                run.pr = forge(rng)
                run.review_seq = 1
                run.report_pr()
                run.drive()
    return body


def run_worker(n, seed, scratch):
    rng = random.Random(seed)
    compare = Compare(scratch)
    ends = collections.Counter()
    for index in range(n):
        shape = rng.choice(("h22", "human", "policy", "v1plan", "v1impl"))
        compare.history = f"{seed}:{index}:{shape}"
        body = history(rng, shape)
        saved = dict(os.environ)
        try:
            with record.session(str(pathlib.Path(scratch) / "s"), compare.history) as rec:
                rec.probe = True
                rec.listener = compare
                body(rec)
            ends[shape + " complete"] += 1
        except Exception as exc:  # noqa: BLE001 -- the driver's own end
            if isinstance(exc, AssertionError) and exc.args and isinstance(exc.args[0], tuple) \
                    and exc.args[0][:1] == (compare.history,):
                # the recorder's own check: the wrapper's answer is not what the test's call got
                compare.counts["mismatch"] += 1
                compare.counts["recorder_disagreement"] += 1
                compare.mismatches.append((compare.history, "recorder", repr(exc)[:400]))
                ends[f"{shape} FAILED recorder"] += 1
            else:
                # the test's own driver stopping (a blocked decision, a refusal loop, a verdict
                # script the driver cannot follow); the listener never raises
                ends[f"{shape} ended {type(exc).__name__}"] += 1
        finally:
            os.environ.clear()
            os.environ.update(saved)
    return compare.counts, compare.mismatches, ends


def main(argv):
    n, seed, scratch = int(argv[0]), int(argv[1]), pathlib.Path(argv[2]).resolve()
    workers = int(argv[argv.index("--workers") + 1]) if "--workers" in argv else 4
    if not scratch.is_dir() or str(scratch).startswith("/tmp"):
        raise SystemExit("fuzz.py: SCRATCH must be an existing directory outside /tmp")
    start = time.time()
    counts, ends = collections.Counter(), collections.Counter()
    with concurrent.futures.ProcessPoolExecutor(workers) as pool:
        jobs = [pool.submit(run_worker, n // workers + (j < n % workers), seed + j, str(scratch / f"w{j}"))
                for j in range(workers)]
        for job in jobs:
            got, mismatches, ended = job.result()
            counts.update(got)
            ends.update(ended)
            for mismatch in mismatches:
                print("MISMATCH", repr(mismatch))
    print("histories", n, "seed", seed, "calls", counts["calls"], "mismatches", counts["mismatch"],
          "%.0f s" % (time.time() - start))
    print("ends", dict(sorted(ends.items())))
    print(dict(sorted(counts.items())))
    return 1 if counts["mismatch"] else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
