"""Parity wrappers: workflow_state step 5h.

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
import workflow_gate_policy as gate_policy
import workflow_forge as forge
import builtins as _builtins
from wrappers._common import _G5g2Tokens, _g5f_frame, _setup, _subst


# --- workflow_state step 5h ------------------------------------------------------------------
# The plan-approval guard helpers, the takeover evidence and the takeover (`git5h-*` cases),
# answered as `_g5f_frame` frames plus this process's held primitives (`held`) and holder locks
# (`ours`). `publish` lists guard bodies published (and held) by this process before the call;
# lease ids and the rotated owner token are `secrets.token_hex(16)` drawn from a counter (the
# shim's `SequenceIds`). Every constant stays inside the functions (append-only section).

def _g5h_state():
    return {"held": [list(h) for h in ws.held_primitives()], "ours": sorted(ws._guard_holder_locks)}


def _g5h_frame(repo_root, call, setup=None, publish=None):
    def run():
        for body in publish or []:
            ws._publish_plan_approval_guard(Path(repo_root), _subst(body, repo_root), ws.PLAN_APPROVAL_GUARD_PATH)
        return call()
    return _g5f_frame(repo_root, run, setup, extra=_g5h_state)


def _g5h_paths(journal_path=None, guard_path=None):
    out = {}
    if journal_path is not None:
        out["journal_path"] = Path(journal_path)
    if guard_path is not None:
        out["guard_path"] = Path(guard_path)
    return out


def _g5h_tokens(call):
    saved = ws.secrets
    ws.secrets = _G5g2Tokens()
    try:
        return call()
    finally:
        ws.secrets = saved


def g5h_plan_approval_guard_path(repo_root, path=None):
    kw = {} if path is None else {"path": Path(path)}
    return str(ws.plan_approval_guard_path(Path(repo_root), **kw))


def g5h_release_plan_approval_guard_locked(repo_root, lease_id, path=None, setup=None, publish=None):
    return _g5h_frame(repo_root, lambda: ws._release_plan_approval_guard_locked(
        Path(repo_root), lease_id, ws.PLAN_APPROVAL_GUARD_PATH if path is None else Path(path)),
        setup, publish)


def g5h_forget_inherited_guard_locks(repo_root, publish=None, forget=True, probe="other-lease", setup=None):
    def call():
        if forget:
            ws._forget_inherited_guard_locks()
        guard = ws.plan_approval_guard_path(Path(repo_root))
        return ws._guard_held_by_another_process(guard, probe, ws.PlanApprovalGuardUnavailableError)
    return _g5h_frame(repo_root, call, setup, publish)


def g5h_plan_approval_takeover_authorization_literal(evidence):
    return ws.plan_approval_takeover_authorization_literal(evidence)


def g5h_plan_approval_guard_release_authorization_literal(guard):
    return ws.plan_approval_guard_release_authorization_literal(guard)


def g5h_classify_plan_approval_materialize_target(repo_root, work_item_id, pre_state, post_state,
                                                  state_path=None, setup=None):
    _setup(repo_root, setup)
    kw = {} if state_path is None else {"state_path": Path(state_path)}
    return ws.classify_plan_approval_materialize_target(Path(repo_root), work_item_id, pre_state, post_state, **kw)


def g5h_plan_approval_state_matches_pre_transaction(repo_root, expected, state_path=None, setup=None):
    _setup(repo_root, setup)
    kw = {} if state_path is None else {"state_path": Path(state_path)}
    return ws.plan_approval_state_matches_pre_transaction(Path(repo_root), expected, **kw)


def g5h_classify_post_commit_verification_failure(classes):
    """`[class name, answer]` for an instance of each named class (`cls.__new__(cls)`: the
    classification is `isinstance` alone, so no constructor runs)."""
    import builtins as _builtins
    import json as _json_mod
    import subprocess as _subprocess_mod
    out = []
    for name in classes:
        cls = None
        for space in (ws, ws.fingerprint, gate_policy, forge, _subprocess_mod, _json_mod, _builtins):
            cls = getattr(space, name, None)
            if isinstance(cls, type) and issubclass(cls, BaseException):
                break
            cls = None
        if cls is None:
            raise ValueError("unknown exception class %r" % (name,))
        out.append([name, ws.classify_post_commit_verification_failure(cls.__new__(cls))])
    return out


def g5h_acquire_plan_approval_guard_locked(repo_root, holder_owner_token, step, role="owner",
                                           authorized_lease_id=None, now="2026-01-02T03:04:05Z",
                                           guard_path=None, journal_path=None, setup=None, publish=None):
    def call():
        # `acquire_plan_approval_guard`'s order: classify the step, then mint the lease.
        step_class = ws.plan_approval_step_class(step)
        body = {"lease_id": ws.secrets.token_hex(16), "holder_owner_token": holder_owner_token,
                "stage": "plan", "step": step, "step_class": step_class, "acquired_at": now}
        paths = {"guard_path": ws.PLAN_APPROVAL_GUARD_PATH, "journal_path": ws.PLAN_APPROVAL_JOURNAL_PATH}
        paths.update(_g5h_paths(journal_path, guard_path))
        return ws._acquire_plan_approval_guard_locked(
            Path(repo_root), body=body, holder_owner_token=holder_owner_token, role=role,
            authorized_lease_id=authorized_lease_id, **paths)
    return _g5h_frame(repo_root, lambda: _g5h_tokens(call), setup, publish)


def g5h_plan_approval_takeover_evidence(repo_root, journal_path=None, guard_path=None, setup=None, publish=None):
    paths = {}
    if journal_path is not None:
        paths["journal_path"] = Path(journal_path)
    if guard_path is not None:
        paths["guard_path"] = Path(guard_path)
    return _g5h_frame(repo_root, lambda: ws.plan_approval_takeover_evidence(Path(repo_root), **paths),
                      setup, publish)


def g5h_take_over_plan_approval_transaction(repo_root, work_item_id, now, user_authorization,
                                            evidence=None, evidence_set=None, evidence_del=None,
                                            guard_release_authorization=None, journal_path=None,
                                            guard_path=None, setup=None, publish=None):
    """`evidence`: `None` (the function gathers it), `"@evidence"` (gathered here first, then
    edited by `evidence_set` / `evidence_del`) or a literal value. `"@literal"` as either
    authorization is the literal derived from that evidence (gathered here when `None`)."""
    paths = {}
    if journal_path is not None:
        paths["journal_path"] = Path(journal_path)
    if guard_path is not None:
        paths["guard_path"] = Path(guard_path)
    evidence_paths = {"journal_path": paths.get("journal_path", ws.PLAN_APPROVAL_JOURNAL_PATH),
                      "guard_path": paths.get("guard_path", ws.PLAN_APPROVAL_GUARD_PATH)}

    def call():
        if evidence == "@evidence":
            value = ws.plan_approval_takeover_evidence(Path(repo_root), **evidence_paths)
        else:
            value = _subst(evidence, repo_root)
        if value is not None:
            for key, item in (evidence_set or {}).items():
                value[key] = _subst(item, repo_root)
            for key in evidence_del or []:
                value.pop(key, None)
        seen = value
        if seen is None and "@literal" in (user_authorization, guard_release_authorization):
            seen = ws.plan_approval_takeover_evidence(Path(repo_root), **evidence_paths)
        user = user_authorization
        if user == "@literal":
            user = ws.plan_approval_takeover_authorization_literal(seen)
        release = guard_release_authorization
        if release == "@literal":
            release = ws.plan_approval_guard_release_authorization_literal(seen["guard"])
        return _g5h_tokens(lambda: ws.take_over_plan_approval_transaction(
            Path(repo_root), work_item_id=work_item_id, now=now, user_authorization=user,
            evidence=value, guard_release_authorization=release, **paths))
    return _g5h_frame(repo_root, call, setup, publish)
