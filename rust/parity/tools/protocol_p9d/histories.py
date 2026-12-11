"""Slice P9d's histories: the automatic and mixed lifecycle tests, the write halves of
`TestTriggerAndRemedyRuns`, and the writer halves earlier slices deferred, of
`scripts/workflow_protocol_test.py` (Workflow 2.29.22; line numbers of that file). Each test runs
unchanged under the P9 recorder (`protocol_p9/record.py`), with its own assertions: a recording
whose trace differs from the test's expectation fails.

The writer-half histories (`WRITER_HALVES`) also record the state each writer leaves
(`writer_snaps`): when the repository's last `next-action` decision is an automatic or
validation one, every outermost writer call that returns adds a `next-action` step and a
`reconcile` step of that decision at the state it left (labelled `w-<writer>`). This is slice
P9d's extension of the recorder, kept in this module: it uses only `Session.snap` and
`Session.listener`, and patches inside a context manager.
"""
import contextlib
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "protocol_p9"))

import record  # noqa: E402
from unittest import mock  # noqa: E402

#: (history, test class, test method)
LIFECYCLES = [
    ("auto", "TestAutomaticLifecycle", "test_the_item_is_planned_implemented_and_accepted_with_no_person"),  # 6615
    ("autoreopen", "TestAutomaticLifecycle", "test_a_changes_requested_fact_reopens_the_item_and_it_completes_again"),  # 6645
    ("mixplan", "TestMixedLifecycle", "test_only_the_plan_human_stops_at_the_plan_gate_and_runs_the_rest_automatically"),  # 6709
    ("mixaccept", "TestMixedLifecycle", "test_only_the_acceptance_human_stops_at_the_functional_gate"),  # 6735
    ("mixtech", "TestMixedLifecycle", "test_only_the_technical_gate_human_stops_at_the_technical_gate"),  # 6755
]
WRITER_HALVES = [
    ("trquery", "TestTriggerAndRemedyRuns", "test_any_successful_query_clears_the_trigger_at_both_phases"),  # 5103
    ("trgh", "TestTriggerAndRemedyRuns", "test_gh_unavailable_stores_nothing_and_the_next_decision_is_38h_again"),  # 5122
    ("trtoggle", "TestTriggerAndRemedyRuns", "test_the_toggle_remedy_of_14b_reaches_the_human_gate_with_the_bundle_intact"),  # 5145
    ("tradopt", "TestTriggerAndRemedyRuns", "test_an_adoption_at_14b_stales_the_bundle_and_is_not_a_remedy"),  # 5155
    ("trwithdraw", "TestTriggerAndRemedyRuns", "test_the_withdrawal_remedy_of_14b_reaches_plan_satisfy_through_both_stages_again"),  # 5172
    ("trfloor", "TestTriggerAndRemedyRuns", "test_a_pending_floor_is_evaluated_virtually_and_next_action_writes_nothing"),  # 5190
    ("rpapply", "TestRevisingPlanRows", "test_a_recorded_revise_is_applied_whatever_its_bundle_fields_say"),  # 1510
    ("rpwrapper", "TestRevisingPlanRows", "test_after_a_wrapper_only_regeneration_the_old_bundle_id_is_advisory"),  # 1530
    ("rpwithdraw", "TestRevisingPlanRows", "test_an_unrecorded_revise_then_a_withdrawal_is_row_8"),  # 1658
    ("v1block", "TestImplementationReviewRowsV1", "test_a_current_block_is_row_31_and_after_the_apply_row_35"),  # 1998
    ("v1applied", "TestImplementationReviewRowsV1", "test_an_applied_revise_with_a_reachable_gate_offers_approval"),  # 2032
    ("applying", "TestApplyingRows", "test_content_bound_revise_variants_are_row_36"),  # 2070
    ("routeplan", "TestIngestToApplyRouting", "test_plan_stage"),  # 3325
    ("routeimpl", "TestIngestToApplyRouting", "test_implementation_stage"),  # 3356
]


def body_of(cls, method, snaps=False):
    def body(rec):
        import workflow_protocol_test as t
        test = getattr(t, cls)(method)
        with writer_snaps(rec) if snaps else contextlib.nullcontext():
            try:
                getattr(test, method)()
            finally:
                test.doCleanups()
    return body


