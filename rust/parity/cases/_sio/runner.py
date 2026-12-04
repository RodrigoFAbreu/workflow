"""Python side of the slice 3d `cli` cases (file IO of `workflow_state.py`:
locks, atomic publication, journals, guards, claims).

Usage: runner.py SCRIPTS_DIR      stdin: {"op": "stateio.script", "args": [repo_root, actions]}

The Rust side of the same case is `workflow-core-parity-shim` fed the same
stdin. Both print one `#json` frame (compact, sorted keys), like
`adapters/py_call.py`. This file lives next to the cases (not in `adapters/`)
because the slice only adds cases.

`actions` run in ONE process and return the list of their results (JSON
values); an action that raises contributes `{"error": "Class: message"}` and
the script goes on. Process state (lock registry, held primitives, holder
locks) therefore carries from one action to the next, as inside one Workflow
command.

Determinism seams (D-005), patched here and done the same way in the Rust shim:
`secrets.token_hex(16)` returns the counter 1, 2, ... as 32 hex digits
(`SequenceIds`), and `tempfile` names are the counter 00000001, 00000002, ...
(`FixedRootTemp`). Each action only converts its arguments and calls the real
function."""
import copy
import itertools
import json
import os
import sys
import tempfile
import types
from pathlib import Path

sys.path.insert(0, sys.argv[1])
import workflow_state as ws  # noqa: E402

_ids = itertools.count(1)
_names = itertools.count(1)


def _token_hex(nbytes):
    assert nbytes == 16, nbytes
    return "%032x" % next(_ids)


def _candidate_names():
    return ("%08d" % next(_names) for _ in itertools.count())


ws.secrets = types.SimpleNamespace(token_hex=_token_hex)
tempfile._get_candidate_names = _candidate_names


def _held():
    return [list(t) for t in ws.held_primitives()]


def _kw(a, *names):
    out = {}
    for n in names:
        if a.get(n) is not None:
            out[n] = Path(a[n])
    return out


def _mutator(spec):
    kind = spec["mutate"]

    def mutator(state):
        if kind == "set":
            new = copy.deepcopy(state)
            new.update(spec["value"])
            return new
        if kind == "inplace":
            state.update(spec["value"])
            return state
        if kind == "replace":
            return copy.deepcopy(spec["value"])
        if kind == "raise":
            raise ws.CorruptJsonError("mutator refused")
        raise AssertionError(kind)

    return mutator


def _a_state_lock(root, a, results):
    kw = _kw(a, "lock_path")
    with ws.state_lock(root, **kw):
        out = {"held": _held()}
        full = root / (a.get("lock_path") or ".ai-review/runtime/WORKFLOW_STATE.lock")
        out["mode"] = oct(os.stat(full).st_mode & 0o777)
        if a.get("nested"):
            try:
                with ws.state_lock(root, **kw):
                    pass
            except Exception as exc:
                out["nested"] = "%s: %s" % (type(exc).__name__, exc)
    out["after"] = _held()
    return out


def _a_publish_state_file(root, a, results):
    ws._publish_state_file(Path(a["path"]), a["state"])


def _a_state_transaction(root, a, results):
    spec = a["spec"]
    hooks = {}
    if spec.get("before_publish") == "raise":
        def before_publish(new_state):
            raise ws.CorruptJsonError("before_publish refused")
        hooks["before_publish"] = before_publish
    if spec.get("on_failure"):
        def on_failure():
            Path(root / "on_failure.marker").write_text("ran")
            if spec["on_failure"] == "raise":
                raise ws.CorruptJsonError("on_failure failed")
        hooks["on_failure"] = on_failure
    return ws.state_transaction(root, _mutator(spec), **_kw(a, "path"), **hooks)


def _a_guard_probe(root, a, results):
    unavailable = getattr(ws, a["unavailable"]) if a.get("unavailable") else None
    return ws._guard_held_by_another_process(Path(a["guard_file"]), a["lease_id"], unavailable)


def _a_acquire(root, a, results):
    return ws.acquire_plan_approval_guard(
        root, holder_owner_token=a["holder_owner_token"], step=a["step"], now=a["now"],
        **{k: a[k] for k in ("role", "authorized_lease_id") if k in a},
        **_kw(a, "guard_path", "journal_path"))


def _lease(a, results):
    lease = a["lease"]
    return results[lease] if isinstance(lease, int) else lease


