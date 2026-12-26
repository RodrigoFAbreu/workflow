#!/usr/bin/env python3
"""Generate the `a2c-generation-recorded-*` cases: `bundle record-generation` run again after the
record. The repositories are those of two committed cases that end in a generation record, one for
the implementation stage and one for post-fix; a case adds the commits that follow it.

Usage: gen_cases.py CASES_DIR        (writes CASES_DIR/a2c-generation-recorded-*/case.json)
"""
import json
import sys
from pathlib import Path

EVIDENCE = ('"$@"; s=$?; { git rev-parse HEAD; git log -1 --format="%T%n%B"; '
            'git diff-tree --no-commit-id --name-status -r HEAD; '
            'git status --porcelain=v1 --untracked-files=no; } > .a2c-git; exit $s')
STAGES = {"implementation": "a2d-rec-approve", "post-fix": "a2d-ing-approve"}
ALREADY = "DIV-OQ2-ALREADY-RECORDED-GENERATION"


def commit(repo, name, path):
    repo["commits"].append({"id": name, "message": name + "\n", "files": {path: "newer\n"}})


def cases(directory):
    def case(name, description, stage, paths, defect=None):
        source = json.loads((directory / STAGES[stage] / "case.json").read_text())
        # Only the commits: nothing is changed or left beside them.
        repo = {key: value for key, value in source["repo"].items() if key not in ("unstaged", "untracked")}
        for number, path in enumerate(paths, 1):
            commit(repo, f"newer-{number}", path)
        step = ["--now", "2026-12-12T00:00:00Z", "bundle", "record-generation", "--stage", stage]
        wrap = ["sh", "-c", EVIDENCE, "sh"]
        out = {
            "id": "a2c-generation-recorded-" + name, "kind": "cli", "description": description,
            "argv": {"python": [*wrap, "{PYTHON}", "{PARITY}/tools/steps/step.py", *step],
                     "rust": [*wrap, "{RUST_TARGET}/workflow", *step]},
            "cwd_tree": False, "env": {}, "normalize": [], "repo": repo,
        }
        if defect:
            out["defect"] = defect
        return out

    yield case("implementation", "HEAD is the implementation record", "implementation", [], ALREADY)
    yield case("post-fix", "HEAD is the post-fix record", "post-fix", [], ALREADY)
    yield case("then-protected", "a commit after the implementation record changes a protected path",
               "implementation", ["impl.txt"])
    yield case("then-excluded", "a commit after the implementation record changes an excluded path",
               "implementation", ["README.md"])
    yield case("then-two", "two commits follow the implementation record, on an excluded and a protected path",
               "implementation", ["README.md", "impl.txt"])
    yield case("post-fix-then-protected", "a commit after the post-fix record changes a protected path",
               "post-fix", ["impl.txt"])


def main():
    directory = Path(sys.argv[1])
    for case in cases(directory):
        folder = directory / case["id"]
        folder.mkdir(exist_ok=True)
        (folder / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n")
        print(case["id"])


if __name__ == "__main__":
    main()
