"""Slice P9c's histories: the human-gate lifecycle tests of `scripts/workflow_protocol_test.py`
(Workflow 2.29.22; line numbers of that file), each run unchanged under the P9 recorder
(`protocol_p9/record.py`). The test's own assertions run too: a recording whose trace differs
from the test's expectation fails."""
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "protocol_p9"))

import record  # noqa: E402,F401  (sys.path)

#: (history, test class, test method)
HISTORIES = [
    ("h22", "TestLifecycleEndToEnd2_2", "test_from_no_work_item_to_milestone_complete"),          # 4302
    ("h22cp1", "TestLifecycleEndToEnd2_2", "test_the_first_checkpoint_is_same_phase_progress"),    # 4316
    ("h22gate", "TestLifecycleEndToEnd2_2", "test_a_gates_own_decision_is_refused_by_reconcile"),  # 4331
    ("v1plan", "TestLifecycleEndToEndV1", "test_the_plan_round"),                                # 4344
    ("v1impl", "TestLifecycleEndToEndV1", "test_the_implementation_round"),                      # 4365
    ("human", "TestAllHumanLifecycle", "test_every_gate_stops_for_a_person_and_a_red_fact_reopens_the_item"),  # 6779
]


def body_of(cls, method):
    def body(rec):
        import workflow_protocol_test as t
        test = getattr(t, cls)(method)
        getattr(test, method)()
    return body


# -- P9c's additions: states the Python tests do not build, each a value-level near miss on a
# -- history (labelled in the case id), for the mutants no test state kills -----------------------

def checkpoint_additions(rec):
    """On `TestLifecycleEndToEnd2_2`'s run, at the first checkpoint's decision (row 23, CP1):
    the decision reconciled before its writer ran (`before-writer`: the same phase and nothing
    completed, so the same-phase proof fails), then, after the writer, with the state's
    `last_completed_checkpoint_id` cleared (`proof-last-completed-null`: CP1 is completed, but
    the proof also asks that the item's last completed checkpoint be among the completed)."""
    import workflow_protocol_test as t
    import workflow_test_harness as h
    test = t.TestLifecycleEndToEnd2_2("test_the_first_checkpoint_is_same_phase_progress")
    with h.ScratchRepo() as repo:
        t._seed_unrouted(repo, "2.2")
        run = t._Lifecycle(test, repo, test.VERDICTS)
        decision = run.run(run.drive(until="human_gate"))
        assert (decision["row"], decision["action"]["arguments"]["checkpoint_id"]) == ("23", "CP1"), decision
        rec.snap(repo, [("reconcile", decision, None)], "before-writer")
        run.implementation_checkpoint(decision["action"]["arguments"])
        state = h.read_state(repo)
        state["work_items"][t.WI]["last_completed_checkpoint_id"] = None
        h.write_state(repo, state)
        rec.snap(repo, [("reconcile", decision, None)], "proof-last-completed-null")


def fact_additions(rec):
    """On `TestAllHumanLifecycle`'s run, right after the Workflow's own query stored the
    `workflow_gh` fact (row 38d, `pr_review_actionable`): the same fact reported again
    (`same-fact`: newer, an equal signature, so no query is due) and then an approval reported
    (`approved`: newer, another signature, so a query is due)."""
    import workflow_protocol_test as t
    import workflow_test_harness as h
    test = t.TestAllHumanLifecycle("test_every_gate_stops_for_a_person_and_a_red_fact_reopens_the_item")
    with h.ScratchRepo() as repo:
        t._seed_unrouted(repo, "2.2")
        h.git(repo, "remote", "add", "origin", "https://github.com/o/r.git")
        run = t._AutoLifecycle(test, repo, test.VERDICTS, audited=False)
        run.drive()
        run.pr.update(review="changes_requested")
        run.review_seq = 1
        run.report_pr()
        decision = run.run(run.decide())
        assert (decision["row"], decision["reason"]["code"]) == ("38d", "pr_review_actionable"), decision
        run.report_pr()
        same = run.decide()
        assert same["reason"]["code"] == "pr_review_actionable", same
        run.pr.update(review="approved")
        run.report_pr()
        approved = run.decide()
        assert approved["reason"]["code"] == "pr_query_due", approved


ADDITIONS = [("h22add", checkpoint_additions), ("humanfact", fact_additions)]
