"""Parity wrappers: workflow_state step 5f.

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
import workflow_fingerprint as fp
import contextlib
import io
from wrappers._common import _g5f_forge, _g5f_frame, _g5f_state_path


# --- workflow_state step 5f ---------------------------------------------------
# Every `g5f_*` wrapper runs the optional `setup` steps (`_setup`), then answers
# {"result": ...} or {"raised": "Class: message"} plus the exception's `evidence` and `errors`;
# with `observe` the index (`git ls-files -s`) and HEAD afterwards. Temp names are the fixed
# ones of 5c. The forge transitions take a canned `run` (as `forge_query_forge_pr_facts`) and a
# canned `resolve` ({path, sha256}); both are required, so no case can reach a real `gh`. With
# `PARITY_KEY_ORDER` set (a case `env`), the result is answered as its
# `json.dumps(indent=2)` text, so the case pins the dicts' key order.


def _g5f_plan(plan):
    if plan is None:
        return None
    return {k: list(v) if isinstance(v, tuple) else v for k, v in plan._asdict().items()}


def g5f_load_pre_amendment_snapshot(repo_root, work_item_id, plan_path, registry_path, entry, setup=None):
    return _g5f_frame(repo_root, lambda: list(ws.load_pre_amendment_snapshot(
        Path(repo_root), work_item_id, plan_path, registry_path, entry)), setup)


def g5f_prove_plan_approval_index_closure(repo_root, journal, setup=None):
    return _g5f_frame(repo_root, lambda: ws.prove_plan_approval_index_closure(Path(repo_root), journal),
                      setup, observe=True)


def g5f_stage_plan_approval_commit_paths(repo_root, paths, setup=None):
    return _g5f_frame(repo_root, lambda: ws.stage_plan_approval_commit_paths(Path(repo_root), tuple(paths)),
                      setup, observe=True)


def g5f_plan_approval_member_bytes(repo_root, path, setup=None):
    def call():
        got = ws._plan_approval_member_bytes(Path(repo_root) / path)
        return None if got is None else got.decode("latin-1")
    return _g5f_frame(repo_root, call, setup)


def g5f_assert_plan_approval_members_fresh(repo_root, work_item_id, plan, setup=None):
    def call():
        if plan == "@live":
            p = fp.resolve_plan_stage_approval_commit_paths(Path(repo_root), work_item_id, ws.DEFAULT_STATE_PATH)
        else:
            p = fp.PlanApprovalCommitPlan(**{k: tuple(v) if isinstance(v, list) else v for k, v in plan.items()})
        return ws.assert_plan_approval_members_fresh(Path(repo_root), work_item_id, p)
    return _g5f_frame(repo_root, call, setup)


def g5f_resolve_fresh_plan_approval_members(repo_root, work_item_id, state_path=None, setup=None):
    return _g5f_frame(repo_root, lambda: _g5f_plan(ws.resolve_fresh_plan_approval_members(
        Path(repo_root), work_item_id, **_g5f_state_path(state_path))), setup)


def g5f_assert_plan_approval_member_set_unchanged(repo_root, journal, state_path=None, setup=None):
    return _g5f_frame(repo_root, lambda: _g5f_plan(ws.assert_plan_approval_member_set_unchanged(
        Path(repo_root), journal, **_g5f_state_path(state_path))), setup)


def g5f_stage_plan_approval_members(repo_root, journal, mode, resolution_held=None, setup=None):
    return _g5f_frame(repo_root, lambda: ws.stage_plan_approval_members(
        Path(repo_root), journal, mode=mode, resolution_held=resolution_held), setup, observe=True)


def g5f_implementing_entry_status(repo_root, work_item, base_commit, head="HEAD", setup=None):
    return _g5f_frame(repo_root, lambda: ws.implementing_entry_status(
        Path(repo_root), work_item, base_commit, head), setup)


def g5f_implementing_entry_reachable(repo_root, work_item, base_commit, head="HEAD", setup=None):
    return _g5f_frame(repo_root, lambda: ws.implementing_entry_reachable(
        Path(repo_root), work_item, base_commit, head), setup)


def g5f_verify_implementation_provenance_interval(repo_root, work_item, base_commit, head="HEAD", setup=None):
    return _g5f_frame(repo_root, lambda: ws.verify_implementation_provenance_interval(
        Path(repo_root), work_item, base_commit, head), setup)


def g5f_implementation_provenance_interval_reachable(repo_root, work_item, base_commit, head="HEAD",
                                                     setup=None):
    return _g5f_frame(repo_root, lambda: ws.implementation_provenance_interval_reachable(
        Path(repo_root), work_item, base_commit, head), setup)


def g5f_resolve_bundle_generation_outcome(repo_root, work_item, base_commit, head, setup=None):
    return _g5f_frame(repo_root, lambda: list(ws.resolve_bundle_generation_outcome(
        Path(repo_root), work_item, base_commit=base_commit, head=head)), setup)


def g5f_verify_implementation_provenance_recovery(repo_root, work_item, base_commit, head="HEAD", setup=None):
    return _g5f_frame(repo_root, lambda: ws.verify_implementation_provenance_recovery(
        Path(repo_root), work_item, base_commit=base_commit, head=head), setup)


def g5f_promote_legacy_work_item(state, repo_root, work_item_id, required_active_milestone_substring,
                                 artifacts_path, now, setup=None):
    return _g5f_frame(repo_root, lambda: ws.promote_legacy_work_item(
        state, Path(repo_root), work_item_id=work_item_id,
        required_active_milestone_substring=required_active_milestone_substring,
        artifacts_path=Path(artifacts_path), now=now), setup)


def g5f_ingest_feedback_only_verdict(repo_root, work_item_id, stage, verdict_text, parsed, setup=None):
    return _g5f_frame(repo_root, lambda: ws._ingest_feedback_only_verdict(
        Path(repo_root), work_item_id, stage=stage, verdict_text=verdict_text, parsed=parsed), setup)


def g5f_validate_gate_policy_adoption_commit(repo_root, commit, setup=None):
    return _g5f_frame(repo_root, lambda: ws.validate_gate_policy_adoption_commit(Path(repo_root), commit), setup)


def g5f_validate_gate_policy_floor_commit(repo_root, commit, setup=None):
    return _g5f_frame(repo_root, lambda: ws.validate_gate_policy_floor_commit(Path(repo_root), commit), setup)


def g5f_commit_gate_policy_floor(repo_root, now, setup=None):
    return _g5f_frame(repo_root, lambda: ws.commit_gate_policy_floor(Path(repo_root), now=now), setup,
                      observe=True)


def g5f_commit_pending_gate_policy_floor(repo_root, setup=None):
    return _g5f_frame(repo_root, lambda: ws.commit_pending_gate_policy_floor(Path(repo_root)), setup,
                      observe=True)


def g5f_gate_policy_adoption_preview(repo_root, setup=None):
    return _g5f_frame(repo_root, lambda: ws.gate_policy_adoption_preview(Path(repo_root)), setup)


def g5f_query_and_store_pr_fact(repo_root, work_item_id, now, run_ref=None, run=None, resolve=None, setup=None):
    kwargs, extra = _g5f_forge(run, resolve)
    return _g5f_frame(repo_root, lambda: ws.query_and_store_pr_fact(
        Path(repo_root), work_item_id, now=now, run_ref=run_ref, **kwargs), setup, extra=extra)


def g5f_assert_human_acceptance_pr_approved(repo_root, work_item_id, now, run_ref=None, run=None, resolve=None,
                                            setup=None):
    kwargs, extra = _g5f_forge(run, resolve)
    return _g5f_frame(repo_root, lambda: ws.assert_human_acceptance_pr_approved(
        Path(repo_root), work_item_id, now=now, run_ref=run_ref, **kwargs), setup, extra=extra)


def g5f_begin_pr_review(repo_root, work_item_id, now, run_ref=None, run=None, resolve=None, setup=None):
    kwargs, extra = _g5f_forge(run, resolve)
    return _g5f_frame(repo_root, lambda: ws.begin_pr_review(
        Path(repo_root), work_item_id, now=now, run_ref=run_ref, **kwargs), setup, extra=extra)


G5F_CLOCK = "2026-02-03T04:05:06Z"


def g5f_commit_gate_policy_floor_cli(work_item_id, now=None, setup=None):
    """`now` null: the Workflow reads its clock, `_utc_now_stamp`, fixed at `G5F_CLOCK` here (the
    Rust side runs a `FixedClock` at the same instant)."""
    import contextlib
    import io

    def call():
        buffer = io.StringIO()
        saved = ws._utc_now_stamp
        ws._utc_now_stamp = lambda: G5F_CLOCK
        try:
            with contextlib.redirect_stdout(buffer):
                kwargs = {} if now is None else {"now": lambda: now}
                code = ws._commit_gate_policy_floor_cli(work_item_id, **kwargs)
        finally:
            ws._utc_now_stamp = saved
        return {"code": code, "stdout": buffer.getvalue()}
    return _g5f_frame(".", call, setup, observe=True)


def g5f_plan_approval_gate_status(repo_root, state, work_item_id, setup=None):
    return _g5f_frame(repo_root, lambda: ws.plan_approval_gate_status(Path(repo_root), state, work_item_id), setup)


def g5f_technical_approval_gate_status(repo_root, state, work_item_id, setup=None):
    return _g5f_frame(repo_root, lambda: ws.technical_approval_gate_status(Path(repo_root), state, work_item_id),
                      setup)


def g5f_plan_approval_gate_reachable(latest_round_status, governing_workflow_version, plan_review_stages,
                                     current_review_content_id):
    return _g5f_frame(".", lambda: ws.plan_approval_gate_reachable(
        latest_round_status=latest_round_status, governing_workflow_version=governing_workflow_version,
        plan_review_stages=plan_review_stages, current_review_content_id=current_review_content_id))
