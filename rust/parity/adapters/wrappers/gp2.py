"""Parity wrappers: workflow_gate_policy, the git-history half (port slice GP-2).

Registered by `adapters/parity_wrappers.py`; see `wrappers/__init__.py`."""
from pathlib import Path
import workflow_gate_policy as gate_policy
from wrappers._common import _b, _gp2_setup


# --- workflow_gate_policy, the git-history half (port slice GP-2) -----------------------------
# Every wrapper runs `setup` in the case's cwd first (`write` with `text` or `b64`, `symlink` with
# `to`, `mkdir`, `remove`, `git` argv), then the call. With `twice` the call is made twice in this
# one process and both outcomes come back as `[{"result" | "raised"}, ...]`: the second call reads
# the module caches the first one filled. Bytes travel as Latin-1 strings.


def _gp2_outcome(call, twice, between=None):
    """`call()`, or with `twice` both outcomes of two calls with the `between` steps run after the
    first (removing a git object there shows what the second call reads from the caches)."""
    if not twice:
        return call()
    out = []
    for n in range(2):
        if n:
            _gp2_setup(between)
        try:
            out.append({"result": call()})
        except Exception as exc:  # noqa: BLE001
            out.append({"raised": "%s: %s" % (type(exc).__name__, exc)})
    return out


def _gp2_blobs(repo_root):
    key = str(Path(repo_root))
    return {sha: body.decode("latin-1") for (root, sha), body in sorted(gate_policy._BLOB_CACHE.items())
            if root == key}


def gp2_git(repo_root, args, input=None, check=True, setup=None):
    _gp2_setup(setup)
    extra = {} if input is None else {"input": _b(input)}
    done = gate_policy._git(Path(repo_root), *args, check=check, **extra)
    return {"returncode": done.returncode, "stdout": done.stdout.decode("latin-1"),
            "stderr": done.stderr.decode("latin-1")}


def gp2_git_text(repo_root, args, setup=None):
    _gp2_setup(setup)
    return gate_policy._git_text(Path(repo_root), *args)


def gp2_head_commit(repo_root, setup=None, **rev):
    _gp2_setup(setup)
    return gate_policy.head_commit(Path(repo_root), **rev)


def gp2_blob_shas(repo_root, commits, path, setup=None):
    _gp2_setup(setup)
    return gate_policy._blob_shas(Path(repo_root), commits, Path(path))


def gp2_prefetch_blobs(repo_root, shas, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: [gate_policy._prefetch_blobs(Path(repo_root), shas), _gp2_blobs(repo_root)][1],
                        twice)


def gp2_blob(repo_root, sha, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: gate_policy._blob(Path(repo_root), sha).decode("latin-1"), twice, between)


def gp2_load_gp(repo_root, shas, chunk=None, setup=None):
    _gp2_setup(setup)
    extra = {} if chunk is None else {"chunk": chunk}
    gate_policy._load_gp(Path(repo_root), shas, **extra)
    key = str(Path(repo_root))
    return {"gp": {sha: list(v) for (root, sha), v in sorted(gate_policy._GP_CACHE.items()) if root == key},
            "blobs": sorted(_gp2_blobs(repo_root))}


def gp2_gp_fields(repo_root, blob_sha, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: list(gate_policy._gp_fields(Path(repo_root), blob_sha)), twice, between)


def gp2_history(repo_root, head=None, setup=None):
    _gp2_setup(setup)
    history = gate_policy._history(Path(repo_root), head)
    if history is None:
        return None
    return {"head": history.head, "commits": history.commits, "parents": history.parents,
            "state_blobs": history._state_blobs, "policy_blobs": history._policy_blobs,
            "blobs": sorted(_gp2_blobs(repo_root))}


def gp2_history_call(repo_root, call, args=(), head=None, twice=False, setup=None, between=None):
    """`call` on the history of `head`: a `_History` method or a module function taking it."""
    _gp2_setup(setup)
    root = Path(repo_root)
    history = gate_policy._history(root, head)

    def run():
        if call in ("gp", "first_parent_gp"):
            return list(getattr(history, call)(*args))
        if call in ("other_parents", "policy_blob"):
            return getattr(history, call)(*args)
        if call == "_adoption_digests_held":
            return sorted(gate_policy._adoption_digests_held(history, *args))
        if call in ("_introduces_adoption", "_check_adoption_change", "_merge_bases",
                    "_check_floor_change", "_range_for_floor"):
            return getattr(gate_policy, call)(history, *args)
        if call == "_committed_gp":
            return list(gate_policy._committed_gp(history))
        if call == "observed_file_versions":
            return gate_policy.observed_file_versions(root, history, include_working=args[0])
        if call == "_virtual_floor":
            floor, observed = gate_policy._virtual_floor(root, args[0], history, args[1],
                                                         include_working=args[2])
            return [floor, observed]
        raise ValueError("unknown call %r" % (call,))

    return _gp2_outcome(run, twice, between)


def gp2_commit_trailer(repo_root, commit, key, setup=None):
    _gp2_setup(setup)
    return gate_policy._commit_trailer(Path(repo_root), commit, key)


def gp2_adoption_merge_cause(repo_root, head=None, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: gate_policy.adoption_merge_cause(Path(repo_root), head), twice, between)


def gp2_verify_gate_policy_provenance(repo_root, head=None, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: gate_policy.verify_gate_policy_provenance(Path(repo_root), head), twice, between)


def gp2_assert_gate_policy_fields_unchanged_or_tightened(repo_root, commit, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(
        lambda: gate_policy.assert_gate_policy_fields_unchanged_or_tightened(Path(repo_root), commit), twice, between)


def gp2_gate_lowering_event(repo_root, state=None, head=None, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: gate_policy.gate_lowering_event(Path(repo_root), state, head), twice, between)


def gp2_read_policy_file(repo_root, setup=None):
    _gp2_setup(setup)
    return gate_policy.read_policy_file(Path(repo_root))


def gp2_working_file_differs_from_head(repo_root, setup=None):
    _gp2_setup(setup)
    return gate_policy.working_file_differs_from_head(Path(repo_root))


def gp2_effective_policy(repo_root, state=None, ignore_file=False, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(
        lambda: gate_policy.effective_policy(Path(repo_root), state, ignore_file=ignore_file), twice, between)


def gp2_record_gate_policy_floor(repo_root, state, now, twice=False, setup=None, between=None):
    _gp2_setup(setup)

    def run():
        result = gate_policy.record_gate_policy_floor(Path(repo_root), state, now)
        return {"same": result is state, "state": result}

    return _gp2_outcome(run, twice, between)


def gp2_verify_check(repo_root, state=None, twice=False, setup=None, between=None):
    _gp2_setup(setup)
    return _gp2_outcome(lambda: list(gate_policy.verify_check(Path(repo_root), state)), twice, between)


def gp2_clear_caches(repo_root, setup=None):
    """The three cache sizes after an `effective_policy`, after `clear_caches()`, and after a
    second `effective_policy`."""
    _gp2_setup(setup)

    def sizes():
        return [len(gate_policy._BLOB_CACHE), len(gate_policy._GP_CACHE), len(gate_policy._HISTORY_CACHE)]

    first = gate_policy.effective_policy(Path(repo_root))
    filled = sizes()
    gate_policy.clear_caches()
    cleared = sizes()
    second = gate_policy.effective_policy(Path(repo_root))
    return {"filled": filled, "cleared": cleared, "again": sizes(), "same": first == second}
