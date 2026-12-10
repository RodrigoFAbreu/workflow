"""The two-stage plan-review fixtures of slice P5c, built at generation time as parity `repo` specs.

`plan_item(phase, version, ...)` builds what `workflow_protocol_test.plan_item_at` (all-human) and
`at_approval(repo, "plan")` (the default policy, the manual stage ingested) build, without the
bundle generator: the plan-stage files of `seed_bundle_item` committed as the base, the state
committed on its own, then a minimal plan bundle (`REVIEW_REQUEST.md`, `MANIFEST.md` with no
`worktree_root:` line, so the generation check compares `generation_head` only, and the archive)
whose `bundle_id` and `review_content_id` are recomputed by the frozen Python, bound and recorded
by the real writers. The fixture is built with the harness's own `build_repo` (fixed dates), so the
SHAs written into the bundle and the state are the ones every run of the case sees.

Returns `(spec, state)`: the `repo` spec (commits, then the state as an unstaged change and the
bundle and feedback as untracked files) and the decoded state `decide` is given."""
import base64, gzip, io, json, os, pathlib, shutil, tarfile, tempfile, types

import workflow_fingerprint as fp
import workflow_gate_policy as gp
import workflow_state as ws
import workflow_test_harness as h
import parity as harness

WI = "wi"
STATE = ws.DEFAULT_STATE_PATH.as_posix()
POLICY = "docs/ai-workflow/GATE_POLICY.json"
CLAUDE, OPENAI = "anthropic/claude-opus-5-5", "openai/gpt-5"
LOCAL, MANUAL = ws.LOCAL_MODEL_PLAN_REVIEW, ws.MANUAL_EXTERNAL_PLAN_REVIEW
ALL_HUMAN = {"schema_version": 1, "human_approval": True}


def hermetic(tmp):
    home = pathlib.Path(tmp) / "home"
    home.mkdir(exist_ok=True)
    (home / "empty-gitconfig").write_bytes(b"")
    return harness.hermetic_env(types.SimpleNamespace(env={}), home, {"GIT_CEILING_DIRECTORIES": str(tmp)})


def verdict(status, *, rcid=None, bundle=None, base=None, work_item=WI, role=None, model=None):
    """`workflow_protocol_test.verdict` with the `Reviewer model:` line of the gate-policy tests."""
    lines = ["# Review Decision", ""]
    if status is not None:
        lines += [f"Status: {status}", ""]
    if role is not None:
        lines.append(f"Reviewer role: {role}")
    if model is not None:
        lines.append(f"Reviewer model: {model}")
    if bundle is not None:
        lines.append(f"Reviewed bundle ID: {bundle}")
    if base is not None:
        lines.append(f"Reviewed base commit: {base}")
    if work_item is not None:
        lines.append(f"Work item: {work_item}")
    if rcid is not None:
        lines.append(f"{fp.FEEDBACK_REVIEW_CONTENT_ID_LABEL} {rcid}")
    finding = "- a finding that must change" if status == "REVISE" else "None."
    lines += ["", "## Blocking findings", "", finding, ""]
    return "\n".join(lines)


