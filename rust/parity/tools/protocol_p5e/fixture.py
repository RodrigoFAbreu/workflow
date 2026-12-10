"""The implementation-stage fixtures of slice P5e, built at generation time as parity `repo` specs.

`item(phase, ...)` builds what `workflow_protocol_test` builds for rows 22-30, without the bundle
generator script:
- `IMPLEMENTING` / `SELF_REVIEWING_IMPLEMENTATION` (`TestImplementingRows.implementing`): the
  plan-stage files of `seed_bundle_item` (registry checkpoints and their plan anchors) committed as
  the base, the state committed on its own, then `approve_plan`'s approval commit (`approve=True`);
- the three `"2.2"` implementation-review phases (`implementation_item_at`,
  `implementation_at_manual`, `implementation_at_external_2_2` under the all-human policy, and
  `workflow_gate_policy_test.implementation_at_manual` plus `ingest` under the default policy): the
  item seeded at `SELF_REVIEWING_IMPLEMENTATION`, an `impl.txt` commit, `record_bundle_generation`
  and its generation-record commit, then a minimal bundle (`REVIEW_REQUEST.md`,
  `IMPLEMENTATION_SUMMARY.md`, `MANIFEST.md` with no `worktree_root:` line, so the generation check
  compares `generation_head` only) whose `bundle_id` and `review_content_id` the frozen Python
  computes, then the real ledger writers.

Every commit is dated as the harness's `build_repo` dates the commit at that index, so the SHAs a
bundle and the state record are the ones every run of the case rebuilds. Returns `(spec, state, ids)`:
the `repo` spec (commits, then the state as an unstaged change and the bundle and feedback as
untracked files), the decoded state `decide` is given, and `{base, head, I, B, n}` (`n`: the index
the next commit gets)."""
import base64, json, os, pathlib, shutil, subprocess, tempfile, types

import workflow_fingerprint as fp
import workflow_gate_policy as gp
import workflow_state as ws
import workflow_test_harness as h
import parity as harness

WI = "wi"
STATE = ws.DEFAULT_STATE_PATH.as_posix()
POLICY = "docs/ai-workflow/GATE_POLICY.json"
CLAUDE, OPENAI = "anthropic/claude-opus-5-5", "openai/gpt-5"
LOCAL, MANUAL = ws.LOCAL_MODEL_IMPLEMENTATION_REVIEW, ws.MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW
ALL_HUMAN = {"schema_version": 1, "human_approval": True}
CHECKPOINTS = [{"id": "C1", "depends_on": []}, {"id": "C2", "depends_on": ["C1"]}]
IMPL = h.BUNDLE_ITEM_IMPLEMENTATION_PATH
CUR = ".ai-review/%s/current" % WI
FB = ".ai-review/%s/feedback/REVIEW_FEEDBACK.md" % WI
LOCAL_PHASE, MANUAL_PHASE, EXTERNAL_PHASE = ("AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
                                             "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
                                             "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW")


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


def dumps(state):
    return json.dumps(state, indent=2) + "\n"


