#!/usr/bin/env python3
"""Write the c41-* cases.

    gen_c41_cases.py            write every case.json and its input
    gen_c41_cases.py --check    exit 1 when the committed ones differ

It never touches expected/.
"""
import json
import sys
from pathlib import Path

CASES = Path(__file__).resolve().parent.parent / "cases"
FOUND = {}


def case(name, note, wrapper, function, scene, file="scene.json"):
    start = ["{PYTHON}", "{COMPONENT}/adapters/%s.py" % wrapper, file, "--"]
    ways = ["{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path", "{COMPONENT}/adapters", f"{wrapper}.{function}"]
    argv = {"python": start + ways, "rust": start + ["{RUST_TARGET}/workflow-controller-parity-shim"]}
    FOUND[f"{name}/case.json"] = json.dumps({"id": name, "kind": "cli", "note": note, "cwd_tree": True, "argv": argv}, indent=2) + "\n"
    FOUND[f"{name}/input/{file}"] = json.dumps(scene, indent=1) + "\n"


# ---- what a landed clone still holds
BASE, TIP = "cffcbf3aea75a450a4c020d98743c10e7696ba48", "c8fb211d13cceb47f53688152a3e3d5954a24a25"
TAG = "printf 'Signature: 8a477f597d28d172789f06886806bc55\\n' >"
LEFT = {
    "nothing": "true",
    "a branch at another commit": "git branch other HEAD~1",
    "a tag at another commit": "git tag old HEAD~1",
    "a branch at the tip": "git branch same",
    "a stash": "echo c > src.txt && git stash -q",
    "a path that the index does not watch": "git update-index --skip-worktree src.txt && echo c > src.txt",
    "a path that the index does not watch, unchanged": "git update-index --assume-unchanged src.txt",
    "a rule of the worker": "echo '*.log' > .git/info/exclude && echo x > a.log && mkdir d && echo x > d/b.log",
    "a rule of the worker in a file that is ignored too": "mkdir d && printf '*\\n' > d/.gitignore && echo x > d/a",
    "a rule of the base": "mkdir ign && echo x > ign/f",
    "a tagged folder": f"mkdir cache && {TAG} cache/CACHEDIR.TAG && echo '*' > cache/.gitignore && echo x > cache/a",
    "a tagged folder that git holds a path of": f"mkdir cache && {TAG} cache/CACHEDIR.TAG && echo '*' > cache/.gitignore && echo x > cache/a && echo x > .git/info/other",
    "a tag that is a link": "mkdir cache && ln -s ../src.txt cache/CACHEDIR.TAG && echo '*' > cache/.gitignore && echo x > cache/a",
    "a settings file of the clone": "echo '*.log' > ../rules && git config core.excludesFile \"$PWD/../rules\" && echo x > a.log",
    "several": "git tag old HEAD~1 && git update-index --skip-worktree src.txt && echo c > src.txt && echo '*.log' > .git/info/exclude && echo x > a.log",
}


def kept_clones():
    calls = [["sh", "git init -q --initial-branch=trunk t/m && cd t/m && echo one > src.txt && echo ign/ > .gitignore && git add -A && git commit -q -m init"]]
    for number, (why, lines) in enumerate(LEFT.items(), 1):
        s = f"s{number}"
        record = {"schema_version": 1, "job_id": "job1", "status": "COMPLETED", "work_item_id": "item-1", "target_repo": f"$root/{s}/m",
                  "event_seq": 4, "updated_at": "2026-01-01T00:00:00Z", "usage": {"accounting": "pending"},
                  "codex_worker": {"clone": {"clone": s}, "implementer": True,
                                   "landing": {"outcome": "started", "base": BASE, "tip": TIP, "branch": "trunk"}}}
        calls += [
            ["sh", f"echo '{why}'; cp -r t {s}"],
            ["prepare", s, f"$root/{s}/m", f"$root/{s}/rt", "job1", BASE],
            ["sh", f"cd {s}/rt/worker/job1/tree && echo w > work.txt && git add work.txt && git commit -q -m work"],
            ["sh", f"cd {s}/m && git fetch -q --no-tags ../rt/worker/job1/tree trunk:refs/controller/landing/job1 && git merge -q --ff-only refs/controller/landing/job1"],
            ["sh", f"cd {s}/rt/worker/job1/tree && {lines}"],
            ["reconcile", f"$root/{s}/m", f"$root/{s}/rt", record, {}],
            ["show", f"$root/{s}/rt", "job1"],
            ["sh", f"cd {s} && ls rt/worker rt/worker/job1 2>&1 | sort"],
        ]
    return {"op": "jobcodex.run", "calls": calls}


