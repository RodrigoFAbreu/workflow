"""Parity wrappers: workflow_state git and IO transitions (port step 5c).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_state as ws
import os
import subprocess
import hashlib
import shutil
from wrappers._common import (
    _claims_listing,
    _evidence,
    _g5c_fixed_temp,
    _g5c_in_fixed_tmp,
    _setup,
    _subst,
)


# --- workflow_state git and IO transitions (port step 5c) ---------------------
# Same conventions as 5b (`setup` steps, `{claims}`/`{top}`/`{token:ID}` expansion, `Path`
# arguments). The scratch directories and the temp files of the functions that make them come
# from a private root whose names are the counter 00000001, ... (D-005), and the root's own
# path is shown as `<TMP>` in an error text, so a case compares byte for byte.

import json  # noqa: E402

_G5C_VERIFY_MODES = ("true", "false", "second")


def _g5c_head_state(repo_root):
    """The index and `HEAD`, which the harness snapshot (no `.git`) leaves out."""
    def run(*args):
        return subprocess.run(["git", *args], cwd=repo_root, capture_output=True, text=True).stdout
    return {"index": run("ls-files", "-s"), "head": run("rev-parse", "HEAD").strip(),
            "message": run("log", "-1", "--format=%B")}


def g5c_discover_trailer_commits(repo_root, trailer_key, work_item_id, base_commit, head, error_class,
                                 verify=None, setup=None):
    """`verify`: None, `checkpoint`, `chain_tip`, or a spy (`true`, `false`, `second`: the second
    candidate only) that answers the arguments of every call too."""
    calls = []
    root = Path(repo_root)
    _setup(repo_root, setup)
    if verify is None:
        fn = None
    elif verify == "checkpoint":
        fn = lambda r, c, v, cands: ws._checkpoint_commit_claims_complete(r, c, v, work_item_id)  # noqa: E731
    elif verify == "chain_tip":
        fn = ws._bundle_generation_record_chain_tip
    else:
        def fn(r, commit, value, candidates):
            calls.append([commit, value, list(candidates)])
            return verify == "true" or (verify == "second" and commit == candidates[1])
    resolved = ws._discover_trailer_commits(
        root, trailer_key, work_item_id, base_commit, head,
        ambiguous_error_cls=getattr(ws, error_class), verify=fn)
    if verify in _G5C_VERIFY_MODES:
        return {"resolved": resolved, "calls": calls}
    return resolved


def g5c_discover_checkpoint_commits(repo_root, work_item_id, base_commit, head="HEAD"):
    return ws.discover_checkpoint_commits(Path(repo_root), work_item_id, base_commit, head)


def g5c_discover_approval_commits(repo_root, trailer_key, work_item_id, base_commit, head="HEAD"):
    return ws.discover_approval_commits(Path(repo_root), trailer_key, work_item_id, base_commit, head)


def g5c_discover_plan_approval_commit(repo_root, work_item_id, review_content_id, base_commit, head="HEAD"):
    return ws.discover_plan_approval_commit(Path(repo_root), work_item_id, review_content_id, base_commit, head)


def g5c_discover_technical_approval_commit(repo_root, work_item_id, review_content_id, base_commit, head="HEAD"):
    return ws.discover_technical_approval_commit(
        Path(repo_root), work_item_id, review_content_id, base_commit, head)


def g5c_discover_bundle_generation_record_commits(repo_root, work_item_id, base_commit, head="HEAD"):
    return ws.discover_bundle_generation_record_commits(Path(repo_root), work_item_id, base_commit, head)


def g5c_discover_functional_checklist_commits(repo_root, work_item_id, base_commit, head="HEAD"):
    return ws.discover_functional_checklist_commits(Path(repo_root), work_item_id, base_commit, head)


def g5c_verify_checkpoint_completions(repo_root, work_item, base_commit, head="HEAD"):
    return ws.verify_checkpoint_completions(work_item, Path(repo_root), base_commit, head)


def g5c_discover_state_writers(repo_root, commit):
    d = ws.discover_state_writers(Path(repo_root), commit)
    return {"surface_census": list(d.surface_census), "writers": list(d.writers),
            "publisher": d.publisher, "non_writers": list(d.non_writers)}


def g5c_discover_review_subject_declarations(repo_root, commit):
    return ws.discover_review_subject_declarations(Path(repo_root), commit)


def g5c_verify_wfo_state_serialization(repo_root, commit):
    return ws.verify_wfo_state_serialization(repo_root, commit)


def g5c_reconciliation_evidence_ids_at_commit(repo_root, commit, work_item_id):
    return [[k, v] for k, v in ws._reconciliation_evidence_ids_at_commit(Path(repo_root), commit, work_item_id).items()]


def g5c_committed_item_view(cwd, rev, work_item_id):
    return ws._committed_item_view(cwd, rev, work_item_id)


def g5c_validate_bundle_generation_record_commit(repo_root, commit, work_item_id):
    return ws.validate_bundle_generation_record_commit(Path(repo_root), commit, work_item_id)


def g5c_validate_legacy_retirement_commit(repo_root, commit, work_item_id):
    return ws.validate_legacy_retirement_commit(Path(repo_root), commit, work_item_id)


def g5c_validate_resume_implementation_commit(repo_root, commit, work_item_id):
    return ws.validate_resume_implementation_commit(Path(repo_root), commit, work_item_id)


def g5c_assert_generation_record_terminal_chain_continuity(repo_root, work_item_id, terminal_commit, last):
    return ws._assert_generation_record_terminal_chain_continuity(Path(repo_root), work_item_id, terminal_commit, last)


def g5c_commit_pending_applying_review_feedback_entry(repo_root, work_item_id, attribution=None, setup=None):
    _setup(repo_root, setup)
    sha = ws.commit_pending_applying_review_feedback_entry(
        Path(repo_root), work_item_id, attribution=tuple(attribution or ()))
    return {"result": sha, **_g5c_head_state(repo_root)}


def g5c_rollback_plan_approval_transaction(repo_root, owner_token, setup=None, state_path=None, path=None):
    _setup(repo_root, setup)
    kwargs = {}
    if state_path is not None:
        kwargs["state_path"] = Path(state_path)
    if path is not None:
        kwargs["path"] = Path(path)
    ws.rollback_plan_approval_transaction(Path(repo_root), owner_token=owner_token, **kwargs)
    runtime = os.path.join(repo_root, ".ai-review", "runtime")
    return {"runtime": sorted(os.listdir(runtime)) if os.path.isdir(runtime) else [],
            **_g5c_head_state(repo_root)}


def g5c_load_config(repo_root, config_path=None):
    if config_path is None:
        return ws.load_config(Path(repo_root))
    return ws.load_config(Path(repo_root), Path(config_path))


def g5c_scan_views(probe, work_item_id, setup=None):
    _setup(".", setup)
    return ws._scan_views(probe, work_item_id)


def g5c_reservation_liveness(repo_root, work_item_id, witness, probe, setup=None):
    _setup(repo_root, setup)
    return list(ws._reservation_liveness(Path(repo_root), work_item_id, _subst(witness, repo_root),
                                         _subst(probe, repo_root)))


def g5c_acceptance_cli_context(work_item_id, chdir=None):
    if chdir is not None:
        os.chdir(chdir)
    root, state = ws._acceptance_cli_context(work_item_id)
    return [os.path.relpath(str(root), os.path.realpath(os.getcwd())), state]


def g5c_verify_pinned_worktree_clean(scratch_dir, commit, setup=None):
    _setup(".", setup)
    return ws._verify_pinned_worktree_clean(Path(scratch_dir), commit)


def _g5c_listing(root):
    """Every file under `root` outside its `.git`, as `[relative path, sha256]`, and the HEAD."""
    out = []
    for dirpath, dirnames, filenames in os.walk(root):
        if dirpath == str(root):
            dirnames[:] = [d for d in dirnames if d != ".git"]
        for name in filenames:
            full = os.path.join(dirpath, name)
            with open(full, "rb") as handle:
                out.append([os.path.relpath(full, root), hashlib.sha256(handle.read()).hexdigest()])
    return sorted(out)


def g5c_materialize_pinned_worktree_at_commit(repo_root, commit, setup=None):
    _setup(repo_root, setup)

    def call():
        scratch = ws._materialize_pinned_worktree_at_commit(Path(repo_root), commit)
        try:
            head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=scratch, capture_output=True,
                                  text=True).stdout.strip()
            hooks = sorted(os.listdir(os.path.join(scratch, ".git", "hooks")))
            return {"scratch": str(scratch), "files": _g5c_listing(scratch), "head": head, "hooks": hooks}
        finally:
            shutil.rmtree(scratch, ignore_errors=True)

    return _g5c_in_fixed_tmp(call)


def g5c_execute_verifier_isolated(repo_root, commit, census, conformance_name, extra_env=None, setup=None):
    _setup(repo_root, setup)
    return _g5c_in_fixed_tmp(lambda: ws._execute_verifier_isolated(
        Path(repo_root), commit, census, conformance_name, extra_env=extra_env))


def g5c_replay_completion_obligation(repo_root, obligation_id, recorded, setup=None):
    _setup(repo_root, setup)
    return _g5c_in_fixed_tmp(lambda: ws.replay_completion_obligation(Path(repo_root), obligation_id, recorded))


def g5c_follow_import_name(repo_root, commit, source_root, dotted_name, pending, seen):
    pending = list(pending)
    ws._follow_import_name(Path(repo_root), commit, source_root, dotted_name, pending, set(seen))
    return pending


def _g5c_locked(lock, repo_root, body, extra=None):
    """Runs `lock` (a context manager) around the body a lock case names: reports the primitives
    held inside and after, and an error the body raises (`{"raise": text}`, a `RuntimeError`)
    leaves the lock released like any other exit."""
    inside, raised, held_inside = None, None, None
    try:
        with lock:
            inside = [list(h) for h in ws.held_primitives()]
            if extra is not None:
                held_inside = extra()
            if body and body.get("raise"):
                raise RuntimeError(body["raise"])
    except RuntimeError as exc:
        raised = str(exc)
    report = {"inside": inside, "after": [list(h) for h in ws.held_primitives()],
              "claims": _claims_listing(repo_root)}
    if raised is not None:
        report["raised"] = "RuntimeError: " + raised
    return report, held_inside


def g5c_guard_mutation_lock(repo_root, work_item_id, body=None, setup=None):
    _setup(repo_root, setup)
    report, _ = _g5c_locked(ws.guard_mutation_lock(Path(repo_root), work_item_id), repo_root, body)
    return report


def g5c_lifecycle_lock(repo_root, work_item_id, body=None, setup=None):
    _setup(repo_root, setup)
    report, held = _g5c_locked(ws.lifecycle_lock(Path(repo_root), work_item_id), repo_root, body,
                               extra=lambda: ws.lifecycle_lock_held(Path(repo_root), work_item_id))
    return {**report, "held_inside": held, "held_after": ws.lifecycle_lock_held(Path(repo_root), work_item_id)}


def g5c_identity_gap_lock(repo_root, body=None, setup=None):
    _setup(repo_root, setup)
    report, _ = _g5c_locked(ws.identity_gap_lock(Path(repo_root)), repo_root, body)
    common = os.path.join(repo_root, ".git", "ai-workflow")
    return {**report, "dir": sorted(os.listdir(common)) if os.path.isdir(common) else []}


def g5c_resolve_claim(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return ws.resolve_claim(Path(repo_root), work_item_id)


def g5c_observe_claim(repo_root, work_item_id, setup=None):
    _setup(repo_root, setup)
    return list(ws.observe_claim(Path(repo_root), work_item_id))


def _g5c_identity_probe(repo_root):
    path = os.path.join(repo_root, ws.WORKTREE_IDENTITY_PATH)
    text = None
    if os.path.isfile(path):
        with open(path, "rb") as handle:
            text = handle.read().decode("latin-1")
    runtime = os.path.dirname(path)
    return {"file": text, "runtime": sorted(os.listdir(runtime)) if os.path.isdir(runtime) else [],
            "held": [list(h) for h in ws.held_primitives()]}


def g5c_write_worktree_identity(repo_root, work_item_id, now, path=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    kwargs = {} if path is None else {"path": Path(path)}
    doc = ws.write_worktree_identity(Path(repo_root), work_item_id, now=now, **kwargs)
    return {"result": doc, **_g5c_identity_probe(repo_root)}


def g5c_repair_worktree_identity(repo_root, work_item_id, now, path=None, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    kwargs = {} if path is None else {"path": Path(path)}
    doc = ws.repair_worktree_identity(Path(repo_root), work_item_id, now=now, **kwargs)
    return {"result": doc, **_g5c_identity_probe(repo_root)}


def g5c_establish_or_repair_identity(repo_root, work_item_id, now, evidence, operation, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    ws._establish_or_repair_identity(Path(repo_root), work_item_id, now=now,
                                     evidence=_subst(evidence, repo_root), operation=operation)
    return _g5c_identity_probe(repo_root)


def _g5c_gap_evidence(repo_root, work_item_id, checkpoint_id, spec):
    """`spec` is the evidence itself, or `{"from_scan": true, "patch": {key: value-or-null-to-delete}}`:
    the `.evidence` of the real undecidable scan, patched."""
    if not (isinstance(spec, dict) and spec.get("from_scan")):
        return spec
    try:
        ws._scan_identity_reference(Path(repo_root), work_item_id, checkpoint_id)
    except ws.IdentityReferenceUndecidableError as exc:
        evidence = json.loads(json.dumps(exc.evidence))
    else:
        raise AssertionError("the identity reference is not undecidable here")
    for key, value in (spec.get("patch") or {}).items():
        if value is None:
            evidence.pop(key, None)
        else:
            evidence[key] = value
    return evidence


def _g5c_gap_literal(spec, work_item_id, checkpoint_id, evidence):
    if isinstance(spec, dict) and "derive" in spec:
        wid = spec["derive"] if isinstance(spec["derive"], str) else work_item_id
        return ws.identity_reference_gap_authorization_literal(wid, checkpoint_id, evidence)
    return spec


def _g5c_gap_listing(repo_root):
    directory = os.path.join(repo_root, ".git", ws.IDENTITY_GAP_AUTHORIZATIONS_RELDIR)
    out = {}
    if os.path.isdir(directory):
        for name in sorted(os.listdir(directory)):
            with open(os.path.join(directory, name), "rb") as handle:
                out[name] = handle.read().decode("latin-1")
    return out


def g5c_authorize_identity_reference_gap(repo_root, work_item_id, checkpoint_id, now, user_authorization,
                                         evidence, setup=None, repeat=False):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    ev = _g5c_gap_evidence(repo_root, work_item_id, checkpoint_id, evidence)
    literal = _g5c_gap_literal(user_authorization, work_item_id, checkpoint_id, ev)
    record = ws.authorize_identity_reference_gap(
        Path(repo_root), work_item_id, checkpoint_id, now=now, user_authorization=literal, evidence=ev)
    if repeat:
        record = [record, ws.authorize_identity_reference_gap(
            Path(repo_root), work_item_id, checkpoint_id, now=now + "-again", user_authorization=literal,
            evidence=ev)]
    return {"result": record, "files": _g5c_gap_listing(repo_root),
            "held": [list(h) for h in ws.held_primitives()]}


def g5c_mark_identity_reference_gap_consumed(repo_root, gap_oid, setup=None):
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    ws.mark_identity_reference_gap_consumed(Path(repo_root), gap_oid)
    return {"files": _g5c_gap_listing(repo_root), "held": [list(h) for h in ws.held_primitives()]}


def g5c_identity_reference_admits(repo_root, work_item_id, checkpoint_id=None, state_rel_path=None,
                                  pre_authorize=None, setup=None):
    """`pre_authorize` ({now}) first authorizes the gap the scan finds, through the function under
    test's sibling, so the authorized-gap route can be reached."""
    _g5c_fixed_temp()
    _setup(repo_root, setup)
    if pre_authorize is not None:
        ev = _g5c_gap_evidence(repo_root, work_item_id, checkpoint_id, {"from_scan": True})
        literal = _g5c_gap_literal({"derive": True}, work_item_id, checkpoint_id, ev)
        ws.authorize_identity_reference_gap(
            Path(repo_root), work_item_id, checkpoint_id, now=pre_authorize["now"],
            user_authorization=literal, evidence=ev)
    return _evidence(lambda: ws.identity_reference_admits(
        Path(repo_root), work_item_id, checkpoint_id, state_rel_path=state_rel_path))
