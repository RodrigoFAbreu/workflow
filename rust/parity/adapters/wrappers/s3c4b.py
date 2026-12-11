"""Parity wrappers: slice 3c-4b: the acceptance, finding, reopen and gate-policy adoption helpers.

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state
import json
import contextlib
import io
import copy


# --- slice 3c-4b: the acceptance, finding, reopen and gate-policy adoption helpers -------------
_GP_SEAM_NAMES = ("reopen_candidate", "position_of")


def _ps6_exception(key, name, text):
    """The exception of a canned `{"raise": [class, text]}`: `str(exc)` is `text` (an
    `EvidenceRefusedError` takes its `code` from the text before the first ': ')."""
    # The modules of the Rust shim's class table (`errors::is_workflow_class`): workflow_state's own
    # namespace and the classes of workflow_fingerprint, workflow_gate_policy and workflow_forge.
    cls = None
    for module in (workflow_state, workflow_state.gate_policy, workflow_state.fingerprint,
                   workflow_state.gate_policy.forge):
        cls = getattr(module, name, None)
        if cls is not None:
            break
    if not (isinstance(cls, type) and issubclass(cls, BaseException)):
        return ValueError("seam %s: %s is not a workflow exception class" % (key, name))
    exc = cls.__new__(cls)
    Exception.__init__(exc, text)
    if name == "EvidenceRefusedError":
        exc.code = text.split(": ", 1)[0]
    return exc


def _ps6_answer(seam, key, args):
    """The canned answer of `key`. A spec is `{"ret": v}` (a missing `ret` is `None`),
    `{"raise": [class, text]}` or `{"ret_by_arg": {...}}`, with an optional `expect` pinning the
    positional arguments (without `repo_root`; a non-list `expect` never matches) and `ret_by_arg`
    mapping the compact sorted JSON of the arguments to the answer. A malformed spec is
    `ValueError: seam <key>: malformed spec`."""
    spec = (seam or {}).get(key)
    if spec is None:
        raise NotImplementedError("%s is not canned by this case" % key)
    if not isinstance(spec, dict):
        raise ValueError("seam %s: malformed spec" % key)
    if "raise" in spec and not (isinstance(spec["raise"], list) and len(spec["raise"]) == 2
                                and all(isinstance(x, str) for x in spec["raise"])):
        raise ValueError("seam %s: malformed spec" % key)
    if "ret_by_arg" in spec and not isinstance(spec["ret_by_arg"], dict):
        raise ValueError("seam %s: malformed spec" % key)
    if "expect" in spec:
        expect = spec["expect"]
        if not isinstance(expect, list) or json.loads(json.dumps(args)) != expect:
            raise NotImplementedError("%s: unexpected arguments" % key)
    if "ret_by_arg" in spec:
        text = json.dumps(args, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
        if text not in spec["ret_by_arg"]:
            raise NotImplementedError("%s: no answer for the arguments" % key)
        return copy.deepcopy(spec["ret_by_arg"][text])
    if "raise" in spec:
        raise _ps6_exception(key, *spec["raise"])
    return copy.deepcopy(spec.get("ret"))


#: The default of the `seam` argument: a case without one runs the real (native since GP-3)
#: `reopen_candidate` and `position_of`; an explicit `seam`, `null` included, is canned.
_PS6_NATIVE = object()


@contextlib.contextmanager
def _ps6_seam(seam):
    """Patches `workflow_gate_policy.reopen_candidate` and `position_of` with the case's canned
    answers (they test the reopen logic in isolation); with no `seam` argument nothing is patched
    and both run for real (native in the port since GP-3). Everything else (GP-1, GP-2) always
    runs for real on both sides."""
    if seam is _PS6_NATIVE:
        yield
        return
    gp = workflow_state.gate_policy
    saved = {n: getattr(gp, n) for n in _GP_SEAM_NAMES}

    def rooted(name):
        return lambda repo_root, *a, **kw: _ps6_answer(
            seam, name, list(a) + ([kw["identity_at_head"]] if "identity_at_head" in kw else []))

    for n in _GP_SEAM_NAMES:
        setattr(gp, n, rooted(n))
    try:
        yield
    finally:
        for n, v in saved.items():
            setattr(gp, n, v)


def ps6__acceptance_reachability_blocker(repo_root, work_item_id, work_item):
    return workflow_state._acceptance_reachability_blocker(Path(repo_root), work_item_id, work_item)


def ps6_assert_finding_dispositions_recorded(repo_root, state, work_item_id):
    return workflow_state.assert_finding_dispositions_recorded(Path(repo_root), state, work_item_id)


def ps6__finding_dispositions_cli(repo_root, work_item_id):
    buffer = io.StringIO()
    with contextlib.redirect_stdout(buffer):
        code = workflow_state._finding_dispositions_cli(Path(repo_root), work_item_id)
    return [code, buffer.getvalue()]


def ps6_build_acceptance_satisfaction(evaluation, now, workflow_release):
    import workflow_protocol
    saved = workflow_protocol.WORKFLOW_RELEASE
    workflow_protocol.WORKFLOW_RELEASE = workflow_release
    try:
        return workflow_state.build_acceptance_satisfaction(evaluation, now=now)
    finally:
        workflow_protocol.WORKFLOW_RELEASE = saved


def ps6_gate_policy_adoption_lowering(adoption_before, floor_before, policy):
    return workflow_state.gate_policy_adoption_lowering(adoption_before, floor_before, policy)


def ps6_assert_gate_policy_fields_unchanged_or_tightened(repo_root, commit):
    return workflow_state.assert_gate_policy_fields_unchanged_or_tightened(Path(repo_root), commit)


def ps6_record_gate_policy_adoption(state, policy, confirmation, now, lowered):
    return workflow_state.record_gate_policy_adoption(
        state, policy=policy, confirmation=confirmation, now=now, lowered=lowered)


def ps6_reopen_work_item(state, work_item_id, cause, fact, now, repo_root, seam=_PS6_NATIVE):
    with _ps6_seam(seam):
        return workflow_state.reopen_work_item(
            state, work_item_id, cause=cause, fact=fact, now=now, repo_root=Path(repo_root))


def ps6_reopen_for_stored_fact(repo_root, state, work_item_id, now, seam=_PS6_NATIVE):
    with _ps6_seam(seam):
        result = workflow_state.reopen_for_stored_fact(Path(repo_root), state, work_item_id, now=now)
    return list(result)


def _ps6_order(value):
    """The key order of every dict of `value`: a dict as `[[key, order(item)], ...]`."""
    if isinstance(value, dict):
        return [[k, _ps6_order(v)] for k, v in value.items()]
    if isinstance(value, list):
        return [_ps6_order(v) for v in value]
    return value


def ps6_key_order_of_record_gate_policy_adoption(state, policy, confirmation, now, lowered):
    return _ps6_order(ps6_record_gate_policy_adoption(state, policy, confirmation, now, lowered))


def ps6_key_order_of_reopen_work_item(state, work_item_id, cause, fact, now, repo_root, seam=_PS6_NATIVE):
    return _ps6_order(ps6_reopen_work_item(state, work_item_id, cause, fact, now, repo_root, seam))
