#!/usr/bin/env python3
"""Write the c24i-* cases: a Ctrl-C while the Controller lands the commits of a worker of Codex, and the resume after it.

    gen_c24i_cases.py           write every case
    gen_c24i_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. The scenes are those of
`adapters/job_step_wrappers.py`.

The landing gives Git a fixed PATH and no hooks, so no stand-in for Git can tell when a command runs. So each command stops at an
exact point, where the Controller alone gets the signal: the fetch where it reads the configuration of
the clone, the merge in the filter of the changed file or at the lock of the branch, the look after the merge where it
reads the configuration of the managed repository, and the deletion of the ref at the lock of the ref. A command that is
stopped so never ends by itself in the time that the Controller gives it after the signal: both sides kill it there. In two
runs Git gets the signal too, as it does in a terminal.
"""
import argparse
import json
import sys
from pathlib import Path

COMPONENT = Path(__file__).resolve().parent.parent
CASES = COMPONENT / "cases"
#: {case: {relative path: text}}
FOUND = {}

COMMAND = "---\ndescription: do it\nargument-hint: \"<item>\"\nstate_writer: true\n---\nDo it: $ARGUMENTS\n"
#: What is in the managed repository: commits, every ref, the index, the changes, the locks, and the worker's folder.
LOOK = r"""cd repo
echo "on $(git symbolic-ref HEAD): $(git log --format=%s | tr '\n' '|')"
git for-each-ref --format='ref %(refname) %(objectname)'
echo "index $(git ls-files -s | git hash-object --stdin), src.txt $(tr '\n' ' ' < src.txt 2>&1)"
git status --porcelain=v1 --untracked-files=all
echo "locks: $(find .git -name '*.lock' | LC_ALL=C sort | tr '\n' ' ')"
cd ..
for one in rt/worker/*; do [ ! -e "$one" ] || echo "worker: $(ls -A "$one" | tr '\n' ' ')"; done
true
"""
#: `$1` is the point, or what waits for it beside Git. Everything ends when `work/go` is there, and not much later when it
#: never is.
STOP = r"""here=${0%/*} git=$PPID; side=$(cat "$here/side" 2>/dev/null); cd "$here/../repo/.git"
ref=refs/controller/landing/$job
# soon WORD...: waits until the command succeeds.
soon() { n=0; until "$@" || [ -e "$here/go" ] || [ $n -ge 3000 ]; do n=$((n + 1)); sleep 0.01; done; }
gone() { [ ! -e "$1" ]; }
# The Controller has started the command, but may not wait for it yet.
ctrl_c() { sleep 0.3; kill -INT "$@"; }
# later POINT: a process of its own, without the pipes of Git, which else waits for their end.
later() { timeout 60 sh "$0" "$1" > /dev/null 2>&1 < /dev/null & }
# A pipe in place of a configuration: the next Git that reads it waits until the other end is closed.
pipe() { mv config kept; mkfifo config; }
# started WORD: waits until the Controller has started the Git command.
started() { soon runs "$1"; sleep 0.3; }
runs() { side=$(cat "$here/side" 2>/dev/null) && pgrep -P "$side" -f "$1"; }
# at_pipe WORD: a guard of the machine may open a new file too, so only the command itself counts.
at_pipe() { started "$1"; exec 9> config; sleep 0.3; mv kept config; }
case $1 in
pipe) cd "$here/twin"; pipe; exit ;;
at-fetch) cd "$here/twin"; at_pipe "fetch --no-tags"; ctrl_c $side; soon false; exit ;;
at-fetch-both) cd "$here/twin"; at_pipe "fetch --no-tags"; ctrl_c $side $(pgrep -P $side -x git); soon false; exit ;;
at-branch) soon gone index.lock; soon [ -e HEAD.lock ]; ctrl_c $side; exit ;;
at-look) at_pipe symbolic-ref; ctrl_c $side; soon false; exit ;;
at-delete) started "update-ref -d"; ctrl_c $side; exit ;;
merge) ctrl_c $side; soon false; exit 1 ;;
merge-both) ctrl_c $side $git; soon false; exit 1 ;;
branch) : > refs/heads/main.lock; later at-branch ;;
look) pipe; later at-look ;;
delete) mkdir -p "${ref%/*}"; : > $ref.lock; later at-delete ;;
merge-delete) mkdir -p "${ref%/*}"; : > $ref.lock; later at-delete; ctrl_c $side; soon false; exit 1 ;;
esac
cat
"""
#: The locks that a program holds, and those that a killed Git leaves behind.
RELEASE = "touch work/go; find repo/.git -name '*.lock' -delete"
CODEX = {"harness": "codex", "model": "gpt-6.1-sol", "effort": "high"}


