"""The single-state recorder of slice P9b: the builder, then the snapshot.

A scenario builder of `scripts/workflow_protocol_test.py` runs in a scratch repository on disk
whose commits get the dates `parity.build_repo` gives them, so the fixture rebuilt by the harness
has the same SHAs and every content id and bundle id the builder computed stays current. Three
things differ from the Python tests' own run, each patched only inside `recording()`:

- every `git commit` goes through `bin/git` (written by `prepare()`), a wrapper that sets the
  author and committer date of commit n to `REPO_EPOCH + n * REPO_STEP` (n is the number of
  commits HEAD already has: the histories are linear, which `snapshot()` checks) and refuses any
  other command that writes a commit; the exact message bytes are read back with `cat-file`;
- `install_workflow_scripts` installs nothing, and the bundle generator copies `scripts/` in only
  while it runs, kept out of the bundle by `.git/info/exclude` (slice P7's pattern), so no
  fixture carries the 1.7 MB of scripts; `probe_scripts.py` checks that no decision depends on it;
- right after each generator run the manifest loses its `worktree_root:` line (the harness runs
  each case in a temp root of its own; `assert_local_generation_matches` admits that legacy shape
  and still compares `generation_head:`), and the bundle id and the archive are rewritten to
  match before anything reads them.

`gpt.now()`'s counter restarts at zero for each build, `tempfile.tempdir` points at the scratch
directory, and `local_review_audit` (which `gpt.record_local` calls with the feedback file's absolute
path, recorded in the ledger's `run_ref`) is handed that path relative to the repository root, so no
fixture names the scratch directory. Nothing else is patched. Usage: see build_fixtures.py.
"""
import base64
import contextlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
WT = HERE.parents[3]
sys.path.append(str(WT / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
for entry in (frozen_scripts(), WT / "rust" / "parity", WT / "rust" / "parity" / "adapters"):
    if str(entry) not in sys.path:
        sys.path.insert(0, str(entry))
sys.dont_write_bytecode = True

import parity  # noqa: E402

REAL_GIT = shutil.which("git")
SCRIPTS = ("prepare-ai-review.sh", "workflow_fingerprint.py", "workflow_state.py", "workflow_gate_policy.py",
           "workflow_forge.py", "workflow_backlog.py")
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"
WI = "wi"

GIT_WRAPPER = r"""#!/bin/bash
# Slice P9b's recorder: commit n of a linear history is dated as parity.build_repo dates it.
REAL=@@REAL@@
args=("$@"); i=0; globals=()
while [ $i -lt ${#args[@]} ]; do
  case "${args[$i]}" in
    -C|-c|--git-dir|--work-tree|--namespace) globals+=("${args[$i]}" "${args[$((i+1))]}"); i=$((i+2));;
    -*) globals+=("${args[$i]}"); i=$((i+1));;
    *) break;;
  esac
done
case "${args[$i]}" in
  commit)
    n=$("$REAL" "${globals[@]}" rev-list --count HEAD 2>/dev/null || echo 0)
    stamp="@$((@@EPOCH@@ + n * @@STEP@@)) +0000"
    export GIT_AUTHOR_DATE="$stamp" GIT_COMMITTER_DATE="$stamp";;
  commit-tree|merge|rebase|cherry-pick|revert|am|stash|pull)
    echo "p9b recorder: git ${args[$i]} is not recordable" >&2; exit 99;;
esac
exec "$REAL" "$@"
"""


def prepare(scratch):
    """The hermetic environment of `parity.hermetic_env` with `bin/git` first on PATH."""
    scratch = pathlib.Path(scratch).resolve()
    home, bindir, tmp = scratch / "home", scratch / "bin", scratch / "tmp"
    for d in (home, bindir, tmp):
        d.mkdir(parents=True, exist_ok=True)
    (home / "empty-gitconfig").write_text("")
    wrapper = bindir / "git"
    wrapper.write_text(GIT_WRAPPER.replace("@@REAL@@", REAL_GIT).replace("@@EPOCH@@", str(parity.REPO_EPOCH))
                       .replace("@@STEP@@", str(parity.REPO_STEP)))
    wrapper.chmod(0o755)
    env = parity.hermetic_env(type("C", (), {"env": {}})(), home)
    env["PATH"] = str(bindir) + os.pathsep + env["PATH"]
    env["GIT_CEILING_DIRECTORIES"] = str(scratch)
    os.environ.clear()
    os.environ.update(env)
    return env, tmp


def _run(cwd, *argv, stdin=None, check=True):
    p = subprocess.run(list(argv), cwd=cwd, input=stdin, capture_output=True)
    if check and p.returncode:
        raise SystemExit("%s failed in %s: %s" % (" ".join(argv), cwd, p.stderr.decode(errors="replace")))
    return p.stdout


def _content(blob):
    try:
        return blob.decode("utf-8")
    except UnicodeDecodeError:
        return {"base64": base64.b64encode(blob).decode()}


def strip_worktree_root(root, work_item_id=WI):
    """The manifest without its `worktree_root:` line; the bundle id, wherever an uncommitted text
    file of the item's review directory names it, and the archive follow."""
    import workflow_fingerprint as fp
    item_root = root / ".ai-review" / work_item_id
    current = item_root / "current"
    manifest = current / "MANIFEST.md"
    lines = manifest.read_text().splitlines(keepends=True)
    kept = [line for line in lines if not line.startswith("worktree_root:")]
    if len(kept) == len(lines):
        return
    assert len(kept) == len(lines) - 1, "one worktree_root: line"
    old = fp.compute_bundle_id(current)[0]
    manifest.write_text("".join(kept))
    new = fp.compute_bundle_id(current)[0]
    for path in current.rglob("*"):
        if path.is_file() and not path.is_symlink():
            try:
                text = path.read_text()
            except UnicodeDecodeError:
                continue
            if old in text:
                path.write_text(text.replace(old, new))
    assert fp.compute_bundle_id(current)[0] == new, "the manifest's own bundle_id line is not hashed"
    extras = [n for n in ("AMENDMENT_DIFF.patch", "CHANGES_SINCE_REVIEW.md") if (item_root / n).is_file()]
    archive = item_root / "review-bundle.tar.gz"
    if archive.exists():
        _run(item_root, "tar", "-czf", str(archive), *extras, "current")
        assert fp.compute_archived_bundle_id(archive) == new


@contextlib.contextmanager
def recording(tmp, scripts=False):
    """Every patch of the recorder, undone on exit. With `scripts` the harness installs and commits
    `scripts/` and runs its own generator, as the Python tests do (probe_scripts.py)."""
    import workflow_gate_policy_test as gpt
    import workflow_test_harness as h

    def run_generator(repo, stage, work_item_id):
        scripts = repo.root / "scripts"
        scripts.mkdir()
        exclude = repo.root / ".git" / "info" / "exclude"
        exclude.parent.mkdir(exist_ok=True)
        exclude.write_text("/scripts/\n")
        for name in SCRIPTS:
            shutil.copy(frozen_scripts() / name, scripts / name)
        try:
            p = subprocess.run(["bash", "scripts/prepare-ai-review.sh", h._base_of(repo, work_item_id), stage,
                                work_item_id], cwd=repo.root, capture_output=True, text=True)
            if p.returncode:
                raise AssertionError("prepare-ai-review.sh %s failed:\n%s" % (stage, p.stderr))
        finally:
            shutil.rmtree(scripts)
            exclude.write_text("")
        strip_worktree_root(repo.root, work_item_id)

    import workflow_state as ws
    audit = ws.local_review_audit

    def relative_audit(repo_root, *args, feedback_path, **kwargs):
        return audit(repo_root, *args, feedback_path=os.path.relpath(feedback_path, repo_root), **kwargs)

    with contextlib.ExitStack() as stack:
        stack.enter_context(mock.patch.object(ws, "local_review_audit", relative_audit))
        if not scripts:
            stack.enter_context(mock.patch.object(h, "install_workflow_scripts", lambda repo: None))
            stack.enter_context(mock.patch.object(h, "_run_generator", run_generator))
        stack.enter_context(mock.patch.object(gpt, "_CLOCK", [0]))
        stack.enter_context(mock.patch.object(tempfile, "tempdir", str(tmp)))
        yield


def snapshot(root):
    """The repository as a parity `repo` object: the commits (linear, each dated as `build_repo`
    dates it, regular files only) plus what is uncommitted (`.ai-review/runtime/` left out)."""
    root = pathlib.Path(root)
    branch = _run(root, REAL_GIT, "symbolic-ref", "--short", "HEAD").decode().strip()
    shas = _run(root, REAL_GIT, "rev-list", "--reverse", "--parents", "HEAD").decode().split("\n")
    commits, prev = [], None
    for n, line in enumerate(x for x in shas if x):
        sha, *parents = line.split()
        assert parents == ([prev] if prev else []), ("not linear", sha, parents)
        raw = _run(root, REAL_GIT, "cat-file", "commit", sha)
        header, message = raw.split(b"\n\n", 1)
        stamp = b"%d +0000" % (parity.REPO_EPOCH + n * parity.REPO_STEP)
        for role in (b"author", b"committer"):
            want = role + b" Parity <parity@example.invalid> " + stamp
            assert want in header.split(b"\n"), (sha, header)
        if prev:
            changed = _run(root, REAL_GIT, "diff-tree", "-r", "--no-renames", "--raw", "-z", prev, sha).decode()
        else:
            changed = _run(root, REAL_GIT, "diff-tree", "-r", "--root", "--no-renames", "--raw", "-z", sha).decode()
        parts = [x for x in changed.split("\0") if x]
        if parts and parts[0] == sha:
            parts = parts[1:]
        files = {}
        for meta, path in zip(parts[0::2], parts[1::2]):
            _, mode, _, _, status = meta.split(" ")
            if status == "D":
                files[path] = None
                continue
            assert mode == "100644", (sha, path, mode)
            files[path] = _content(_run(root, REAL_GIT, "cat-file", "blob", f"{sha}:{path}"))
        commits.append({"id": "c%d" % n, "files": files, "message": message.decode("utf-8")})
        prev = sha
    out = _run(root, REAL_GIT, "status", "--porcelain=v1", "-z", "--ignored", "-uall").decode()
    unstaged, untracked, deleted = {}, {}, []
    for entry in sorted(x for x in out.split("\0") if x):
        code, path = entry[:2], entry[3:]
        if path.startswith(".ai-review/") and "/runtime/" in path or "__pycache__" in path:
            continue
        if code == " D":
            deleted.append(path)
            continue
        full = root / path
        assert full.is_file() and not full.is_symlink(), path
        content = _content(full.read_bytes())
        if code in ("??", "!!"):
            untracked[path] = content
        elif code == " M":
            unstaged[path] = content
        else:
            raise SystemExit("unexpected status %r for %s" % (code, path))
    repo = {"default_branch": branch, "commits": commits}
    if unstaged:
        repo["unstaged"] = unstaged
    if untracked:
        repo["untracked"] = untracked
    if deleted:
        repo["deleted"] = deleted
    return repo, prev


def rebuild(spec, dest, env):
    """`parity.build_repo` of `spec` into a fresh `dest`; returns its HEAD."""
    shutil.rmtree(dest, ignore_errors=True)
    dest.mkdir(parents=True)
    env = dict(env, PATH=os.pathsep.join(p for p in env["PATH"].split(os.pathsep) if not p.endswith("/bin")
                                          or (pathlib.Path(p) / "git").resolve() == pathlib.Path(REAL_GIT).resolve()
                                          or not (pathlib.Path(p) / "git").exists()))
    built = parity.build_repo(dest.name, parity.parse_repo(dest.name, spec), str(dest), env)
    return built["head"]