def policy_satisfied(rec):
    """`test_2_7_0_reads_every_simulated_state_and_refuses_the_new_basis` (5989), its current side
    (the 2.7.0 module is not available from `scripts/`): at the manual plan stage with the
    external `APPROVE` ingested, `next-action`; then `/satisfy-gate plan`'s record written by
    `state_transaction` (the `POLICY_SATISFIED` basis 2.7.0 refuses), and `next-action` again
    (the current release reads its own state, 6007)."""
    import workflow_gate_policy_test as gpt
    import workflow_protocol_test as t
    import workflow_state as ws
    import workflow_test_harness as h
    with writer_snaps(rec), h.ScratchRepo() as repo:
        P, B = gpt.plan_at_manual(repo)
        gpt.ingest(repo, "plan", gpt.manual_text("plan", P, B, base=repo.base))
        t.next_action(repo)
        record_ = ws.build_policy_approval_record(repo.root, h.read_state(repo), t.WI, "plan", now="t-sat")
        ws.state_transaction(repo.root, lambda state: ws.apply_plan_approval(state, t.WI, record_, "t-sat"))
        t.next_action(repo)


# -- P9d's additions: states the Python tests do not build, each a value-level near miss on the
# -- automatic history (labelled in the case id), for the mutants no test state kills ------------


@contextlib.contextmanager
def restored(repo):
    """The state file as it was on exit (a near miss is taken, then the history goes on)."""
    import workflow_gate_policy as g
    path = pathlib.Path(repo.root) / record.STATE
    saved = path.read_bytes()
    try:
        yield
    finally:
        path.write_bytes(saved)
        g.clear_caches()


def automatic_additions(rec, completed=None):
    """On `TestAutomaticLifecycle`'s run (6545; `seed_lifecycle`, `_AutoLifecycle`, the default
    policy), each near miss taken on the state of the moment and then undone:
    - `feedback-other-bundle` (row 14a): the external verdict file names another bundle; the
      ledger still holds both stages, so only `verdict_approve_bound` is unmet (14b);
    - `proof-last-completed-null` (row 23, CP1 after its writer): the item's
      `last_completed_checkpoint_id` cleared, so the same-phase proof fails;
    - `report-before-query` (row 38h, nothing queried yet): a reported fact with no stored one,
      so the Workflow's own query is due (38d);
    - `approval-stale` (row 38h): the technical approval marked stale
      (`mark_technical_approval_stale`), so `technical_approval_current` is unmet;
    - `failed-flow` (row 38h): a failed functional flow reported, so the gate is not satisfiable
      and nothing is obtainable (38i); `failed-flow-queried` after the Workflow's own query stored
      the fact (`query_and_store_pr_fact`); `failed-flow-same-report` with the same fact reported
      again (newer, the same signature: no query is due, the query is pending, and a non-PR
      requirement is unmet);
    - after the completion, a changes-requested fact reported and queried (the reopen, row 38d
      `pr_review_actionable`), then `key-applied` (`mark_pr_key_applied` alone: the key no longer
      actionable), `review-id-only` (a report differing from the stored fact only by its review id),
      `same-fact` (the stored fact reported again: newer, the same signature); and on the
      completed item `decision-only` (a report differing from the stored fact only by its review
      decision).
    With `completed`, the history stops after `decision-only` with `completed(rec, test, repo,
    run, anchor)` (the histories of `signature_additions`): every step up to there is the same as
    `autoadd`'s, so the recorder's dedup keeps only what `completed` adds."""
    import json as _json
    import workflow_gate_policy_test as gpt
    import workflow_protocol_test as t
    import workflow_state as ws
    import workflow_test_harness as h
    test = t.TestAutomaticLifecycle("test_a_changes_requested_fact_reopens_the_item_and_it_completes_again")
    with h.ScratchRepo() as repo:
        t.seed_lifecycle(repo)
        run = t._AutoLifecycle(test, repo)
        decision = run.step_to("14a")
        feedback = t.feedback_path(repo)
        text = feedback.read_text()
        bundle = run.bundle_id("plan")
        assert bundle in text, "the verdict names the bundle"
        feedback.write_text(text.replace(bundle, "f" * 64))
        rec.snap(repo, [("next", None, None)], "feedback-other-bundle")
        feedback.write_text(text)
        decision = run.step_to("23")
        run.implementation_checkpoint(decision["action"]["arguments"])
        with restored(repo):
            state = h.read_state(repo)
            state["work_items"][t.WI]["last_completed_checkpoint_id"] = None
            h.write_state(repo, state)
            rec.snap(repo, [("reconcile", decision, None)], "proof-last-completed-null")
        decision = run.step_to("38h")
        with restored(repo):
            run.report_pr()
            rec.snap(repo, [("next", None, None)], "report-before-query")
        with restored(repo):
            h.write_state(repo, ws.mark_technical_approval_stale(h.read_state(repo), t.WI, "t-stale"))
            rec.snap(repo, [("next", None, None)], "approval-stale")
        with restored(repo):
            t.recorded(test, repo, "functional_evidence", _json.dumps(gpt.functional_record(run.anchor(), status="failed")))
            rec.snap(repo, [("next", None, None)], "failed-flow")
            ws.query_and_store_pr_fact(repo.root, t.WI, now="t-query", run=run.run_forge, resolve=run.resolve_gh)
            rec.snap(repo, [("next", None, None)], "failed-flow-queried")
            run.report_pr()
            rec.snap(repo, [("next", None, None)], "failed-flow-same-report")
        decision = run.run(decision)
        assert (decision["row"], decision["disposition"]) == ("40", "complete"), decision
        anchor = run.anchor()

        def report(records, label):
            t.recorded(test, repo, "pr_review_result", _json.dumps(gpt.reported_payload(records, anchor)))
            rec.snap(repo, [("next", t.WI, None)], label)

        with restored(repo):
            report([gpt.pr_record(anchor, decision="APPROVED")], "decision-only")
        if completed is not None:
            return completed(rec, test, repo, run, anchor)
        run.pr.update(review="changes_requested")
        run.review_seq = 1
        run.report_pr()
        decision = run.run(run.decide())
        assert (decision["row"], decision["reason"]["code"]) == ("38d", "pr_review_actionable"), decision
        with restored(repo):
            key = decision["action"]["arguments"].get("key") or next(
                iter(h.read_state(repo)["work_items"][t.WI]["gate_evidence"]["pr_keys"]["reopened_for"]))
            h.write_state(repo, ws.mark_pr_key_applied(h.read_state(repo), t.WI, key, "t-applied"))
            rec.snap(repo, [("next", t.WI, None)], "key-applied")
        with restored(repo):
            report([gpt.pr_record(anchor, decision="CHANGES_REQUESTED", reviews=gpt.changes_requested(anchor, "R2"))],
                   "review-id-only")
        with restored(repo):
            report(run.records(), "same-fact")


