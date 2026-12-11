#!/usr/bin/env python3
"""History fuzz of slice P9d, with slice P9c's exact oracle (`protocol_p9c/fuzz.py`'s `Compare`,
as fixed in P9c's review round: an exception of the oracle itself counts as a mismatch,
`oracle_crash`, and so does the recorder's own check failing, `recorder_disagreement`; neither
is filed as an end). Random histories are driven by the frozen test module's own drivers and
writers through the P9 recorder, and the frozen Python and the debug shim are compared byte for
byte at every protocol call, and at every state a writer leaves (`histories.writer_snaps`).

Shapes, each with random verdict scripts (`REVISE` rounds, now and then a `BLOCK`), forge states
and policies:
  - `auto`: `seed_lifecycle(repo, policy)` with no file (the default), one gate human (plan,
    technical or acceptance) or the acceptance gate requiring no CI, `_AutoLifecycle` (audited
    reviews); before each step the forge double may change (checks success, pending or failure;
    review none, approved or changes requested); a `human_gate` is resolved by its user writer;
    after a completion, up to two reported facts of a random forge state and the drive on
    (reopen, `/apply-pr-review`'s remediation, re-review, re-acceptance);
  - `trigger`: `TestTriggerAndRemedyRuns`' `ReopenRepo` at `AWAITING_FUNCTIONAL_REVIEW` or
    `MILESTONE_COMPLETE`, a random stored and reported fact, then `begin_pr_review` answering a
    random query (state none, the same or another pull request, checks failure, changes
    requested), `next-action` and `reconcile` of the decision before it;
  - `pin`: a `"1"`/`"2.1"` item at its external implementation review, a random current verdict
    (or one naming another bundle), then a random prefix of `pin_then_post_fix`'s writers;
  - `route`: `TestIngestToApplyRouting`'s ingests at a random version and verdict variant (plan or
    implementation stage, local or manual, REVISE or APPROVE), then the apply's first writer.

Usage: fuzz.py N SEED SCRATCH [--workers 4]   (needs the debug shim; SCRATCH an existing
directory outside /tmp)
"""
import collections
import concurrent.futures
import importlib.util
import os
import pathlib
import random
import sys
import time
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "protocol_p9"))
sys.path.insert(1, str(HERE))

import record  # noqa: E402
import histories  # noqa: E402