def _seed_files(version, policy):
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5c-seed-"))
    try:
        fake = types.SimpleNamespace(root=tmp)
        h.ScratchRepo.write_plan_docs(fake, work_item_id=WI, plan_revision=1, registry_text=json.dumps({
            "schema_version": h.SCHEMA_VERSION, "work_item_id": WI, "plan_revision": 1, "checkpoints": []}) + "\n")
        registry_path = f"docs/ai-workflow/registry/{WI}-registry.json"
        decl = ws.generate_artifacts_declarations(WI, "docs/ai-workflow/WORKFLOW_V2_PLAN.md", registry_path,
                                                  f"docs/ai-workflow/requirements/{WI}-mapping.json",
                                                  work_item_type="process")
        decl["implementation_stage"]["protected_paths"][h.BUNDLE_ITEM_IMPLEMENTATION_PATH] = "test fixture content"
        (tmp / "docs/ai-workflow/registry" / f"{WI}-artifacts.json").write_text(json.dumps(decl) + "\n")
        (tmp / ".gitignore").write_text(".ai-review/\n__pycache__/\n")
        if policy is not None:
            (tmp / POLICY).write_text(json.dumps(policy) + "\n")
        return {p.relative_to(tmp).as_posix(): p.read_text() for p in sorted(tmp.rglob("*")) if p.is_file()}
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def _item(base, version):
    item = ws.default_work_item(
        work_item_id=WI, work_item_type="process", work_item_kind="process",
        plan_path="docs/ai-workflow/WORKFLOW_V2_PLAN.md", registry_path=f"docs/ai-workflow/registry/{WI}-registry.json",
        mapping_path=f"docs/ai-workflow/requirements/{WI}-mapping.json", base_commit=base,
        governing_workflow_version=version, plan_revision=1, last_transition="t0")
    item["phase"] = "PLANNING"
    item["feedback_layout"] = "scoped"
    return item


def dumps(state):
    return json.dumps(state, indent=2) + "\n"


def _write(root, rel, text):
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(text, bytes):
        path.write_bytes(text)
    else:
        path.write_text(text)


def _bundle(root, P, head, *, extra=None, manifest_extra=""):
    """A minimal plan bundle at `.ai-review/wi/current/` and its archive; returns its bundle_id."""
    cur = root / ".ai-review" / WI / "current"
    cur.mkdir(parents=True, exist_ok=True)
    (cur / "REVIEW_REQUEST.md").write_text(f"stage: plan\nreview_content_id: {P}\n")
    (cur / "TEST_RESULTS.md").write_text(f"stage: plan (revision 1)\nhead: {head}\n" + (extra or ""))

    def manifest(bid):
        (cur / "MANIFEST.md").write_text(
            f"# Review bundle manifest\n\nstage: plan\nwork_item_id: {WI}\nplan_revision: 1\nbundle_id: {bid}\n"
            f"review_content_id: {P}\n{manifest_extra}generation_head: {head}\n")
    manifest("0" * 64)
    bid = fp.compute_bundle_id(cur)[0]
    manifest(bid)
    assert fp.compute_bundle_id(cur)[0] == bid
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as tf:
        for path in sorted(cur.rglob("*")):
            info = tf.gettarinfo(str(path), "current/" + path.relative_to(cur).as_posix())
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            info.mtime = 0
            info.mode = 0o644
            with open(path, "rb") as handle:
                tf.addfile(info, handle)
    (root / ".ai-review" / WI / "review-bundle.tar.gz").write_bytes(gzip.compress(raw.getvalue(), mtime=0))
    assert fp.compute_archived_bundle_id(root / ".ai-review" / WI / "review-bundle.tar.gz") == bid
    return bid