def _seed_files(policy, checkpoints):
    """`seed_bundle_item`'s base commit, without the installed scripts."""
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5e-seed-"))
    try:
        fake = types.SimpleNamespace(root=tmp)
        registry = {"schema_version": h.SCHEMA_VERSION, "work_item_id": WI, "plan_revision": 1,
                    "checkpoints": checkpoints or []}
        plan_text = None
        if checkpoints:
            plan_text = "# Plan (Revision 1)\n\nplan v1\n\n" + "".join(
                f"<!-- {c['id']} -->\n{c['id']} -- {c.get('name', c['id'])}.\n<!-- /{c['id']} -->\n\n"
                for c in checkpoints)
        h.ScratchRepo.write_plan_docs(fake, work_item_id=WI, plan_text=plan_text, plan_revision=1,
                                      registry_text=json.dumps(registry) + "\n")
        decl = ws.generate_artifacts_declarations(WI, "docs/ai-workflow/WORKFLOW_V2_PLAN.md",
                                                  f"docs/ai-workflow/registry/{WI}-registry.json",
                                                  f"docs/ai-workflow/requirements/{WI}-mapping.json",
                                                  work_item_type="process")
        decl["implementation_stage"]["protected_paths"][IMPL] = "test fixture content"
        (tmp / "docs/ai-workflow/registry" / f"{WI}-artifacts.json").write_text(json.dumps(decl) + "\n")
        (tmp / ".gitignore").write_text(".ai-review/\n__pycache__/\n")
        if policy == "human":
            (tmp / POLICY).write_text(json.dumps(ALL_HUMAN) + "\n")
        return {p.relative_to(tmp).as_posix(): p.read_text() for p in sorted(tmp.rglob("*")) if p.is_file()}
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def _item(base, version, phase):
    item = ws.default_work_item(
        work_item_id=WI, work_item_type="process", work_item_kind="process",
        plan_path="docs/ai-workflow/WORKFLOW_V2_PLAN.md", registry_path=f"docs/ai-workflow/registry/{WI}-registry.json",
        mapping_path=f"docs/ai-workflow/requirements/{WI}-mapping.json", base_commit=base,
        governing_workflow_version=version, plan_revision=1, last_transition="t0")
    item["phase"] = phase
    item["feedback_layout"] = "scoped"
    return item


def write(root, rel, text):
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(text, bytes):
        path.write_bytes(text)
    else:
        path.write_text(text)


def git(root, *args):
    return subprocess.run(["git", *args], cwd=root, check=True, capture_output=True).stdout


def commit(root, ids, message, *paths):
    """`git add` of `paths` (every change when none) and a commit dated as the harness dates the
    commit at index `ids["n"]`; returns its SHA."""
    git(root, "add", *(["--", *paths] if paths else ["-A"]))
    with dated(ids["n"]):
        git(root, "commit", "-q", "-m", message)
    ids["n"] += 1
    return git(root, "rev-parse", "HEAD").decode().strip()


def bundle(root, I, head, *, revision=1, extra="", manifest_extra=""):
    """A minimal implementation bundle at `.ai-review/wi/current/`; returns its bundle_id."""
    cur = root / CUR
    cur.mkdir(parents=True, exist_ok=True)
    (cur / "REVIEW_REQUEST.md").write_text(f"stage: implementation\nreview_content_id: {I}\n")
    (cur / "IMPLEMENTATION_SUMMARY.md").write_text(f"implementation_revision: {revision}\n\nfixture round\n{extra}")

    def manifest(bid):
        (cur / "MANIFEST.md").write_text(
            f"# Review bundle manifest\n\nstage: implementation\nwork_item_id: {WI}\n"
            f"implementation_revision: {revision}\nbundle_id: {bid}\nreview_content_id: {I}\n"
            f"{manifest_extra}generation_head: {head}\n")
    manifest("0" * 64)
    bid = fp.compute_bundle_id(cur)[0]
    manifest(bid)
    assert fp.compute_bundle_id(cur)[0] == bid
    return bid


def current_I(root, state):
    return ws.approval_review_content_id(
        root, stage="implementation", base_commit=state["work_items"][WI]["base_commit"], work_item_type="process",
        work_item_id=WI, head="HEAD", artifacts_path=fp.artifacts_path_for_work_item(WI))


def read_state(root):
    return json.loads((root / STATE).read_text())


