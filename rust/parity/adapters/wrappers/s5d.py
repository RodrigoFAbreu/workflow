"""Parity wrappers: workflow_state git transitions (port step 5d).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
from wrappers._common import (
    _G5D_CHILDREN,
    _claims_listing,
    _evidence,
    _g5c_fixed_temp,
    _probing,
    _setup,
    _subst,
)


# --- workflow_state git transitions (port step 5d) ----------------------------
# `publish_guard` and `hold_flock` are setup steps (see `_setup`): the first publishes a guard
# body so this process holds its lock, the second starts a child process holding an exclusive
# flock on a file until the wrapper exits.

import atexit as _atexit  # noqa: E402
import sys as _sys  # noqa: E402


def _g5d_reap():
    for child in _G5D_CHILDREN:
        child.kill()
        child.wait()


_atexit.register(_g5d_reap)


def _g5d_mask(value, names):
    if isinstance(value, dict):
        return {k: ("<id>" if k in names and isinstance(v, str) else _g5d_mask(v, names)) for k, v in value.items()}
    if isinstance(value, list):
        return [_g5d_mask(v, names) for v in value]
    return value


def _g5d_request(request):
    return {"holder_owner_token": request.get("holder_owner_token"), "checkpoint_id": request.get("checkpoint_id"),
            "step": request["step"], "step_class": request["step_class"], "now": request["now"],
            "role": request.get("role") or "owner", "authorized_lease_id": request.get("authorized_lease_id")}


def g5d_discover_current_bundle_generation_record_commit(repo_root, work_item_id, base_commit, head,
                                                         implementation_revision):
    return ws.discover_current_bundle_generation_record_commit(
        Path(repo_root), work_item_id, base_commit, head, implementation_revision)


def g5d_classify_generation_record_interval(repo_root, work_item_id, implementation_revision,
                                            chronological_commits, classification):
    classes = tuple({k: "" for k in classification[name]} for name in (
        "protected_paths", "protected_prefixes", "excluded_paths", "excluded_prefixes"))
    return ws._classify_generation_record_interval(
        Path(repo_root), work_item_id, implementation_revision, chronological_commits, classes)


def g5d_other_revision_found_suffix(repo_root, work_item_id, base_commit, head, implementation_revision):
    return ws._other_revision_found_suffix(Path(repo_root), work_item_id, base_commit, head, implementation_revision)


def g5d_discover_current_functional_checklist_evidence(repo_root, work_item_id, base_commit, head,
                                                       implementation_revision):
    return ws.discover_current_functional_checklist_evidence(
        Path(repo_root), work_item_id, base_commit, head, implementation_revision)


def g5d_classify_plan_approval_outcome(repo_root, journal):
    return ws.classify_plan_approval_outcome(Path(repo_root), journal)


def g5d_claim_or_refuse(repo_root, work_item_id, record, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _probing(repo_root, True, ws._claim_or_refuse(Path(repo_root), work_item_id, _subst(record, repo_root)))


def g5d_classify_checkpoint_start(repo_root, work_item_id, checkpoint_id, state=None, setup=None):
    _setup(repo_root, setup)
    return list(ws._classify_checkpoint_start(Path(repo_root), work_item_id, checkpoint_id, state))


def g5d_observe_checkpoint_start_release(repo_root, work_item_id, checkpoint_id, setup=None):
    _setup(repo_root, setup)
    return ws.observe_checkpoint_start_release(Path(repo_root), work_item_id, checkpoint_id)


def g5d_current_owner_token(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return list(ws._current_owner_token(Path(repo_root), work_item_id))


def g5d_clear_malformed_guard(repo_root, work_item_id, user_authorization, setup=None):
    _setup(repo_root, setup)
    return _probing(repo_root, True, ws.clear_malformed_guard(
        Path(repo_root), work_item_id, user_authorization=user_authorization))


def g5d_guard_holder_is_running(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return ws.guard_holder_is_running(Path(repo_root), work_item_id)


def g5d_assert_claim_owner(repo_root, work_item_id, owner_token, setup=None):
    _setup(repo_root, setup)
    return ws.assert_claim_owner(Path(repo_root), work_item_id, owner_token)


def g5d_takeover_evidence(repo_root, work_item_id, mask=None, setup=None):
    _setup(repo_root, setup)
    return _g5d_mask(ws.takeover_evidence(Path(repo_root), work_item_id), set(mask or ()))


def g5d_read_amendment_witness(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return _evidence(lambda: ws.read_amendment_witness(Path(repo_root), work_item_id))


def g5d_write_registry_and_mapping(repo_root, registry_path, mapping_path, registry, mapping, setup=None):
    _setup(repo_root, setup)
    return ws.write_registry_and_mapping(Path(repo_root), Path(registry_path), Path(mapping_path), registry, mapping)


def g5d_acquire_guard_locked(repo_root, work_item_id, body, request, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    request = _g5d_request(request)

    def call():
        with ws.guard_mutation_lock(Path(repo_root), work_item_id):
            return ws._acquire_guard_locked(
                Path(repo_root), work_item_id, body=_subst(body, repo_root),
                holder_owner_token=request["holder_owner_token"], role=request["role"],
                authorized_lease_id=request["authorized_lease_id"])
    return _probing(repo_root, True, call())


def g5d_release_guard_path(repo_root, work_item_id, lease_id, setup=None):
    _setup(repo_root, setup)
    return _probing(repo_root, True, ws._release_guard_path(Path(repo_root), work_item_id, lease_id))


def _witness_frame(repo_root, call):
    """`_probing` of the call; a refusal or an error answers `{"raised", "claims"}` (and `"evidence"`
    when it has one): the claims directory lies under `.git`, so the listing is what shows that the
    temp file of a failed replace was removed (the Rust op builds the same frame)."""
    try:
        return _probing(repo_root, True, call())
    except Exception as exc:  # noqa: BLE001
        out = {"raised": "%s: %s" % (type(exc).__name__, exc), "claims": _claims_listing(repo_root)}
        evidence = getattr(exc, "evidence", None)
        if evidence is not None:
            out["evidence"] = evidence
        return out


def g5d_publish_amendment_witness(repo_root, work_item_id, witness, locked=True, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)

    def call():
        if locked:
            with ws.lifecycle_lock(Path(repo_root), work_item_id):
                return ws._publish_amendment_witness(Path(repo_root), work_item_id, _subst(witness, repo_root))
        return ws._publish_amendment_witness(Path(repo_root), work_item_id, _subst(witness, repo_root))
    return _witness_frame(repo_root, call)


def g5d_rollback_witness(repo_root, work_item_id, witness, locked=True, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)

    def call():
        if locked:
            with ws.lifecycle_lock(Path(repo_root), work_item_id):
                return ws._rollback_witness(Path(repo_root), work_item_id, _subst(witness, repo_root), {})
        return ws._rollback_witness(Path(repo_root), work_item_id, _subst(witness, repo_root), {})
    return _witness_frame(repo_root, call)


def g5d_acquire_guard(repo_root, work_item_id, request, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    request = _g5d_request(request)
    return _probing(repo_root, True, ws.acquire_guard(
        Path(repo_root), work_item_id, holder_owner_token=request["holder_owner_token"],
        checkpoint_id=request["checkpoint_id"], step=request["step"], step_class=request["step_class"],
        now=request["now"], role=request["role"], authorized_lease_id=request["authorized_lease_id"]))


def g5d_release_guard(repo_root, work_item_id, lease, setup=None):
    _setup(repo_root, setup)
    return _probing(repo_root, True, ws.release_guard(Path(repo_root), work_item_id, _subst(lease, repo_root)))


def g5d_owner_mutation(repo_root, work_item_id, owner_token, checkpoint_id, step, step_class, now,
                       body=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    inside, raised = None, None
    try:
        with ws.owner_mutation(Path(repo_root), work_item_id, owner_token, checkpoint_id=checkpoint_id,
                               step=step, step_class=step_class, now=now) as claim:
            inside = {"claim": claim, "held": [list(h) for h in ws.held_primitives()],
                      "claims": _claims_listing(repo_root)}
            if body and body.get("raise"):
                raise RuntimeError(body["raise"])
    except Exception as exc:  # noqa: BLE001
        raised = "%s: %s" % (type(exc).__name__, exc)
    report = {"inside": inside, "after": [list(h) for h in ws.held_primitives()],
              "claims": _claims_listing(repo_root)}
    if raised is not None:
        report["raised"] = raised
    return report


def g5d_release_checkpoint(repo_root, work_item_id, checkpoint_id, owner_token, now=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    kwargs = {} if now is None else {"now": now}
    return _probing(repo_root, True, ws.release_checkpoint(
        Path(repo_root), work_item_id, checkpoint_id, owner_token=owner_token, **kwargs))