def plan_item(phase, version="2.2", *, policy="human", local_model=CLAUDE, manual_model=OPENAI, mutate=None,
              pre=None):
    """`(spec, state, ids)` of an item at `phase` (`AWAITING_LOCAL_PLAN_REVIEW`,
    `AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW` or `AWAITING_PLAN_APPROVAL`). `policy` is `"human"` (the
    all-human file of `plan_item_at`) or `"default"` (no file: the gates of `at_approval`, whose
    manual stage is ingested so the ledger carries the audit keys). `mutate(root, state, ids)` runs
    last on the built tree and may change files and return a new state; `pre(root, state)` runs
    before the bundle is made (a commit it makes is the bundle's `generation_head`) and returns the
    state."""
    seed = _seed_files(version, ALL_HUMAN if policy == "human" else None)
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5c-fix-"))
    try:
        env = hermetic(tmp)
        commits = [{"id": "c0", "message": "base\n", "files": {"README.md": "base\n"}},
                   {"id": "base", "message": "settle plan docs\n", "files": seed}]
        first = tmp / "first"
        first.mkdir()
        base = harness.build_repo("p5c", harness.parse_repo("p5c", {"commits": commits}), first, env)["commits"]["base"]
        state = h.base_state(**{WI: _item(base, version)})
        state["active_work_item_id"] = WI
        commits.append({"id": "seed", "message": "seed state\n", "files": {STATE: dumps(state)}})
        root = tmp / "r"
        root.mkdir()
        saved = dict(os.environ)
        os.environ.clear()
        os.environ.update(env)
        try:
            head = seed_head = harness.build_repo("p5c", harness.parse_repo("p5c", {"commits": commits}), root,
                                                  env)["head"]
            gp.clear_caches()
            if pre is not None:
                state = pre(root, state)
                head = _git(root, env, "rev-parse", "HEAD").decode().strip()
                gp.clear_caches()
            P = fp.compute_review_content_id_plan_stage_for_work_item(root, WI)[0]
            state = ws.publish_plan_revision(state, WI, 1, "t-publish", review_content_id=P)
            B = _bundle(root, P, head)
            binding = ws.verify_plan_review_bundle(root, WI, state=state)
            state = ws.bind_plan_review_bundle(state, WI, binding=binding, now="t-bind")
            ids = {"P": P, "B": B, "base": base, "head": head}
            fb_dir = root / ".ai-review" / WI / "feedback"
            if phase != "AWAITING_LOCAL_PLAN_REVIEW":
                text = verdict("APPROVE", rcid=P, bundle=B, base=base, role=LOCAL, model=local_model)
                _write(fb_dir, "REVIEW_FEEDBACK.md", text)
                audit = (ws.local_review_audit(root, state, WI, "plan", feedback_text=text,
                                               feedback_path=f".ai-review/{WI}/feedback/REVIEW_FEEDBACK.md")
                         if policy == "default" else None)
                state = ws.record_local_plan_review(state, WI, verdict="APPROVE", bundle_id=B, review_content_id=P,
                                                    round=1, now="t-local", audit=audit)
                if policy == "human":
                    (fb_dir / "REVIEW_FEEDBACK.md").unlink()
            if phase == "AWAITING_PLAN_APPROVAL":
                text = verdict("APPROVE", rcid=P, bundle=B, base=base, role=MANUAL, model=manual_model)
                if policy == "default":
                    _write(root, STATE, dumps(state))
                    gp.clear_caches()
                    ws.ingest_manual_review_verdict(root, WI, stage="plan", verdict_text=text, now="t-manual",
                                                    two_stage_only=True, run_ref="run-7")
                    state = json.loads((root / STATE).read_text())
                else:
                    state = ws.record_manual_plan_review(state, WI, verdict="APPROVE", bundle_id=B, round=1,
                                                         now="t-manual", current_review_content_id=P,
                                                         feedback_role=MANUAL, feedback_review_content_id=P)
                    _write(fb_dir, "REVIEW_FEEDBACK.md", text)
            assert state["work_items"][WI]["phase"] == phase, state["work_items"][WI]["phase"]
            _write(root, STATE, dumps(state))
            if mutate is not None:
                gp.clear_caches()
                new = mutate(root, state, ids)
                if new is not None:  # a mutation that wrote the state file itself returns None
                    state = new
                    _write(root, STATE, dumps(state))
        finally:
            os.environ.clear()
            os.environ.update(saved)
        spec = {"commits": commits, "unstaged": {}, "untracked": {}}
        # the commits a mutation added, then the working tree against the last of them
        extra = _git_log(root, env, seed_head)
        spec["commits"] += extra
        tracked = _tracked(root, env)
        for path in sorted(p for p in root.rglob("*") if ".git" not in p.relative_to(root).parts):
            rel = path.relative_to(root).as_posix()
            if path.is_symlink() or not path.is_file():
                continue
            data = path.read_bytes()
            if rel == ".ai-review/runtime/WORKFLOW_STATE.lock":
                continue  # the ingest's lock file, left behind empty
            if rel in tracked:
                if tracked[rel] != data:
                    spec["unstaged"][rel] = _content(data)
            else:
                spec["untracked"][rel] = _content(data)
        return spec, state, ids
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def _content(data):
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError:
        return {"base64": base64.b64encode(data).decode()}