def text_of(value):
    return json.dumps(value, indent=1, ensure_ascii=False) + "\n"


def case(label, note, runs):
    name = f"c24i-{label}"
    assert name not in FOUND, name
    wrapper = ["{PYTHON}", "{COMPONENT}/adapters/job_step_wrappers.py", "scene.json", "--"]
    python = ["{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path", "{COMPONENT}/adapters",
              "job_step_wrappers.run"]
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True,
            "argv": {"python": [*wrapper, *python], "rust": [*wrapper, "{RUST_TARGET}/workflow-controller-parity-shim"]}}
    FOUND[name] = {"case.json": text_of(spec), "input/scene.json": text_of({"common": {}, "runs": runs})}


def run(note, point):
    """A step whose landing gets the Ctrl-C at the point, what it leaves, and the resume by another Controller."""
    if point.startswith("fetch"):
        # The managed repository says that the clone is at another place, whose configuration is a pipe.
        config = ('git init -q --bare ../work/twin; sh $root/work/stop pipe; '
                  'git config url.$root/work/twin.insteadOf "$root/rt/worker/$job/tree"; '
                  f"timeout 60 sh $root/work/stop at-{point} > /dev/null 2>&1 < /dev/null &")
    else:
        config = (f'git config filter.stop.smudge "sh $root/work/stop {point}"; '
                  'echo "src.txt filter=stop" > .git/info/attributes')
    return {"note": note, "asks": "checkpoint",
            "given": {"routes": {"schema_version": 1, "roles": {"milestone-implement": CODEX}}, "admit": "$root/p/bin/codex",
                      "ctrl_c": True, "run": {"run_id": "run-1", "command": "run", "max_steps": 3},
                      "calls": [["step"], ["sh", LOOK]]},
            "sh": "cd repo && git add -A && git commit -q -m commands",
            # A lock is waited for longer than any side runs.
            "late": f"cd repo; git config core.filesRefLockTimeout 90000; {config}",
            "then": [["sh", RELEASE], ["resume"]], "look": LOOK,
            "files": {"repo/.claude/commands/milestone-implement.md": COMMAND, "work/stop": STOP}}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    case("landing-fetch", "A Ctrl-C while the commits of a worker of Codex are fetched.", [
        run("while the clone answers", "fetch"), run("while the clone answers, and Git gets it too", "fetch-both")])
    case("landing-merge", "A Ctrl-C while the commits of a worker of Codex are merged: the ref of the fetched ones goes.", [
        run("while the files are written", "merge"), run("while the files are written, and Git gets it too", "merge-both"),
        run("when the files are written and the branch is not moved", "branch"),
        run("when the branch is moved, at the look at what the merge did", "look")])
    case("landing-delete", "A Ctrl-C while the ref of the fetched commits is deleted: the resume finds the landed commits "
         "and deletes it.", [
             run("after the merge", "delete"), run("after a Ctrl-C in the merge, a second one", "merge-delete")])
    differ = []
    for name, files in FOUND.items():
        for relative, text in files.items():
            path = CASES / name / relative
            if path.is_file() and path.read_text("utf-8") == text:
                continue
            differ.append(f"{name}/{relative}")
            if not args.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, "utf-8")
    left = sorted(path.name for path in CASES.glob("c24i-*") if path.name not in FOUND)
    print(f"{len(FOUND)} cases, {len(differ)} files {'differ' if args.check else 'written'}, without a source: {left}")
    return 1 if args.check and (differ or left) else 0


if __name__ == "__main__":
    sys.exit(main())
