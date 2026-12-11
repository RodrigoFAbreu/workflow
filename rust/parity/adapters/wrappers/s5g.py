"""Parity wrappers: step 5g, part 1: the verifier closure and the completion obligations; workflow_state step 5g, part 2; workflow_state step 5g, part 3.

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
import workflow_fingerprint as fp
import os
import json
import contextlib
import io
from wrappers._common import (
    _G5g2Tokens,
    _counter_uuid,
    _g5c_in_fixed_tmp,
    _g5e_locked,
    _g5f_forge,
    _g5f_frame,
    _g5f_state_path,
    _seam_call,
    _setup,
)


# --- step 5g, part 1: the verifier closure and the completion obligations -------
# The closure's parse prints its SyntaxWarnings through the default showwarning (stderr, the
# source line read from disk by linecache); no wrapper filters warnings.


def _g5g_verdict(verdict):
    return {k: list(v) if isinstance(v, tuple) else v for k, v in verdict._asdict().items()}


def _g5g_verdicts(verdicts):
    return [[oid, _g5g_verdict(v)] for oid, v in verdicts.items()]


def _g5g_tmp(repo_root, setup, call):
    """`_g5c_in_fixed_tmp` after the setup steps; an exception with a `code` attribute is answered
    as the result `{raised, code}`; with `PARITY_KEY_ORDER` the result is its
    `json.dumps(indent=2)` text."""
    _setup(repo_root, setup)

    def ordered():
        try:
            out = call()
        except Exception as exc:  # noqa: BLE001
            code = getattr(exc, "code", None)
            if code is None:
                raise
            out = {"raised": "%s: %s" % (type(exc).__name__, exc), "code": code}
        return json.dumps(out, indent=2) if os.environ.get("PARITY_KEY_ORDER") else out
    return _g5c_in_fixed_tmp(ordered)


def g5g_static_import_closure(repo_root, commit, entry_path, source_root, setup=None):
    return _g5f_frame(repo_root, lambda: ws._static_import_closure(
        Path(repo_root), commit, entry_path, source_root), setup)


def g5g_resolve_one_obligation(repo_root, work_item, obligation_id, commit, setup=None):
    return _g5g_tmp(repo_root, setup, lambda: _g5g_verdict(ws._resolve_one_obligation(
        Path(repo_root), work_item, obligation_id, commit)))


def g5g_resolve_completion_obligations(repo_root, work_item, expected_commit=None, setup=None):
    return _g5g_tmp(repo_root, setup, lambda: _g5g_verdicts(ws.resolve_completion_obligations(
        Path(repo_root), work_item, expected_commit=expected_commit)))


def g5g_completion_obligations_satisfied(repo_root, work_item, setup=None):
    return _g5g_tmp(repo_root, setup, lambda: list(ws.completion_obligations_satisfied(
        Path(repo_root), work_item)))


def g5g_work_item_completion_status(repo_root, work_item, setup=None):
    return _g5g_tmp(repo_root, setup, lambda: list(ws.work_item_completion_status(
        Path(repo_root), work_item)))


def g5g_complete_work_item(state, work_item_id, now, repo_root=".", setup=None):
    return _g5g_tmp(repo_root, setup, lambda: ws.complete_work_item(
        state, work_item_id, now, repo_root=Path(repo_root)))


# --- workflow_state step 5g, part 2 ------------------------------------------------------------
# The plan-approval commit verification and journal, the routing, the amendment request, the
# resumption and the gate-policy adoption (`git5g2-*` cases), answered as `_g5f_frame` frames.
# The journal's owner token is `secrets.token_hex(16)` drawn from a counter (the shim's
# `SequenceIds`: `000...01`, `000...02`, ...). `locked` (default true) holds the lifecycle lock
# around `request_plan_amendment`, as its one caller does.


def g5g2_verify_plan_approval_commit(repo_root, journal, commit, state_path=None, setup=None):
    return _g5f_frame(repo_root, lambda: ws.verify_plan_approval_commit(
        Path(repo_root), journal, commit, **_g5f_state_path(state_path)), setup)


def g5g2_open_plan_approval_journal(repo_root, kwargs, setup=None):
    def call():
        kw = dict(kwargs)
        for key in ("applicable_paths", "removal_paths"):
            if key in kw:
                kw[key] = tuple(kw[key])
        if "path" in kw:
            kw["path"] = Path(kw["path"])
        saved = ws.secrets
        ws.secrets = _G5g2Tokens()
        try:
            return ws.open_plan_approval_journal(Path(repo_root), **kw)
        finally:
            ws.secrets = saved
    return _g5f_frame(repo_root, call, setup)


def g5g2_route_work_item(state, config, kwargs, repo_root=None, setup=None):
    extra = {} if repo_root is None else {"repo_root": Path(repo_root)}
    return _g5f_frame(repo_root or ".", lambda: ws.route_work_item(state, config, **kwargs, **extra),
                      setup)


def g5g2_request_plan_amendment(repo_root, state, work_item_id, reason, now, locked=True, setup=None):
    return _g5f_frame(repo_root, lambda: _g5e_locked(
        repo_root, work_item_id, locked, lambda: ws.request_plan_amendment(
            state, work_item_id, reason, repo_root=Path(repo_root), now=now)), setup)


def _g5g2_witness(repo_root, work_item_id):
    path = ws.amendment_witness_path(Path(repo_root), work_item_id)
    return {"witness": path.read_text() if path.exists() else None}


def g5g2_request_plan_amendment_transaction(repo_root, work_item_id, reason, now, setup=None):
    return _g5f_frame(repo_root, lambda: ws.request_plan_amendment_transaction(
        Path(repo_root), work_item_id, reason, now=now), setup,
        extra=lambda: _g5g2_witness(repo_root, work_item_id))


def g5g2_resume_implementation(repo_root, work_item_id, now, user_confirmation, setup=None):
    return _g5f_frame(repo_root, lambda: ws.resume_implementation(
        Path(repo_root), work_item_id, now, user_confirmation), setup)


def g5g2_adopt_gate_policy(repo_root, confirmation, now, setup=None):
    return _g5f_frame(repo_root, lambda: ws.adopt_gate_policy(
        Path(repo_root), confirmation=confirmation, now=now), setup, observe=True)


# --- workflow_state step 5g, part 3 ----------------------------------------------------------
# The acceptance gate report and act, the manual verdict ingest and the two acceptance commands
# (`git5g3-*` cases), answered as `_g5f_frame` frames. The acceptance act takes `_g5f_forge`'s
# canned `run` and `resolve` (both required: no case reaches a real `gh`) and adds the recorded
# `runs`. The ingest's content ids are canned by `seam` (`plan_id`, `impl_id`, as `_ps3_seam`
# cans them) when the case gives one, else computed; the baseline's `uuid4().hex` is a counter.
# The commands answer `{"code", "stdout"}` with `_utc_now_stamp` fixed at 2026-03-04T05:06:07Z.
# Every constant stays inside the functions (append-only section).

def g5g3_acceptance_gate_report(repo_root, state, work_item_id, setup=None):
    return _g5f_frame(repo_root, lambda: ws.acceptance_gate_report(Path(repo_root), state, work_item_id), setup)


def g5g3_apply_acceptance_satisfaction(state, work_item_id, now, repo_root=".", setup=None):
    return _g5f_frame(repo_root, lambda: ws.apply_acceptance_satisfaction(
        state, work_item_id, now, repo_root=Path(repo_root)), setup)


def g5g3_satisfy_acceptance_gate(repo_root, work_item_id, now, run_ref=None, run=None, resolve=None, setup=None):
    kwargs, extra = _g5f_forge(run, resolve)
    return _g5f_frame(repo_root, lambda: ws.satisfy_acceptance_gate(
        Path(repo_root), work_item_id, now=now, run_ref=run_ref, **kwargs), setup, extra=extra)


def g5g3_ingest_manual_review_verdict(repo_root, work_item_id, stage, verdict_text, now, two_stage_only=False,
                                      run_ref=None, seam=None, setup=None, direct=False):
    """`direct`: call `_ingest_two_stage_manual_verdict` itself, with the parsed verdict."""
    def call():
        _counter_uuid()
        saved = (fp.compute_review_content_id_plan_stage_for_work_item, ws.approval_review_content_id)
        if seam is not None:
            fp.compute_review_content_id_plan_stage_for_work_item = (
                lambda repo_root, work_item_id, **kw: (_seam_call(seam, "plan_id"), {}))
            ws.approval_review_content_id = lambda *a, **kw: _seam_call(seam, "impl_id")
        try:
            if direct:
                return ws._ingest_two_stage_manual_verdict(
                    Path(repo_root), work_item_id, stage=stage, verdict_text=verdict_text,
                    parsed=ws.parse_manual_verdict(verdict_text), now=now, two_stage_only=two_stage_only,
                    run_ref=run_ref)
            return ws.ingest_manual_review_verdict(
                Path(repo_root), work_item_id, stage=stage, verdict_text=verdict_text, now=now,
                two_stage_only=two_stage_only, run_ref=run_ref)
        finally:
            fp.compute_review_content_id_plan_stage_for_work_item, ws.approval_review_content_id = saved
    return _g5f_frame(repo_root, call, setup)


def g5g3_ingest_two_stage_manual_verdict(repo_root, work_item_id, stage, verdict_text, now, two_stage_only=False,
                                         run_ref=None, seam=None, setup=None):
    return g5g3_ingest_manual_review_verdict(repo_root, work_item_id, stage, verdict_text, now,
                                             two_stage_only=two_stage_only, run_ref=run_ref, seam=seam,
                                             setup=setup, direct=True)


def _g5g3_command(call):
    import contextlib
    import io

    buffer = io.StringIO()
    saved = ws._utc_now_stamp
    ws._utc_now_stamp = lambda: "2026-03-04T05:06:07Z"
    try:
        with contextlib.redirect_stdout(buffer):
            code = call()
    finally:
        ws._utc_now_stamp = saved
    return {"code": code, "stdout": buffer.getvalue()}


def g5g3_acceptance_gate_cli(work_item_id, setup=None):
    return _g5f_frame(".", lambda: _g5g3_command(lambda: ws._acceptance_gate_cli(work_item_id)), setup)


def g5g3_satisfy_acceptance_cli(work_item_id, now=None, run=None, resolve=None, setup=None):
    kwargs, extra = _g5f_forge(run, resolve)
    seams = {} if now is None else {"now": lambda: now}
    return _g5f_frame(".", lambda: _g5g3_command(
        lambda: ws._satisfy_acceptance_cli(work_item_id, **seams, **kwargs)), setup, extra=extra)