def _p9c():
    spec = importlib.util.spec_from_file_location("p9c_fuzz", HERE.parent / "protocol_p9c" / "fuzz.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


p9c = _p9c()
SHAPES = ("auto", "auto", "trigger", "pin", "route")


def snapping(rec, compare):
    """`rec.snap` that compares instead of snapshotting (the probe session takes no snapshot).
    `repo` is a path (`str` or `os.PathLike`, taken as it is: a `pathlib.Path`'s own `.root` is
    `"/"`) or a repository object with a `.root`."""
    def snap(repo, ops, label=None):
        root = pathlib.Path(os.fspath(repo) if isinstance(repo, (str, os.PathLike)) else repo.root)
        origin = record._has_origin(root)
        made = []
        for op in ops:
            step = rec._step(op, None, None, origin, label)
            compare(step, root)
            made.append(step)
        return made
    return snap


def auto(rng, test, repo):
    import workflow_gate_policy_test as gpt
    import workflow_protocol_test as t
    import workflow_test_harness as h
    policy = rng.choice((None, None, gpt.PLAN_HUMAN, t.TECHNICAL_HUMAN, gpt.ACCEPTANCE_HUMAN,
                         {"schema_version": 1, "gates": {"acceptance": {"require_ci": False}}}))
    t.seed_lifecycle(repo, policy)
    run = t._AutoLifecycle(test, repo, p9c.verdicts(rng))
    reports = rng.randint(0, 2)
    decision = run.decide()
    for _ in range(90):
        if rng.random() < .25:
            run.pr = p9c.forge(rng)
            run.review_seq += 1
        if decision["disposition"] == "blocked":
            return "blocked " + decision["row"]
        if decision["disposition"] == "complete":
            if not reports:
                return "complete"
            reports -= 1
            run.pr = p9c.forge(rng)
            run.review_seq += 1
            run.report_pr()
            decision = run.decide()
            continue
        decision = run.run(decision)
    return "step cap"


def trigger(rng, test, repo_unused):
    import workflow_gate_policy_test as gpt
    import workflow_protocol_test as t
    phase = rng.choice(("AWAITING_FUNCTIONAL_REVIEW", "MILESTONE_COMPLETE"))

    def records(ev):
        kind = rng.choice(("none", "same", "other", "failure", "changes", "approved"))
        if kind == "none":
            return []
        if kind == "same":
            return [gpt.pr_record(ev.anchor, number=7)]
        if kind == "other":
            return [gpt.pr_record(ev.anchor, number=9)]
        if kind == "failure":
            return [gpt.pr_record(ev.anchor, number=7, checks="failure")]
        if kind == "changes":
            return [gpt.pr_record(ev.anchor, number=7, decision="CHANGES_REQUESTED",
                                  reviews=gpt.changes_requested(ev.anchor, "R%d" % rng.randint(1, 3)))]
        return [gpt.pr_record(ev.anchor, number=7, decision="APPROVED", reviews=gpt.approved(ev.anchor))]

    ev = gpt.ReopenRepo()
    ev.__enter__()
    try:
        ev.flow()
        if rng.random() < .8:
            ev.query(records(ev))
        ev.report(records(ev))
        if phase == "MILESTONE_COMPLETE":
            t.complete_item(ev)
        else:
            t.commit_checklist_evidence(ev.repo, 1)
        decision = t.next_action(ev.repo, "--work-item", t.WI)
        for _ in range(rng.randint(1, 2)):
            ev.begin(records(ev))
            t.next_action(ev.repo, "--work-item", t.WI)
            t.reconcile(ev.repo, decision)
            decision = t.next_action(ev.repo, "--work-item", t.WI)
    finally:
        ev.__exit__(None, None, None)
    return "complete"


def pin(rng, test, repo):
    import workflow_protocol_test as t
    import workflow_state as ws
    import workflow_test_harness as h
    version = rng.choice(("1", "2.1"))
    ids = t.implementation_item_at(repo, version)
    status = rng.choice(("BLOCK", "BLOCK", "REVISE", "APPROVE"))
    bundle = ids["B"] if rng.random() < .85 else "f" * 64
    t.write_feedback(repo, t.verdict(status, bundle=bundle, base=repo.base))
    t.next_action(repo)
    writers = [lambda: t.mutate(repo, ws.record_technical_review_block_pin, bundle_id=ids["B"],
                                review_content_id=ids["I"], now="t-pin"),
               lambda: t.mutate(repo, ws.enter_applying_review_feedback, "t-apply"),
               lambda: h.commit_state(repo, "pin and enter"),
               lambda: repo.commit("fix the blocking finding", filename=h.BUNDLE_ITEM_IMPLEMENTATION_PATH),
               lambda: h.generate_implementation_bundle(repo, stage="post-fix")]
    if status != "BLOCK" or rng.random() < .3:
        writers = writers[1:]
    for writer in writers[:rng.randint(1, len(writers))]:
        writer()
    t.next_action(repo)
    return "complete"


def route(rng, test, repo):
    import workflow_protocol_test as t
    import workflow_state as ws
    stage = rng.choice(("plan", "implementation"))
    status = rng.choice(("REVISE", "REVISE", "APPROVE"))
    role = rng.choice(("local", "manual"))
    if stage == "plan":
        version = rng.choice(("2.1", "2.2"))
        ids = t.plan_item_at(repo, "AWAITING_LOCAL_PLAN_REVIEW" if role == "local"
                             else "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", version)
        rcid, feedback_role = ids["P"], ("LOCAL_MODEL_PLAN_REVIEW" if role == "local" else "MANUAL_EXTERNAL_PLAN_REVIEW")
    else:
        ids = t.implementation_item_at(repo, "2.2") if role == "local" else t.implementation_at_manual(repo)
        rcid = ids["I"]
        feedback_role = "LOCAL_MODEL_IMPLEMENTATION_REVIEW" if role == "local" else "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"
    variant = rng.choice(("full", "no bundle fields", "stale bundle id"))
    kwargs = {"full": {"bundle": ids["B"], "base": repo.base}, "no bundle fields": {"work_item": None},
              "stale bundle id": {"bundle": "f" * 64}}[variant]
    t.write_feedback(repo, t.verdict(status, rcid=rcid, role=feedback_role, **kwargs))
    if role == "local":
        writer = ws.record_local_plan_review if stage == "plan" else ws.record_local_implementation_review
        t.mutate(repo, writer, verdict=status, bundle_id=ids["B"], review_content_id=rcid, round=1, now="t")
    else:
        writer = ws.record_manual_plan_review if stage == "plan" else ws.record_manual_implementation_review
        t.mutate(repo, writer, verdict=status, bundle_id=ids["B"], round=1, now="t", current_review_content_id=rcid,
                 feedback_role=feedback_role, feedback_review_content_id=rcid)
    decision = t.next_action(repo)
    if decision["disposition"] == "automatic" and stage == "implementation" and rng.random() < .7:
        repo.commit("a fix the applier committed", filename="docs/ai-workflow/notes.txt")
        t.reconcile(repo, decision)
        t.next_action(repo)
    return "complete"


DRIVERS = {"auto": auto, "trigger": trigger, "pin": pin, "route": route}


def history(rng, shape):
    def body(rec):
        import workflow_test_harness as h
        test = unittest.TestCase()
        with histories.writer_snaps(rec):
            if shape == "trigger":
                return trigger(rng, test, None)
            with h.ScratchRepo() as repo:
                return DRIVERS[shape](rng, test, repo)
    return body


def run_worker(n, seed, scratch):
    rng = random.Random(seed)
    compare = p9c.Compare(scratch)
    ends = collections.Counter()
    for index in range(n):
        shape = rng.choice(SHAPES)
        compare.history = f"{seed}:{index}:{shape}"
        body = history(rng, shape)
        saved = dict(os.environ)
        try:
            with record.session(str(pathlib.Path(scratch) / "s"), compare.history) as rec:
                rec.probe = True
                rec.listener = compare
                rec.snap = snapping(rec, compare)
                end = body(rec)
            ends[f"{shape} {end}"] += 1
        except Exception as exc:  # noqa: BLE001 -- the driver's own end
            if isinstance(exc, AssertionError) and exc.args and isinstance(exc.args[0], tuple) \
                    and exc.args[0][:1] == (compare.history,):
                compare.counts["mismatch"] += 1
                compare.counts["recorder_disagreement"] += 1
                compare.mismatches.append((compare.history, "recorder", repr(exc)[:400]))
                ends[f"{shape} FAILED recorder"] += 1
            else:
                ends[f"{shape} ended {type(exc).__name__}"] += 1
                if os.environ.get("P9D_FUZZ_TRACE"):
                    print("END", compare.history, repr(exc)[:300], file=sys.stderr, flush=True)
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
