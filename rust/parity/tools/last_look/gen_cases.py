#!/usr/bin/env python3
"""Generate the last-look cases (`ll-*`): a function that looks again just before it writes,
removes or commits, with something changed between its first and its last look.

Each case takes the arguments and the repository of an existing function case (`base`), edits them
if it must, and runs both sides with a `git` first on the PATH that does the change right before the
N-th git command matching a pattern, or right after it. Both sides make the same git calls in the same order, so the
change comes at the same moment. A change that never came stops the case with SETUP-FAILED and exit
97 (`parity.py record` refuses such a run).

Usage: gen_cases.py CASES_DIR        (writes CASES_DIR/ll-*/case.json)
"""
import json
import shlex
import sys
from pathlib import Path

SETUP_FAILED = "SETUP-FAILED"
CLAIMS = ".git/ai-workflow/checkpoint-claims/*"
CLAIM, GUARD = CLAIMS + ".json", CLAIMS + ".lease"
STATE = "docs/ai-workflow/WORKFLOW_STATE.json"


def changing_git(nth, pattern, change, after=False):
    """The wrapper prefix: before the `nth` git command whose arguments match the `case` pattern
    (`after`: right after it), run `change` (shell, with `$REAL` the real git), once."""
    change = '{ %s; } > /dev/null 2>&1 && : > "$D/done"' % change
    if after:
        change = '"$REAL" "$@"; s=$?; %s; exit $s' % change
    lines = ['case "$*" in %s) echo >> "$D/n"; if [ "$(wc -l < "$D/n")" -eq %d ]; then %s; fi;; esac'
             % (pattern, nth, change),
             'exec "$REAL" "$@"']
    return ('mkdir -p .git/ll && REAL=$(command -v git) && { echo "#!/bin/sh"; echo "REAL=$REAL"; echo "D=$PWD/.git/ll"; '
            'printf "%s\\n" ' + " ".join(shlex.quote(line) for line in lines)
            + '; } > .git/ll/git && chmod +x .git/ll/git && PATH="$PWD/.git/ll:$PATH" && ')


CHECKED = '"$@"; s=$?; [ -f .git/ll/done ] || { echo %s >&2; exit 97; }; exit $s' % SETUP_FAILED


class Gen:
    def __init__(self, cases):
        self.cases = Path(cases)

    def base(self, cid):
        return json.loads((self.cases / cid / "case.json").read_text(encoding="utf-8"))

    def case(self, cid, description, base, nth, pattern, change, edit=None, paths="stdout", after=False):
        spec = self.base(base)
        assert spec["kind"] == "function", base
        if edit:
            edit(spec)
        call = {"op": spec["function"]["rust_op"], "args": spec.get("args", []), "kwargs": spec.get("kwargs", {})}
        wrap = ["sh", "-c", changing_git(nth, pattern, change, after) + CHECKED, "sh"]
        out = {
            "id": "ll-" + cid, "kind": "cli", "description": description,
            "argv": {
                "python": wrap + ["{PYTHON}", "{PARITY}/adapters/py_call.py", "--path", "{WF}/scripts",
                                  "--path", "{PARITY}/adapters", spec["function"]["python"]],
                "rust": wrap + spec["function"]["rust_shim"],
            },
            "stdin": json.dumps(call), "cwd_tree": spec.get("cwd_tree", False), "env": spec.get("env", {}),
            "normalize": [{"name": "tmp-paths", "where": paths + ":re:.*"}] if paths else [], "repo": spec["repo"],
        }
        folder = self.cases / out["id"]
        folder.mkdir(exist_ok=True)
        (folder / "case.json").write_text(json.dumps(out, indent=2, sort_keys=True) + "\n", encoding="utf-8")


TOP = "'rev-parse --show-toplevel'"


def edit(path, before, after):
    """Replace `before` in the file, as another session would."""
    return "sed -i 's/%s/%s/' %s" % (before, after, path)


def cases(g):
    c = g.case
    c("guard-clear-changed", "a malformed guard is replaced after its evidence was compared and before the lock: "
      "nothing is removed", "git5d-clear-malformed-guard-empty-guard-is-cleared", 2, TOP,
      'for f in ' + GUARD + '; do echo other > "$f"; done', paths=None)
    c("adopt-committed-meanwhile", "the checkpoint is committed after the first look at its origin: not adopted",
      "git5e-adopt-claim-adopts-the-local-in-progress-checkpoint", 2, "'rev-list --all'*",
      '"$REAL" commit -q -m meanwhile -- ' + STATE,
      paths="file:.ai-review/runtime/WORKTREE_IDENTITY.json")
    release = "git5e-release-checkpoint-start-restores-a-needs-revalidation-baseline"
    c("release-start-claim-rotated", "the claim gets another owner while its start is taken back: it stays",
      release, 13, TOP, edit(CLAIM, "tok-self", "tok-next"))
    c("release-start-guard-replaced", "the guard gets another lease while the start is taken back: the claim stays",
      release, 13, TOP, edit(GUARD, '"lease_id": "[0-9a-f]*"', '"lease_id": "other"'))
    c("release-start-state-changed", "the state file goes back to HEAD's between the look before the state lock and "
      "the one under it: refused", release, 2, "'show HEAD:'*", '"$REAL" checkout -q HEAD -- ' + STATE, after=True)
    c("recover-claim-gone", "the claim is removed after the evidence was taken: whether its holder is registered "
      "cannot be told, which is not `no`", "git5e-recover-abandoned-guard-claim-decidable-holder-gone-recovers", 3,
      TOP, "rm " + CLAIM, paths=None)
    c("recover-claim-changed-under-guard", "the claim changes between the fresh evidence and the guard: refused",
      "git5e-recover-abandoned-guard-claim-decidable-holder-gone-recovers", 11, TOP,
      edit(CLAIM, "tok-other", "tok-third"), paths=None)


if __name__ == "__main__":
    cases(Gen(sys.argv[1]))