def signature_additions(field):
    """`autoadd` up to `decision-only`, then on the completed item (row 40) a reported fact the
    same as the stored one but for one more field of the 38d signature (`_fact_signature`, 1745),
    so the Workflow's own query is due (38d `pr_query_due`): `reviewed-head-only` (its
    `reviewed_head` names the base commit) or `failing-only` (one more name in `checks.failing`,
    `checks.state` unchanged). A forge payload cannot build either: `reviewed_head` comes with a
    review decision and `checks.failing` with a `failure` state (`workflow_forge._derive`), so the
    `decision-only` report (the same `record-external-result` as `autoadd`'s, deduplicated) is
    edited by hand to the stored fact's values plus the one field; the shape validator
    (`_fact_errors`) holds no field to another."""
    def completed(rec, test, repo, run, anchor):
        import json as _json
        import workflow_gate_policy_test as gpt
        import workflow_protocol_test as t
        import workflow_test_harness as h
        with restored(repo):
            t.recorded(test, repo, "pr_review_result",
                       _json.dumps(gpt.reported_payload([gpt.pr_record(anchor, decision="APPROVED")], anchor)))
            state = h.read_state(repo)
            evidence = state["work_items"][t.WI]["gate_evidence"]
            stored, reported = evidence["pr"], evidence["pr_reported"]
            for name in ("state", "head", "review_decision", "reviewed_head", "checks", "review_id"):
                reported[name] = _json.loads(_json.dumps(stored[name]))
            if field == "reviewed_head":
                assert reported["reviewed_head"] != repo.base, "the base is another commit"
                reported["reviewed_head"] = repo.base
            else:
                reported["checks"]["failing"] = sorted(reported["checks"]["failing"] + ["lint"])
            h.write_state(repo, state)
            label = {"reviewed_head": "reviewed-head-only", "failing": "failing-only"}[field]
            rec.snap(repo, [("next", t.WI, None)], label)

    return lambda rec: automatic_additions(rec, completed)