case("c41-kept-clone", "What keeps the clone of a landed worker, and what the record says of it.", "job_codex_wrappers", "run", kept_clones())

# ---- the commands of a rerun, in a real shell
SHELL = [("reads its input", [], "cat; echo end; test -z \"$(cat)\""), ("lists its variables", [], "set | grep -c '^__ft2n' ; env | grep -c __ft"),
         ("names the word", [], "echo \"[$__ft2n]\"; false"), ("looks at the shell", [], "tr '\\0' ' ' < /proc/$PPID/cmdline | grep -c aaaaaaaa; true"),
         ("the setup reads", ["read X"], "echo \"[$X]\""), ("ends the shell", [], "exit 0"), ("a syntax error", [], "if"), ("passes", ["P=1"], "test $P = 1")]


def reruns():
    snapshot = {"head": "h", "status": "", "refs": "r", "config": "c", "feedback": None, "state_identity": None, "files": {"a.txt": [1, "d1"]}}
    calls = [["sh", "git init -q -b main repo; cd repo; echo hello > a.txt; mkdir -p docs; printf '## Functional review checklist\\n\\n**A. one.** x\\n' > docs/ACTIVE_MILESTONE.md; git add -A; git commit -q -m one; mkdir ../rt"],
             ["capture_candidate", "c", "$root/repo", "HEAD", "main"], ["host_script", ["P=1", "Q=2"], "test $P = 1", "n"], ["host_script", [], "", ""]]
    for number, (_, setup, body) in enumerate(SHELL):
        entry = {"flow_id": "flow-1", "status": "failed", "summary": "said", "reason": "environment", "log_path": "/l/1", "log_digest": "0" * 64}
        calls.append(["host_rerun", "c", {
            "flows": [["flow-1", "1", f"Do.\n\n```host-rerun\n{body}\n```"]], "entries": [entry], "setup": setup, "runtime_root": "$root/rt",
            "job_id": f"s{number}", "timeout_seconds": 600, "runs": [{"exit": 0}, {"shell": True}], "snapshots": [snapshot], "clock": [0],
            "nonces": ["a" * 32, "b" * 32, "c" * 32, "d" * 32]}])
    return {"env": {"PATH": "$root/bin:/usr/bin:/bin"}, "files": [{"fake": "unshare"}], "calls": calls}


case("c41-host-script", "What a command of a rerun sees of the shell that starts it.", "functional_run_wrappers", "run", reruns(), "calls.json")

# ---- the settings of the caller's environment
def settings():
    text = "subject\n\nWorkflow-Work-Item= wi-1\nA: b\n"
    one = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "trailer.separators", "GIT_CONFIG_VALUE_0": "=:"}
    watch = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "core.fsmonitor", "GIT_CONFIG_VALUE_0": "$root/started"}
    words = {"GIT_CONFIG_PARAMETERS": "'trailer.separators'=':='"}
    return {"setup": [{"message": "repo", "as": "one", "text": "subject\n\nA: b\nC: d\n"}, {"message": "repo", "as": "two", "text": text}],
            "calls": [{"call": "commit_trailers", "args": ["$root/repo", name], "env": env} for name in ("$one", "$two") for env in ({}, one, words, watch)]}


case("c41-environment", "The settings that a caller gives Git in its environment.", "evidence_wrappers", "call", settings())


def main():
    differ = [rel for rel, text in FOUND.items() if not (CASES / rel).is_file() or (CASES / rel).read_text() != text]
    if "--check" in sys.argv[1:]:
        print("".join(f"differs: {rel}\n" for rel in differ), end="")
        return 1 if differ else 0
    for rel in differ:
        (CASES / rel).parent.mkdir(parents=True, exist_ok=True)
        (CASES / rel).write_text(FOUND[rel])
    return 0


if __name__ == "__main__":
    sys.exit(main())
