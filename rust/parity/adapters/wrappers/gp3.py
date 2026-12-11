"""Parity wrappers: workflow_gate_policy, the evidence half (port slice GP-3).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_gate_policy as gate_policy
from wrappers._common import _gp2_setup, _gp3_gate_status


# --- workflow_gate_policy, the evidence half (port slice GP-3) --------------------------------
# Every wrapper runs `setup` (GP-2's steps) in the case's cwd, then the call with `Path(repo_root)`.
# A `(new_state, result)` answer is a list. `evaluate_gate` and
# `assert_acceptance_evidence_current` answer the two `workflow_state` gate-status functions the port
# does not have yet (slices 5f/5g) from `gate_status` ({"<function>": <status>}); a function the case
# does not can raises `NotImplementedError`, so the real one never runs.


def gp3_identity_at(repo_root, work_item_id, work_item, head, setup=None):
    _gp2_setup(setup)
    return gate_policy.identity_at(Path(repo_root), work_item_id, work_item, head)


def gp3_anchor_of(repo_root, work_item_id, work_item, setup=None):
    _gp2_setup(setup)
    return gate_policy.anchor_of(Path(repo_root), work_item_id, work_item)


def gp3_is_ancestor(repo_root, ancestor, descendant, setup=None):
    _gp2_setup(setup)
    return gate_policy.is_ancestor(Path(repo_root), ancestor, descendant)


def gp3_position_of(repo_root, work_item_id, work_item, head, identity_at_head=None, anchor=None, setup=None):
    _gp2_setup(setup)
    return gate_policy.position_of(Path(repo_root), work_item_id, work_item, head,
                                   identity_at_head=identity_at_head, anchor=anchor)


def gp3_current_at_anchor(repo_root, work_item_id, work_item, head, identity_at_head=None, anchor=None,
                          setup=None):
    _gp2_setup(setup)
    return gate_policy.current_at_anchor(Path(repo_root), work_item_id, work_item, head,
                                         identity_at_head=identity_at_head, anchor=anchor)


def gp3_require_head(repo_root, head, prefix, setup=None):
    _gp2_setup(setup)
    return gate_policy._require_head(Path(repo_root), head, prefix)


def gp3_ingest_functional_evidence(repo_root, state, work_item_id, record, now, setup=None):
    _gp2_setup(setup)
    return list(gate_policy.ingest_functional_evidence(Path(repo_root), state, work_item_id, record, now=now))


def gp3_functional_record_current(repo_root, work_item_id, work_item, record, anchor=None, setup=None):
    _gp2_setup(setup)
    return gate_policy.functional_record_current(Path(repo_root), work_item_id, work_item, record, anchor=anchor)


def gp3_ingest_pr_facts(repo_root, state, work_item_id, payload, now, repository=None, setup=None):
    _gp2_setup(setup)
    return list(gate_policy.ingest_pr_facts(Path(repo_root), state, work_item_id, payload, now=now,
                                            repository=repository))


def gp3_store_workflow_pr_fact(repo_root, state, work_item_id, query, now, run_ref=None, setup=None):
    _gp2_setup(setup)
    return list(gate_policy.store_workflow_pr_fact(Path(repo_root), state, work_item_id, query, now=now,
                                                   run_ref=run_ref))


def gp3_actionable_pr_keys(repo_root, state, work_item_id, policy, setup=None):
    _gp2_setup(setup)
    return gate_policy.actionable_pr_keys(Path(repo_root), state, work_item_id, policy)


def gp3_reopen_candidate(repo_root, state, work_item_id, policy, setup=None):
    _gp2_setup(setup)
    return gate_policy.reopen_candidate(Path(repo_root), state, work_item_id, policy)


def gp3_apply_invalidation(repo_root, state, work_item_id, fact, previous=None, setup=None):
    _gp2_setup(setup)
    result = gate_policy.apply_invalidation(Path(repo_root), state, work_item_id, fact, previous=previous)
    return {k: list(v) if isinstance(v, tuple) else v for k, v in result.items()}


def gp3_evaluate_gate(repo_root, state, work_item_id, gate_id, gate_status=None, setup=None):
    _gp2_setup(setup)
    with _gp3_gate_status(gate_status):
        return gate_policy.evaluate_gate(Path(repo_root), state, work_item_id, gate_id)


def gp3_assert_acceptance_evidence_current(repo_root, state, work_item_id, gate_status=None, setup=None):
    _gp2_setup(setup)
    with _gp3_gate_status(gate_status):
        return gate_policy.assert_acceptance_evidence_current(Path(repo_root), state, work_item_id)


def gp3_pr_approved_requirements(repo_root, state, work_item_id, setup=None):
    _gp2_setup(setup)
    return gate_policy.pr_approved_requirements(Path(repo_root), state, work_item_id)
