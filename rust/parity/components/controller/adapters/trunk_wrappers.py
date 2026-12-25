#!/usr/bin/env python3
"""The scene of the `c15c-*` cases, whole preflights: `branch_wrappers.py` with the records below the
real key of the repository, which follows from its path. More ACTIONs:
    {"discard": true}   the plan goes away: no change and no untracked file is left

`git worktree list -z` needs Git 2.36. Here the older form without `-z` answers it, with its lines
ended as `-z` ends them, so a recording does not depend on the version of Git.
"""
import hashlib
import subprocess
import sys
from pathlib import Path

import branch_wrappers
import release_wrappers
from branch_wrappers import run_gh  # for the recorder


class Scene(branch_wrappers.Scene):
    MODULE = "trunk_wrappers"
    RULES = [{"at": ["git", "worktree", "list", "--porcelain", "-z"], "worktrees": True}]

    @property
    def key(self):
        return hashlib.sha256(str(self.root / "repo/.git").encode("utf-8")).hexdigest()

    @property
    def place(self):
        return {"common_dir": str(self.root / "repo/.git"), "worktree_root": str(self.root / "repo"),
                "remote_url": "../origin.git"}

    def act(self, action):
        if "discard" in action:
            self.git("repo", "checkout", "-q", "--", ".")
            self.git("repo", "clean", "-fdq")
        else:
            super().act(action)

    def copy(self, root):
        """The copy is another repository, so its records move with it."""
        other = super().copy(root)
        records = Path(root) / "runtime/repositories"
        if (records / self.key).is_dir():
            (records / self.key).rename(records / other.key)
            for path in records.rglob("*.json"):
                path.write_text(path.read_text("utf-8").replace(str(self.root), str(root)), "utf-8")
        return other


def answer(plan, rule, program, argv, earlier):
    if "worktrees" not in rule:
        return branch_wrappers.answer(plan, rule, program, argv, earlier)
    ran = subprocess.run([plan["real"], *argv[:-1]], capture_output=True, stdin=subprocess.DEVNULL, timeout=60)
    return ran.stdout.replace(b"\n", b"\0"), b"<stderr of git worktree>\n" if ran.returncode else b"", ran.returncode


if __name__ == "__main__":
    release_wrappers.run_as_script(release_wrappers.main, sys.argv[1:], Scene)
