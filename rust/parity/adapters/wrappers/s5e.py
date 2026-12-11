"""Parity wrappers: workflow_state git transitions (port step 5e).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
import os
import json
from wrappers._common import (
    _claims_listing,
    _g5c_fixed_temp,
    _g5c_in_fixed_tmp,
    _g5e_locked,
    _setup,
    _subst,
)


# --- workflow_state git transitions (port step 5e) --------------------------------------------
# Every wrapper answers `{"result" | "raised", "claims", "held"}` (the claims directory and the held
# lock primitives afterwards, plus the `evidence` and `ownership_evidence` of a refusal), as the Rust
# ops do. `"@probe"`, `"@witness"`, `"@here"` and `"@evidence"` stand for the live `_probe_worktrees`,
# `read_amendment_witness`, this worktree's probed record and `takeover_evidence`; `evidence_set`
# and `evidence_del` edit that evidence and `"@literal:KIND"` is the literal derived from it.

import contextlib as _contextlib  # noqa: E402
import io as _io  # noqa: E402


def _g5e_frame(repo_root, call):
    out = {}
    try:
        out["result"] = call()
    except Exception as exc:  # noqa: BLE001
        out["raised"] = "%s: %s" % (type(exc).__name__, exc)
        evidence = getattr(exc, "evidence", None)
        if evidence is not None:
            out["evidence"] = evidence
        ownership = getattr(exc, "ownership_evidence", None)
        if ownership is not None:
            out["ownership_evidence"] = ownership
    out["claims"] = _claims_listing(repo_root)
    out["held"] = [list(h) for h in ws.held_primitives()]
    return out


def _g5e_probe(repo_root, probe):
    if probe == "@probe":
        return ws._probe_worktrees(Path(repo_root))
    return _subst(probe, repo_root)


def _g5e_witness(repo_root, work_item_id, witness):
    if witness == "@witness":
        return ws.read_amendment_witness(Path(repo_root), work_item_id)
    return _subst(witness, repo_root)


def _g5e_evidence(repo_root, work_item_id, evidence, evidence_set=None, evidence_del=None):
    if evidence is None:
        return None
    if evidence == "@evidence":
        value = ws.takeover_evidence(Path(repo_root), work_item_id)
    else:
        value = _subst(evidence, repo_root)
    for key, item in (evidence_set or {}).items():
        value[key] = _subst(item, repo_root)
    for key in evidence_del or []:
        value.pop(key, None)
    return value


def _g5e_literal(value, work_item_id, checkpoint_id, evidence):
    if isinstance(value, str) and value.startswith("@literal:"):
        kind = value[len("@literal:"):]
        if kind == "takeover":
            return ws.takeover_authorization_literal(work_item_id, evidence, checkpoint_id)
        if kind == "guard-release":
            return ws.guard_release_authorization_literal(evidence["guard"])
        if kind == "recovery":
            return ws.abandoned_guard_recovery_authorization_literal(work_item_id, evidence)
    return value


def g5e_parse_reconciliation_table(repo_root, commit, plan_path=None):
    kwargs = {} if plan_path is None else {"plan_path": plan_path}
    return {str(k): v for k, v in ws.parse_reconciliation_table(Path(repo_root), commit, **kwargs).items()}


def g5e_pre_flight_wfo_ledger_coverage(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return _g5c_in_fixed_tmp(lambda: ws._pre_flight_wfo_ledger_coverage(Path(repo_root), work_item_id))


def g5e_write_findings_record_cli(work_item_id, chdir=None, setup=None):
    if chdir is not None:
        os.chdir(chdir)
    _setup(".", setup)
    buffer = _io.StringIO()
    with _contextlib.redirect_stdout(buffer):
        code = ws._write_findings_record_cli(work_item_id)
    return {"code": code, "stdout": buffer.getvalue()}


def g5e_verify_checkpoint_reachability_conformance(repo_root, commit, work_item_id, setup=None):
    _setup(repo_root, setup)
    return ws.verify_checkpoint_reachability_conformance(repo_root, commit, work_item_id)


def g5e_verify_wfo_ledger_coverage(repo_root, commit, setup=None):
    _setup(repo_root, setup)
    return _g5c_in_fixed_tmp(lambda: ws.verify_wfo_ledger_coverage(repo_root, commit))


def g5e_resolving_commits_trailers(cwd, head, seq, work_item_id, setup=None):
    _setup(".", setup)
    return sorted(ws._resolving_commits_trailers(cwd, head, seq, work_item_id))


def g5e_open_witness_liveness(repo_root, work_item_id, witness, probe, setup=None):
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: list(ws._open_witness_liveness(
        Path(repo_root), work_item_id, _g5e_witness(repo_root, work_item_id, witness),
        _g5e_probe(repo_root, probe))))


def g5e_resolution_visible_anywhere(repo_root, work_item_id, witness, probe, setup=None):
    _setup(repo_root, setup)

    def call():
        found, unreadable = ws._resolution_visible_anywhere(
            Path(repo_root), work_item_id, _g5e_witness(repo_root, work_item_id, witness),
            _g5e_probe(repo_root, probe))
        return [[list(f) for f in found], unreadable]
    return _g5e_frame(repo_root, call)


def g5e_lagging_checks(repo_root, work_item_id, witness, probe, derivable=None, setup=None):
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws._lagging_checks(
        Path(repo_root), work_item_id, _g5e_witness(repo_root, work_item_id, witness),
        _g5e_probe(repo_root, probe), derivable=frozenset(tuple(x) for x in (derivable or []))))


def g5e_bootstrap_derivable_entries(repo_root, work_item_id, probe, here=None, setup=None):
    _setup(repo_root, setup)

    def call():
        live = _g5e_probe(repo_root, probe)
        if here == "@here":
            found = ws._find_probed_worktree(live, ws._git_identity(Path(repo_root))[2],
                                             ws._worktree_git_dir(Path(repo_root)))
        elif here is None:
            found = None
        else:
            found = _subst(here, repo_root)
        rows = [list(x) for x in ws._bootstrap_derivable_entries(live, found, work_item_id)]
        return sorted(rows, key=lambda r: json.dumps(r, sort_keys=True, ensure_ascii=False, separators=(",", ":")))
    return _g5e_frame(repo_root, call)


def g5e_bootstrap_amendment_witness(repo_root, work_item_id, probe, locked=True, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: _g5e_locked(
        repo_root, work_item_id, locked, lambda: ws._bootstrap_amendment_witness(
            Path(repo_root), work_item_id, _g5e_probe(repo_root, probe))))


def g5e_evaluate_lifecycle(repo_root, work_item_id, side, journal=None, locked=True, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: _g5e_locked(
        repo_root, work_item_id, locked, lambda: list(ws._evaluate_lifecycle(
            Path(repo_root), work_item_id, side,
            journal=None if journal is None else _subst(journal, repo_root)))))


def g5e_enforce_claim_lifecycle(repo_root, work_item_id, locked=True, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: _g5e_locked(
        repo_root, work_item_id, locked, lambda: ws._enforce_claim_lifecycle(Path(repo_root), work_item_id)))


def g5e_assert_amendment_resolution_held(repo_root, work_item_id, journal, setup=None):
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.assert_amendment_resolution_held(
        Path(repo_root), work_item_id, _subst(journal, repo_root)))


def g5e_reserve_amendment_resolution(repo_root, work_item_id, journal, now, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.reserve_amendment_resolution(
        Path(repo_root), work_item_id, _subst(journal, repo_root), now=now))


def g5e_advance_amendment_witness(repo_root, work_item_id, journal=None, commit=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.advance_amendment_witness(
        Path(repo_root), work_item_id, journal=None if journal is None else _subst(journal, repo_root),
        commit=commit))


def g5e_release_amendment_resolution(repo_root, work_item_id, journal_tokens, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.release_amendment_resolution(
        Path(repo_root), work_item_id, journal_tokens))


def _g5e_clear_auth(repo_root, work_item_id, value):
    if isinstance(value, str) and value.startswith("@clear-literal:"):
        digest = ws._witness_sha256(Path(repo_root), work_item_id)
        fn = (ws.amendment_witness_clear_literal if value.endswith("witness")
              else ws.amendment_resolution_clear_literal)
        return fn(work_item_id, digest)
    return _subst(value, repo_root)


def g5e_clear_witness(repo_root, work_item_id, user_authorization, expected_status, literal, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    literal_fn = (ws.amendment_witness_clear_literal if literal == "witness"
                  else ws.amendment_resolution_clear_literal)
    return _g5e_frame(repo_root, lambda: ws._clear_witness(
        Path(repo_root), work_item_id, user_authorization=_g5e_clear_auth(repo_root, work_item_id, user_authorization),
        expected_status=expected_status, literal_fn=literal_fn))


def g5e_clear_amendment_witness(repo_root, work_item_id, user_authorization, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.clear_amendment_witness(
        Path(repo_root), work_item_id, user_authorization=_g5e_clear_auth(repo_root, work_item_id, user_authorization)))


def g5e_clear_amendment_resolution(repo_root, work_item_id, user_authorization, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.clear_amendment_resolution(
        Path(repo_root), work_item_id, user_authorization=_g5e_clear_auth(repo_root, work_item_id, user_authorization)))


def g5e_claim_checkpoint(repo_root, work_item_id, checkpoint_id, now, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.claim_checkpoint(
        Path(repo_root), work_item_id, checkpoint_id, now=now))


def g5e_adopt_claim(repo_root, work_item_id, checkpoint_id, now, state_rel_path=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.adopt_claim(
        Path(repo_root), work_item_id, checkpoint_id, now=now, state_rel_path=state_rel_path))


def g5e_release_checkpoint_start(repo_root, work_item_id, checkpoint_id, now, confirmed_claim_ref=None,
                                 setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.release_checkpoint_start(
        Path(repo_root), work_item_id, checkpoint_id, now=now, confirmed_claim_ref=confirmed_claim_ref))


def g5e_release_checkpoint_start_confirmed(repo_root, work_item_id, checkpoint_id, user_confirmation, now,
                                           setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws.release_checkpoint_start_confirmed(
        Path(repo_root), work_item_id, checkpoint_id, user_confirmation=user_confirmation, now=now))


def g5e_take_over_claim(repo_root, work_item_id, checkpoint_id, now, user_authorization=None, evidence=None,
                        guard_release_authorization=None, evidence_set=None, evidence_del=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)

    def call():
        live = _g5e_evidence(repo_root, work_item_id, evidence, evidence_set, evidence_del)
        return ws.take_over_claim(
            Path(repo_root), work_item_id, checkpoint_id, now=now,
            user_authorization=_g5e_literal(user_authorization, work_item_id, checkpoint_id, live),
            evidence=live,
            guard_release_authorization=_g5e_literal(guard_release_authorization, work_item_id,
                                                     checkpoint_id, live))
    return _g5e_frame(repo_root, call)


def g5e_take_over_claim_window(repo_root, work_item_id, checkpoint_id, now, evidence, observed_oid, guard,
                               evidence_set=None, evidence_del=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: ws._take_over_claim_window(
        Path(repo_root), work_item_id, checkpoint_id, now=now,
        evidence=_g5e_evidence(repo_root, work_item_id, evidence, evidence_set, evidence_del),
        observed_oid=_subst(observed_oid, repo_root), guard=_subst(guard, repo_root)))


def g5e_recover_abandoned_destructive_guard(repo_root, work_item_id, checkpoint_id, now, user_authorization=None,
                                            evidence=None, evidence_set=None, evidence_del=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)

    def call():
        live = _g5e_evidence(repo_root, work_item_id, evidence, evidence_set, evidence_del)
        return ws.recover_abandoned_destructive_guard(
            Path(repo_root), work_item_id, checkpoint_id, now=now,
            user_authorization=_g5e_literal(user_authorization, work_item_id, checkpoint_id, live),
            evidence=live)
    return _g5e_frame(repo_root, call)


def g5e_resolve_checkpoint_ownership(repo_root, work_item, work_item_id, selected_id, now, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    return _g5e_frame(repo_root, lambda: list(ws.resolve_checkpoint_ownership(
        Path(repo_root), _subst(work_item, repo_root), work_item_id, selected_id, now=now)))