def item(phase, version="2.2", *, policy="human", checkpoints=None, approve=True, local_model=CLAUDE,
         manual_model=OPENAI, mutate=None, pre=None, seed_edit=None):
    """`(spec, state, ids)` of an item at `phase`. `mutate(root, state, ids)` runs last on the built
    tree and may change files, commit (through `commit`) and return a new state; `pre(root, state,
    ids)` runs before the implementation commit (its commits precede the bundle) and returns the
    state; `seed_edit(files)` changes the base commit's files (`{path: text}`) before it is made."""
    review = phase in (LOCAL_PHASE, MANUAL_PHASE, EXTERNAL_PHASE)
    start = "SELF_REVIEWING_IMPLEMENTATION" if review else phase
    seed = _seed_files(policy, checkpoints if not review else None)
    if seed_edit is not None:
        seed = seed_edit(dict(seed))
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5e-fix-"))
    try:
        env = hermetic(tmp)
        commits = [{"id": "c0", "message": "base\n", "files": {"README.md": "base\n"}},
                   {"id": "base", "message": "settle plan docs\n", "files": seed}]
        first = tmp / "first"
        first.mkdir()
        base = harness.build_repo("p5e", harness.parse_repo("p5e", {"commits": commits}), first, env)["commits"]["base"]
        state = h.base_state(**{WI: _item(base, version, start)})
        state["active_work_item_id"] = WI
        commits.append({"id": "seed", "message": "seed state\n", "files": {STATE: dumps(state)}})
        root = tmp / "r"
        root.mkdir()
        saved = dict(os.environ)
        os.environ.clear()
        os.environ.update(env)
        try:
            seed_head = harness.build_repo("p5e", harness.parse_repo("p5e", {"commits": commits}), root, env)["head"]
            gp.clear_caches()
            ids = {"base": base, "n": len(commits)}
            repo = types.SimpleNamespace(root=root, base=base, head=lambda: git(root, "rev-parse", "HEAD").decode().strip())
            if not review and approve:
                with dated(ids["n"]):
                    h.approve_plan(repo)
                ids["n"] += 1
                state = read_state(root)
            if pre is not None:
                state = pre(root, state, ids)
                gp.clear_caches()
            if review:
                write(root, IMPL, "implement\n")
                commit(root, ids, "implement", IMPL)
                state = ws.record_bundle_generation(state, WI, stage="implementation", head=repo.head(), now="t-gen")
                write(root, STATE, dumps(state))
                commit(root, ids, "record bundle generation\n\nWorkflow-Bundle-Generation-Record: %s/1\n"
                       "Workflow-Work-Item: %s" % (WI, WI), STATE)
                I = current_I(root, state)
                head = repo.head()
                B = bundle(root, I, head)
                ids.update(I=I, B=B, head=head)
                if phase in (MANUAL_PHASE, EXTERNAL_PHASE):
                    text = verdict("APPROVE", rcid=I, bundle=B, base=base, role=LOCAL, model=local_model)
                    write(root, FB, text)
                    audit = (ws.local_review_audit(root, state, WI, "implementation", feedback_text=text,
                                                   feedback_path=FB) if policy == "default" else None)
                    state = ws.record_local_implementation_review(state, WI, verdict="APPROVE", bundle_id=B,
                                                                  review_content_id=I, round=1, now="t-local",
                                                                  audit=audit)
                    if policy == "human":
                        (root / FB).unlink()
                if phase == EXTERNAL_PHASE:
                    text = verdict("APPROVE", rcid=I, bundle=B, base=base, role=MANUAL, model=manual_model)
                    if policy == "default":
                        write(root, STATE, dumps(state))
                        gp.clear_caches()
                        ws.ingest_manual_review_verdict(root, WI, stage="implementation", verdict_text=text,
                                                        now="t-manual", two_stage_only=True, run_ref="run-7")
                        state = read_state(root)
                    else:
                        state = ws.record_manual_implementation_review(
                            state, WI, verdict="APPROVE", bundle_id=B, round=1, now="t-manual",
                            current_review_content_id=I, feedback_role=MANUAL, feedback_review_content_id=I)
                        write(root, FB, text)
            assert state["work_items"][WI]["phase"] == phase, state["work_items"][WI]["phase"]
            write(root, STATE, dumps(state))
            ids.setdefault("head", repo.head())
            if mutate is not None:
                gp.clear_caches()
                new = mutate(root, state, ids)
                if new is not None:
                    state = new
                    write(root, STATE, dumps(state))
        finally:
            os.environ.clear()
            os.environ.update(saved)
        spec = {"commits": commits + _git_log(root, seed_head), "unstaged": {}, "untracked": {}}
        if "checkout" in ids:  # a mutation that detached HEAD at a fixture commit names its id
            spec["checkout"] = ids["checkout"]
        tracked = _tracked(root)
        for path in sorted(p for p in root.rglob("*") if ".git" not in p.relative_to(root).parts):
            rel = path.relative_to(root).as_posix()
            if path.is_symlink() or not path.is_file() or rel == ".ai-review/runtime/WORKFLOW_STATE.lock":
                continue
            data = path.read_bytes()
            if rel in tracked:
                if tracked[rel] != data:
                    spec["unstaged"][rel] = _content(data)
            else:
                spec["untracked"][rel] = _content(data)
        for rel in tracked:
            if not (root / rel).exists():
                spec.setdefault("deleted", []).append(rel)
        return spec, state, ids
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def _content(data):
    try:
        return data.decode("utf-8")
    except UnicodeDecodeError:
        return {"base64": base64.b64encode(data).decode()}