def _git(root, env, *args):
    import subprocess
    return subprocess.run(["git", *args], cwd=root, env=env, check=True, capture_output=True).stdout


def _tracked(root, env):
    out = {}
    for line in _git(root, env, "ls-tree", "-r", "-z", "HEAD").split(b"\0"):
        if line:
            meta, path = line.split(b"\t", 1)
            out[path.decode()] = _git(root, env, "cat-file", "blob", meta.split()[2].decode())
    return out


def _git_log(root, env, since):
    """The commits a mutation made after `since` (each a full snapshot of the files it changed)."""
    shas = _git(root, env, "rev-list", "--reverse", f"{since}..HEAD").decode().split()
    out = []
    for n, sha in enumerate(shas):
        names = _git(root, env, "diff-tree", "--no-commit-id", "-r", "--name-only", "-z", sha).split(b"\0")
        files = {}
        for name in filter(None, names):
            rel = name.decode()
            try:
                files[rel] = _content(_git(root, env, "cat-file", "blob", f"{sha}:{rel}"))
            except Exception:  # noqa: BLE001 -- deleted in this commit
                files[rel] = None
        msg = _git(root, env, "log", "-1", "--format=%B", sha).decode()
        out.append({"id": f"m{n}", "message": msg.rstrip("\n") + "\n", "files": files})
    return out



def run_in(spec, call, chmod=None):
    """`call()` in a fresh tree built from `spec` as the harness builds a case (cwd is the tree,
    the hermetic environment set): the generator's own check of what each case answers."""
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5c-run-"))
    saved, start = dict(os.environ), os.getcwd()
    try:
        env = hermetic(tmp)
        cwd = tmp / "cwd"
        cwd.mkdir()
        harness.build_repo("p5c", harness.parse_repo("p5c", spec), cwd, env)
        for rel, mode in (chmod or {}).items():
            os.chmod(cwd / rel, int(mode, 8))
        os.environ.clear()
        os.environ.update(env)
        os.chdir(cwd)
        gp.clear_caches()
        return call()
    finally:
        os.chdir(start)
        os.environ.clear()
        os.environ.update(saved)
        harness.restore_permissions(tmp)
        shutil.rmtree(tmp, ignore_errors=True)


def fixed_commit(root, n, message):
    """`git commit` of the index as the harness's `build_repo` makes its `n`-th commit (the same
    dates and identity), so the SHA a bundle records is the one the rebuilt fixture has."""
    import subprocess
    stamp = "@%d +0000" % (harness.REPO_EPOCH + n * harness.REPO_STEP)
    env = dict(os.environ, GIT_AUTHOR_DATE=stamp, GIT_COMMITTER_DATE=stamp)
    subprocess.run(["git", "commit", "-q", "-m", message], cwd=root, env=env, check=True, capture_output=True)


class dated:
    """Within it, a commit any writer makes has the dates of the harness's `n`-th commit."""

    def __init__(self, n):
        self.stamp = "@%d +0000" % (harness.REPO_EPOCH + n * harness.REPO_STEP)

    def __enter__(self):
        self.saved = {k: os.environ.get(k) for k in ("GIT_AUTHOR_DATE", "GIT_COMMITTER_DATE")}
        os.environ["GIT_AUTHOR_DATE"] = os.environ["GIT_COMMITTER_DATE"] = self.stamp

    def __exit__(self, *exc):
        for k, v in self.saved.items():
            os.environ[k] = v
