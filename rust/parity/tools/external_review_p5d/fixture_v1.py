"""The `"1"`/`"2.1"` implementation-review fixture of slice P5d (rows 30a to 35 with a technical gate
that can be reached), built at generation time as a parity `repo` spec on slice P5e's fixture
helpers (`rust/parity/tools/protocol_p5e/fixture.py`).

`ext_item(version, ...)` builds `workflow_protocol_test.implementation_item_at(repo, version)` for
`"1"`/`"2.1"` without the bundle generator script: `seed_bundle_item`'s plan-stage files (the
artifact declarations protect `IMPL`) as the base, the state at `SELF_REVIEWING_IMPLEMENTATION`
committed on its own, an `impl.txt` commit, `record_bundle_generation` (which moves a `"1"`/`"2.1"`
item to `AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW`) and its generation-record commit, then a minimal
bundle whose `bundle_id` the frozen Python computes (`MANIFEST.md` with no `worktree_root:` line,
so the generation check compares `generation_head` only). No verdict is written: the caller's
`mutate(root, state, ids)` writes it (`ids` holds `base`, `head`, `I`, `B`).

Every commit is dated as the harness's `build_repo` dates the commit at that index (P5e's `dated`),
so the SHAs the bundle and the state record are the ones every run of the case rebuilds. Returns
`(spec, state, ids)` as P5e's `item` does."""
import os
import pathlib
import shutil
import tempfile

import workflow_gate_policy as gp
import workflow_state as ws
import workflow_test_harness as h
import parity as harness
import fixture as F  # slice P5e's

WI = F.WI
EXTERNAL_PHASE = F.EXTERNAL_PHASE


def with_member(text, member):
    """The JSON object `text` with one more member (its last `}` replaced)."""
    body = text.rstrip("\n")
    assert body.endswith("}")
    return body[:-1] + ", " + member + "}\n"


def ext_item(version, *, policy="human", pre=None, mutate=None, seed_edit=None, state_member=None):
    """`state_member`: one more top-level member of the state as it is committed (the seed state and
    the generation record's), absent from the working-tree file: what the provenance check reads
    from the committed blobs."""
    def committed(st):
        text = F.dumps(st)
        return with_member(text, state_member) if state_member is not None else text

    seed = F._seed_files(policy, None)
    if seed_edit is not None:
        seed = seed_edit(dict(seed))
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5d-fix-"))
    try:
        env = F.hermetic(tmp)
        commits = [{"id": "c0", "message": "base\n", "files": {"README.md": "base\n"}},
                   {"id": "base", "message": "settle plan docs\n", "files": seed}]
        first = tmp / "first"
        first.mkdir()
        base = harness.build_repo("p5d", harness.parse_repo("p5d", {"commits": commits}), first, env)["commits"]["base"]
        state = h.base_state(**{WI: F._item(base, version, "SELF_REVIEWING_IMPLEMENTATION")})
        state["active_work_item_id"] = WI
        commits.append({"id": "seed", "message": "seed state\n", "files": {F.STATE: committed(state)}})
        root = tmp / "r"
        root.mkdir()
        saved = dict(os.environ)
        os.environ.clear()
        os.environ.update(env)
        try:
            seed_head = harness.build_repo("p5d", harness.parse_repo("p5d", {"commits": commits}), root, env)["head"]
            gp.clear_caches()
            ids = {"base": base, "n": len(commits)}
            if pre is not None:
                state = pre(root, state, ids)
                gp.clear_caches()
            F.write(root, F.IMPL, "implement\n")
            F.commit(root, ids, "implement", F.IMPL)
            head = F.git(root, "rev-parse", "HEAD").decode().strip()
            state = ws.record_bundle_generation(state, WI, stage="implementation", head=head, now="t-gen")
            F.write(root, F.STATE, committed(state))
            F.commit(root, ids, "record bundle generation\n\nWorkflow-Bundle-Generation-Record: %s/1\n"
                     "Workflow-Work-Item: %s" % (WI, WI), F.STATE)
            I = F.current_I(root, state)
            head = F.git(root, "rev-parse", "HEAD").decode().strip()
            B = F.bundle(root, I, head)
            ids.update(I=I, B=B, head=head)
            assert state["work_items"][WI]["phase"] == EXTERNAL_PHASE, state["work_items"][WI]["phase"]
            F.write(root, F.STATE, F.dumps(state))
            if mutate is not None:
                gp.clear_caches()
                new = mutate(root, state, ids)
                if new is not None:
                    state = new
                    F.write(root, F.STATE, F.dumps(state))
        finally:
            os.environ.clear()
            os.environ.update(saved)
        spec = {"commits": commits + F._git_log(root, seed_head), "unstaged": {}, "untracked": {}}
        tracked = F._tracked(root)
        for path in sorted(p for p in root.rglob("*") if ".git" not in p.relative_to(root).parts):
            rel = path.relative_to(root).as_posix()
            if path.is_symlink() or not path.is_file() or rel == ".ai-review/runtime/WORKFLOW_STATE.lock":
                continue
            data = path.read_bytes()
            if rel in tracked:
                if tracked[rel] != data:
                    spec["unstaged"][rel] = F._content(data)
            else:
                spec["untracked"][rel] = F._content(data)
        for rel in tracked:
            if not (root / rel).exists():
                spec.setdefault("deleted", []).append(rel)
        return spec, state, ids
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
