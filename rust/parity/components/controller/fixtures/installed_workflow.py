#!/usr/bin/env python3
"""`run_command.py` in a folder whose `repo` has the scripts of a real Workflow installed.

    installed_workflow.py ARCHIVE VERSION [OPTION ...] -- COMMAND [ARGUMENT ...]

ARCHIVE holds `scripts/` of the release VERSION. They are written to `repo/scripts`, with the record
of the installation that lists their digests, as the Manager writes it. `repo` is a repository with
one commit, a state file without work items, and `installed.md`, which the cases' stand-in for the
Manager compares. The options and the command are those of `run_command.py`. Afterwards a script that is still as written is deleted, so that a
recording holds only what the command changed or added there.
"""
import hashlib
import json
import os
import subprocess
import sys
import tarfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import run_command  # noqa: E402


def install(repo, archive, version):
    """Writes the release into `repo`: {path: its bytes}."""
    repo.mkdir()
    with tarfile.open(archive) as tar:
        tar.extractall(repo, filter="data")
    written = {path: path.read_bytes() for path in sorted((repo / "scripts").iterdir())}
    record = {"schema_version": 1, "workflow_version": version, "profile": "full", "managed": {
        f"scripts/{path.name}": {"sha256": hashlib.sha256(data).hexdigest()} for path, data in written.items()}}
    (repo / ".workflow-manager").mkdir()
    (repo / ".workflow-manager/installation.json").write_text(json.dumps(record, indent=2) + "\n", "utf-8")
    (repo / "installed.md").write_text("shipped\n", "utf-8")
    state = repo / "docs/ai-workflow/WORKFLOW_STATE.json"
    state.parent.mkdir(parents=True)
    state.write_text(json.dumps({"schema_version": 1, "active_work_item_id": None, "work_items": {}}) + "\n", "utf-8")
    commit(repo)
    return written


def commit(repo):
    """The same commit on every machine: no settings of the user or the system, fixed names and times."""
    when, name, mail = "2000000000 +0000", "shipped", "shipped@example.invalid"
    env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
    for role in ("AUTHOR", "COMMITTER"):
        env |= {f"GIT_{role}_NAME": name, f"GIT_{role}_EMAIL": mail, f"GIT_{role}_DATE": when}
    git = ["git", "-C", str(repo), "-c", "maintenance.auto=false", "-c", "gc.auto=0"]
    for args in (["init", "-q", "--template=", "--object-format=sha1", "-b", "main"], ["add", "-A"],
                 ["commit", "-q", "-m", "installed"]):
        subprocess.run([*git, *args], env=env, check=True)


def main(argv):
    archive, version, *rest = argv
    os.umask(0o022)
    cwd = Path.cwd()
    written = install(cwd / "repo", archive, version)
    status = run_command.main(rest)
    for path, data in written.items():
        # `run_command.py` has made every file of the folder comparable, these too.
        if path.is_file() and path.read_bytes() == run_command.scrubbed(data, cwd):
            path.unlink()
    return status


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
