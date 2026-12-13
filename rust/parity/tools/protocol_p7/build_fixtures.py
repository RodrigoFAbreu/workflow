#!/usr/bin/env python3
"""Build the git fixtures of slice P7's verdict cases into `fixtures.json` (next to this file).

Each fixture is the state the Python tests of `record-external-result` reach through the real
writers and the real bundle generator (`scripts/workflow_protocol_test.py`: `plan_item_at`,
`implementation_at_manual`, `_feedback_only_item`), rebuilt as a parity `repo` object: the
harness's steps run in a scratch repository whose commits are made exactly as `parity.py`'s
`build_repo` makes them (`commit-tree`, the hermetic identity, commit n dated 2000-01-01 + 60 s *
n), so the fixture rebuilt by the harness has the same SHAs, and the review content ids and
bundle ids computed here stay current. The scripts the generator runs are copied in only while it
runs (they are not part of the fixture). What the steps leave uncommitted (the state, the
bundle, `.ai-review/`) becomes the fixture's `unstaged`/`untracked` files. Every fixture is
checked by building it again with `parity.build_repo` and comparing HEAD and the ids.

Output, per fixture name: {"repo": <repo object>, "ids": {"P"|"I": content id, "B": bundle id,
"base": base commit}}.

Usage: build_fixtures.py WT SCRATCH   (WT: the worktree whose scripts/ is the Python; SCRATCH: a
directory for the scratch repositories)
"""
import base64
import json
import os
import pathlib
import shutil
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
WT = pathlib.Path(sys.argv[1]).resolve()
sys.path.append(str(WT / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
SCRATCH = pathlib.Path(sys.argv[2]).resolve()
sys.path[:0] = [str(frozen_scripts()), str(WT / "rust" / "parity")]
sys.dont_write_bytecode = True

import parity  # noqa: E402

HOME = SCRATCH / "home"
HOME.mkdir(parents=True, exist_ok=True)
(HOME / "empty-gitconfig").write_text("")
ENV = {
    "PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(HOME),
    "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8", "TZ": "UTC", "PYTHONHASHSEED": "0",
    "PYTHONDONTWRITEBYTECODE": "1", "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_CONFIG_GLOBAL": str(HOME / "empty-gitconfig"),
    "GIT_AUTHOR_NAME": "Parity", "GIT_AUTHOR_EMAIL": "parity@example.invalid",
    "GIT_COMMITTER_NAME": "Parity", "GIT_COMMITTER_EMAIL": "parity@example.invalid",
    "GIT_AUTHOR_DATE": parity.FIXED_DATE, "GIT_COMMITTER_DATE": parity.FIXED_DATE,
    "GIT_TERMINAL_PROMPT": "0",
}
os.environ.clear()
os.environ.update(ENV)

import workflow_fingerprint as fp  # noqa: E402
import workflow_state as ws  # noqa: E402
import workflow_test_harness as h  # noqa: E402

WI = "wi"
SCRIPTS = ("prepare-ai-review.sh", "workflow_fingerprint.py", "workflow_state.py", "workflow_gate_policy.py",
           "workflow_forge.py", "workflow_backlog.py")


def run(cwd, *argv, env=None, stdin=None):
    p = subprocess.run(list(argv), cwd=cwd, env=env or ENV, input=stdin, capture_output=True)
    if p.returncode:
        raise SystemExit("%s failed: %s" % (" ".join(argv), p.stderr.decode()))
    return p.stdout.decode().strip()


class FixtureRepo(h.ScratchRepo):
    """A ScratchRepo whose commits are `build_repo`'s, recorded as a parity `repo` object."""

    def __init__(self, name):
        self.name = name

    def __enter__(self):
        if getattr(self, "commits", None):
            return self
        self.root = SCRATCH / self.name
        shutil.rmtree(self.root, ignore_errors=True)
        self.root.mkdir(parents=True)
        run(self.root, "git", "init", "-q")
        run(self.root, "git", "symbolic-ref", "HEAD", "refs/heads/main")
        self.commits = []
        (self.root / "README.md").write_text("base\n")
        self._commit("base", None, ["README.md"])
        self.base = self.head()
        return self

    def __exit__(self, *exc):
        pass

    def _commit(self, subject, trailers, paths):
        body = subject
        if trailers:
            body += "\n\n" + "\n".join(f"{k}: {v}" for k, v in trailers.items())
        message = body.rstrip("\n") + "\n"
        prev = None
        if subprocess.run(["git", "rev-parse", "-q", "--verify", "HEAD"], cwd=self.root, env=ENV,
                          capture_output=True).returncode == 0:
            prev = run(self.root, "git", "rev-parse", "HEAD")
        if paths is None:
            run(self.root, "git", "add", "-A")
        else:
            run(self.root, "git", "add", "-A", "--", *paths)
        tree = run(self.root, "git", "write-tree")
        n = len(self.commits)
        env = dict(ENV)
        env["GIT_AUTHOR_DATE"] = env["GIT_COMMITTER_DATE"] = "@%d +0000" % (parity.REPO_EPOCH + n * parity.REPO_STEP)
        argv = ["git", "commit-tree", tree] + (["-p", prev] if prev else [])
        sha = run(self.root, *argv, env=env, stdin=message.encode())
        run(self.root, "git", "update-ref", "HEAD", sha)
        files = {}
        if prev:
            changed = run(self.root, "git", "diff", "--name-status", "--no-renames", prev, sha).splitlines()
        else:
            changed = ["A\t" + p for p in run(self.root, "git", "ls-tree", "-r", "--name-only", sha).splitlines()]
        for line in changed:
            status, path = line.split("\t", 1)
            if status == "D":
                files[path] = None
            else:
                blob = subprocess.run(["git", "show", f"{sha}:{path}"], cwd=self.root, env=ENV,
                                      capture_output=True, check=True).stdout
                files[path] = _content(blob)
        self.commits.append({"id": "c%d" % n, "files": files, "message": message})
        return sha

    def commit(self, subject, trailers=None, filename=None):
        filename = filename or f"{subject.replace(' ', '_')}.txt"
        (self.root / filename).write_text(subject + "\n")
        return self._commit(subject, trailers, [filename])

    def commit_files(self, subject, files, trailers=None):
        for rel, content in files.items():
            full = self.root / rel
            full.parent.mkdir(parents=True, exist_ok=True)
            full.write_text(content)
        return self._commit(subject, trailers, None)

    def commit_plan_docs_as_base(self):
        self._commit("settle plan docs", None, None)
        self.base = self.head()

    def snapshot(self):
        """The fixture: the commits plus what is uncommitted (`.ai-review/runtime/` left out)."""
        out = subprocess.run(["git", "status", "--porcelain=v1", "-z", "--ignored", "-uall"], cwd=self.root,
                             env=ENV, capture_output=True, check=True).stdout.decode()
        unstaged, untracked, deleted = {}, {}, []
        for line in sorted(x for x in out.split("\0") if x):
            code, path = line[:2], line[3:]
            if path.startswith(".ai-review/runtime/") or "__pycache__" in path:
                continue
            if code == " D":
                deleted.append(path)
                continue
            content = _content((self.root / path).read_bytes())
            if code in ("??", "!!"):
                untracked[path] = content
            elif code == " M":
                unstaged[path] = content
            else:
                raise SystemExit("unexpected status %r for %s" % (code, path))
        repo = {"default_branch": "main", "commits": self.commits}
        if unstaged:
            repo["unstaged"] = unstaged
        if untracked:
            repo["untracked"] = untracked
        if deleted:
            repo["deleted"] = deleted
        return repo


def _content(blob):
    try:
        return blob.decode("utf-8")
    except UnicodeDecodeError:
        return {"base64": base64.b64encode(blob).decode()}


def commit_state(repo, subject, trailers=None):
    return repo._commit(subject, trailers, [h._STATE_PATH])


def run_generator(repo, stage, work_item_id):
    scripts = repo.root / "scripts"
    scripts.mkdir()
    # Ignored while they are there, so the bundle's worktree diff does not carry them (the
    # harness commits them in its base instead).
    (repo.root / ".git" / "info").mkdir(exist_ok=True)
    (repo.root / ".git" / "info" / "exclude").write_text("/scripts/\n")
    for name in SCRIPTS:
        shutil.copy(frozen_scripts() / name, scripts / name)
    try:
        p = subprocess.run(["bash", "scripts/prepare-ai-review.sh", h._base_of(repo, work_item_id), stage,
                            work_item_id], cwd=repo.root, env=ENV, capture_output=True, text=True)
        if p.returncode:
            raise SystemExit("prepare-ai-review.sh %s failed:\n%s" % (stage, p.stderr))
    finally:
        shutil.rmtree(scripts)
        (repo.root / ".git" / "info" / "exclude").write_text("")


def _short_reasons(value):
    """Every reason of a declaration shortened to `r` (the harness's declaration is ~22 KB of
    reasons, carried by every case; the paths and their classes are unchanged)."""
    if isinstance(value, dict):
        return {k: ("r" if isinstance(v, str) else _short_reasons(v)) for k, v in value.items()}
    return value


_generate_declarations = ws.generate_artifacts_declarations


def short_declarations(*args, **kwargs):
    d = _generate_declarations(*args, **kwargs)
    for stage in ("plan_stage", "implementation_stage"):
        for key, value in d[stage].items():
            if isinstance(value, dict):
                d[stage][key] = _short_reasons(value)
    return d


# The harness's steps, with its commits and its generator replaced (gen-time only).
ws.generate_artifacts_declarations = short_declarations
h.commit_state = commit_state
h._run_generator = run_generator
h.install_workflow_scripts = lambda repo: None

sys.path.insert(0, str(frozen_scripts()))
import workflow_protocol_test as t  # noqa: E402


def strip_worktree_root(repo, ids):
    """The harness runs every case in a temp root of its own, so the generation worktree can never
    be the case's: the manifest takes the legacy shape without its `worktree_root:` line, which
    `assert_local_generation_matches` (require_metadata=False, its callers' mode) admits with no
    comparison (`generation_head:` stays: the SHAs are fixed). That changes the bundle id, so the
    old id is replaced by the new one in every uncommitted file (the state's binding and ledger,
    the manifest's own `bundle_id` line), and the archive is written again from the new bundle."""
    current = repo.root / ".ai-review" / WI / "current"
    manifest = current / "MANIFEST.md"
    lines = manifest.read_text().splitlines(keepends=True)
    kept = [line for line in lines if not line.startswith("worktree_root:")]
    assert len(kept) == len(lines) - 1, "one worktree_root: line"
    manifest.write_text("".join(kept))
    old = ids.get("B") or fp.compute_bundle_id(current)[0]
    new = fp.compute_bundle_id(current)[0]
    out = subprocess.run(["git", "status", "--porcelain=v1", "-z", "--ignored", "-uall"], cwd=repo.root,
                         env=ENV, capture_output=True, check=True).stdout.decode()
    for line in (x for x in out.split("\0") if x):
        path = repo.root / line[3:]
        if line[:2] == " D" or not path.is_file():
            continue
        try:
            text = path.read_text()
        except UnicodeDecodeError:
            continue
        if old in text:
            path.write_text(text.replace(old, new))
    assert fp.compute_bundle_id(current)[0] == new, "the manifest's own bundle_id line is not hashed"
    # The archive again, as the generator writes it (`tar -czf ... -C <item root> [extras] current`).
    item_root = current.parent
    extras = [n for n in ("AMENDMENT_DIFF.patch", "CHANGES_SINCE_REVIEW.md") if (item_root / n).is_file()]
    archive = item_root / "review-bundle.tar.gz"
    run(item_root, "tar", "-czf", str(archive), *extras, "current")
    assert fp.compute_archived_bundle_id(archive) == new
    return dict(ids, B=new)


def build(name, steps):
    with FixtureRepo(name) as repo:
        ids = steps(repo)
        ids = strip_worktree_root(repo, dict(ids, base=repo.base))
        spec = repo.snapshot()
        head = repo.head()
    # Check: rebuilt by the harness, the same SHAs and the same ids.
    check = SCRATCH / (name + "-check")
    shutil.rmtree(check, ignore_errors=True)
    check.mkdir()
    built = parity.build_repo(name, parity.parse_repo(name, spec), str(check), ENV)
    assert built["head"] == head, (name, built["head"], head)
    if "P" in ids:
        assert fp.compute_review_content_id_plan_stage_for_work_item(check, WI)[0] == ids["P"], name
    assert fp.compute_bundle_id(check / ".ai-review" / WI / "current")[0] == ids["B"], name
    if "I" in ids:
        state = json.loads((check / h._STATE_PATH).read_text())
        assert ws.approval_review_content_id(
            check, stage="implementation", base_commit=state["work_items"][WI]["base_commit"],
            work_item_type="process", work_item_id=WI, head="HEAD",
            artifacts_path=fp.artifacts_path_for_work_item(WI)) == ids["I"], name
    shutil.rmtree(check)
    return {"repo": spec, "ids": ids}


def feedback_only_plan(version):
    def steps(repo):
        return {"B": t._feedback_only_item(repo, "plan_review_verdict", version)}
    return steps


def feedback_only_implementation(version):
    def steps(repo):
        return {"B": t._feedback_only_item(repo, "implementation_review_verdict", version)}
    return steps


def acceptance(repo):
    """`TestEvidenceResultKinds`'s repository: `workflow_gate_policy_test.AcceptanceRepo` (an
    implemented 2.2 item with a CURRENT technical approval at the anchor, at
    AWAITING_FUNCTIONAL_REVIEW). Its `origin` is a case `setup` step (`.git/config` is not part of
    a fixture)."""
    import workflow_gate_policy_test as gpt
    saved = h.ScratchRepo
    h.ScratchRepo = lambda: repo
    try:
        ar = gpt.AcceptanceRepo().__enter__()
    finally:
        h.ScratchRepo = saved
    run(repo.root, "git", "remote", "remove", "origin")
    return {"anchor": ar.anchor}


def automatic(build_item):
    """`build_item` with the item seeded under the default policy (no GATE_POLICY.json: the plan
    and technical gates automatic), so an APPROVE's ledger entry carries its audit (`run_ref`)."""
    def steps(repo):
        seed = h.seed_bundle_item
        h.seed_bundle_item = lambda *a, **kw: seed(*a, **dict(kw, gate_policy=None))
        try:
            return build_item(repo)
        finally:
            h.seed_bundle_item = seed
    return steps


FIXTURES = {
    "plan-2.2-auto": automatic(lambda repo: t.plan_item_at(repo, "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "2.2")),
    "impl-2.2-auto": automatic(t.implementation_at_manual),
    "acceptance": acceptance,
    "plan-2.2": lambda repo: t.plan_item_at(repo, "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "2.2"),
    "plan-2.1": lambda repo: t.plan_item_at(repo, "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "2.1"),
    "impl-2.2": t.implementation_at_manual,
    "fo-plan-1": feedback_only_plan("1"),
    "fo-impl-1": feedback_only_implementation("1"),
    "fo-impl-2.1": feedback_only_implementation("2.1"),
}

out = {name: build(name, steps) for name, steps in FIXTURES.items()}
(HERE / "fixtures.json").write_text(json.dumps(out, indent=1, sort_keys=True) + "\n")
for name, f in out.items():
    print(name, len(json.dumps(f["repo"])), f["ids"])