def _a_release(root, a, results):
    return ws.release_plan_approval_guard(root, _lease(a, results), **_kw(a, "path"))


def _a_publish_guard(root, a, results):
    path = Path(a["path"]) if a.get("path") else ws.PLAN_APPROVAL_GUARD_PATH
    return ws._publish_plan_approval_guard(root, a["body"], path)


def _a_advance_progress(root, a, results):
    return ws._advance_plan_approval_owner_progress(root, a["owner_token"], a["step"], a["now"])


def _a_guarded(root, a, results):
    with ws.plan_approval_guarded_mutation(
            root, owner_token=a["owner_token"], step=a["step"], now=a["now"],
            **_kw(a, "journal_path", "guard_path")) as lease:
        if a.get("fail"):
            raise ws.CorruptJsonError("body failed")
    return lease


def _a_replace_journal(root, a, results):
    return ws._replace_plan_approval_journal(root, a["journal"], **_kw(a, "path"))


def _a_identity_lock(root, a, results):
    with ws.identity_document_lock(root, **_kw(a, "lock_path")):
        out = {"held": _held()}
    out["after"] = _held()
    return out


def _a_publish_identity(root, a, results):
    return ws._publish_worktree_identity(Path(a["path"]), a["document"])


def _a_identity_observation(root, a, results):
    return ws.local_identity_observation(root, **_kw(a, "path"))


def _a_read_claim_bytes(root, a, results):
    raw = ws._read_claim_bytes(Path(a["path"]))
    if raw is None:
        return None
    return {"len": len(raw), "text": raw.decode("utf-8", "replace")}


def _a_describe_unreadable(root, a, results):
    return ws.describe_unreadable_record(Path(a["path"]))


def _a_guard_observation(root, a, results):
    return ws._guard_observation_id(Path(a["path"]))


def _a_stage_claim(root, a, results):
    tmp = ws._stage_claim_payload(Path(a["path"]), a["record"], allow_unreadable_target=bool(a.get("allow")))
    text = tmp.read_text()
    tmp.unlink()
    return text


def _a_claim_replacing(root, a, results):
    return ws._publish_claim_replacing(Path(a["path"]), a["record"], allow_unreadable_target=bool(a.get("allow")))


def _a_claim_exclusive(root, a, results):
    return ws._publish_claim_exclusive(Path(a["path"]), a["record"], lock_lease_id=a.get("lock_lease_id"))


def _a_stage_gap(root, a, results):
    tmp = ws._stage_identity_gap_authorization_payload(Path(a["path"]), a["record"])
    text = tmp.read_text()
    tmp.unlink()
    return text


def _a_gap_exclusive(root, a, results):
    return ws._publish_identity_gap_authorization_exclusive(Path(a["path"]), a["record"])


def _a_gap_read(root, a, results):
    return ws._read_identity_gap_authorization(Path(a["path"]))


def _a_remove_worktree(root, a, results):
    return ws._remove_pinned_worktree(root, Path(a["scratch"]))


def _a_write_feedback(root, a, results):
    return ws._write_review_feedback_atomically(Path(a["path"]), a["text"])


def _a_gate_evidence(root, a, results):
    def writer(state):
        if a.get("fail"):
            raise ws.CorruptJsonError("writer refused")
        return copy.deepcopy(a["new_state"]), dict(a["result"])
    return ws._record_gate_evidence(root, writer)


def _a_held(root, a, results):
    return _held()


def _a_write_file(root, a, results):
    p = Path(a["path"])
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(a["text"])


def _a_symlink(root, a, results):
    Path(a["path"]).parent.mkdir(parents=True, exist_ok=True)
    os.symlink(a["target"], a["path"])


def _a_mode(root, a, results):
    return oct(os.stat(a["path"]).st_mode & 0o777)


_ACTIONS = {name[3:]: fn for name, fn in globals().items() if name.startswith("_a_")}


def script(repo_root, actions):
    root = Path(repo_root)
    results = []
    for a in actions:
        try:
            results.append(_ACTIONS[a["do"]](root, a, results))
        except Exception as exc:
            results.append({"error": "%s: %s" % (type(exc).__name__, exc)})
    return results


def main():
    request = json.loads(sys.stdin.read())
    assert request["op"] == "stateio.script", request["op"]
    result = script(*request["args"])
    text = json.dumps(result, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    sys.stdout.buffer.write(b"#json\n" + text.encode("utf-8"))
    sys.stdout.buffer.flush()


if __name__ == "__main__":
    main()