def _tracked(root):
    out = {}
    for line in git(root, "ls-tree", "-r", "-z", "HEAD").split(b"\0"):
        if line:
            meta, path = line.split(b"\t", 1)
            out[path.decode()] = git(root, "cat-file", "blob", meta.split()[2].decode())
    return out


def _git_log(root, since):
    """The commits made after `since` on the branch (each with the files it changed)."""
    shas = git(root, "rev-list", "--reverse", f"{since}..main").decode().split()
    out = []
    for n, sha in enumerate(shas):
        names = git(root, "diff-tree", "--no-commit-id", "-r", "--name-only", "-z", sha).split(b"\0")
        files = {}
        for name in filter(None, names):
            rel = name.decode()
            try:
                files[rel] = _content(git(root, "cat-file", "blob", f"{sha}:{rel}"))
            except subprocess.CalledProcessError:  # deleted in this commit
                files[rel] = None
        msg = git(root, "log", "-1", "--format=%B", sha).decode()
        out.append({"id": f"m{n}", "message": msg.rstrip("\n") + "\n", "files": files})
    return out


def put(base, rel, content):
    """An `input/` entry: text, `{"base64"}` bytes or `("symlink", target)`."""
    path = base / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, tuple):
        os.symlink(content[1], path)
    elif isinstance(content, dict):
        path.write_bytes(base64.b64decode(content["base64"]))
    else:
        path.write_text(content, encoding="utf-8")


def run_in(spec, call, chmod=None, inp=None):
    """`call()` in a fresh tree built from `spec` (after the `input/` entries `inp`) as the harness
    builds a case (cwd is the tree, the hermetic environment set): the generator's own check of
    what each case answers."""
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5e-run-"))
    saved, start = dict(os.environ), os.getcwd()
    try:
        env = hermetic(tmp)
        cwd = tmp / "cwd"
        cwd.mkdir()
        for rel, content in (inp or {}).items():
            put(cwd, rel, content)
        harness.build_repo("p5e", harness.parse_repo("p5e", spec), cwd, env)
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


class dated:
    """Within it, a commit any writer makes has the dates of the harness's `n`-th commit."""

    def __init__(self, n):
        self.stamp = "@%d +0000" % (harness.REPO_EPOCH + n * harness.REPO_STEP)

    def __enter__(self):
        self.saved = {k: os.environ.get(k) for k in ("GIT_AUTHOR_DATE", "GIT_COMMITTER_DATE")}
        os.environ["GIT_AUTHOR_DATE"] = os.environ["GIT_COMMITTER_DATE"] = self.stamp

    def __exit__(self, *exc):
        for k, v in self.saved.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v