ADDITIONS = [("polsat", policy_satisfied), ("autoadd", automatic_additions),
             ("sighead", signature_additions("reviewed_head")), ("sigfail", signature_additions("failing"))]


def writers():
    """The writers a writer-half test calls, `(owner, attribute)`: the test module's helpers, the
    harness's commits and generators, and the `workflow_state` writers the tests call directly."""
    import workflow_gate_policy_test as gpt
    import workflow_protocol_test as t
    import workflow_state as ws
    import workflow_test_harness as h
    return [(t, "mutate"), (t, "write_feedback"), (t, "write_policy_file"), (t, "commit_policy_file"),
            (h, "commit_state"), (h, "generate_implementation_bundle"), (h, "generate_plan_bundle"),
            (h, "publish_and_bind_plan_bundle"), (h.ScratchRepo, "commit"),
            (gpt, "record_local"), (gpt, "ingest"),
            (ws, "begin_pr_review"), (ws, "satisfy_acceptance_gate"), (ws, "state_transaction"),
            (ws, "adopt_gate_policy"), (ws, "commit_gate_policy_floor")]


AUTOMATIC = ("automatic", "validation")


@contextlib.contextmanager
def writer_snaps(rec):
    """Each outermost writer call that returns is followed by `rec.snap(root, ops)`, where `ops`
    is `next-action` (in the form of the repository's last plain `next-action` call) and
    `reconcile` of that call's decision, when the decision is automatic or validation (armed). A
    new decision at the repository re-arms or disarms; a writer raising snaps nothing."""
    roots = {}
    armed = {}
    depth = [0]
    previous = rec.listener

    def listener(step, root):
        roots[step["n"]] = str(pathlib.Path(root).resolve())
        if previous is not None:
            previous(step, root)

    def note(step):
        if step["op"][0] == "next" and not step["op"][2] and isinstance(step.get("seen"), dict):
            decision = step["seen"]
            armed[roots[step["n"]]] = (step["op"][1], decision if decision.get("disposition") in AUTOMATIC
                                       else None)

    def root_of(args, kwargs):
        repo = kwargs.get("repo", args[0] if args else None)
        if repo is None and "repo_root" in kwargs:
            repo = kwargs["repo_root"]
        if not isinstance(repo, (str, pathlib.PurePath)):
            repo = getattr(repo, "root", None)  # a ScratchRepo or a gpt repository (a Path's own `.root` is "/")
        return str(pathlib.Path(repo).resolve()) if isinstance(repo, (str, pathlib.Path)) else None

    def wrap(name, original):
        def wrapped(*args, **kwargs):
            depth[0] += 1
            try:
                result = original(*args, **kwargs)
            finally:
                depth[0] -= 1
            if depth[0] == 0:
                for step in rec.steps:
                    if "noted" not in step:
                        note(step)
                        step["noted"] = True
                root = root_of(args, kwargs)
                work_item, decision = armed.get(root, (None, None))
                if decision is not None:
                    depth[0] += 1  # the answers the snap takes run no writer snap of their own
                    try:
                        rec.snap(root, [("next", work_item, None), ("reconcile", decision, None)], "w-" + name)
                    finally:
                        depth[0] -= 1
                    for step in rec.steps:
                        step["noted"] = True
            return result
        return wrapped

    def guarded(original):
        """A protocol call of the test's: no writer it runs inside is a writer of the test's."""
        def call(*args, **kwargs):
            depth[0] += 1
            try:
                return original(*args, **kwargs)
            finally:
                depth[0] -= 1
        return call

    with contextlib.ExitStack() as stack:
        rec.listener = listener
        stack.callback(setattr, rec, "listener", previous)
        for owner, attr in writers():
            stack.enter_context(mock.patch.object(owner, attr, wrap(attr.replace("_", "-"), getattr(owner, attr))))
        import workflow_protocol_test as t
        for attr in ("next_action", "reconcile", "record_external"):
            stack.enter_context(mock.patch.object(t, attr, guarded(getattr(t, attr))))
        yield
    for step in rec.steps:
        step.pop("noted", None)
