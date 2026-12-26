#!/usr/bin/env python3
"""Write the c28-* cases: the differences in `defects/c28.toml`.

    gen_c28_cases.py           write every case.json and its input
    gen_c28_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record` and `parity.py record-rust`.
"""
import argparse
import json
import sys
from pathlib import Path

CASES = Path(__file__).resolve().parent.parent / "cases"
FOUND = {}


def text_of(value):
    return json.dumps(value, indent=1, ensure_ascii=False) + "\n"


def case(label, note, adapter, scene, defect, function="run"):
    """`scene` is the file name and the content of what the adapter gets."""
    name, (file, content) = f"c28-{label}", scene
    start = ["{PYTHON}", f"{{COMPONENT}}/adapters/{adapter}.py", file, "--"]
    python = ["{PYTHON}", "{COMPONENT}/adapters/py_call.py", "--path", "{ORACLE}", "--path", "{COMPONENT}/adapters",
              f"{adapter}.{function}"]
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True, "defect": defect,
            "argv": {"python": [*start, *python], "rust": [*start, "{RUST_TARGET}/workflow-controller-parity-shim"]}}
    FOUND[name] = {"case.json": text_of(spec), f"input/{file}": text_of(content)}


def git_settings():
    """What a Git call gets: one that reads, one that reads quietly and two that change."""
    calls = [{"call": "head_state", "args": ["repo"], "whole": True},
             {"call": "head_state", "args": ["repo"], "options": {"no_optional_locks": True}, "whole": True},
             {"call": "create_and_switch", "args": ["repo", "next"], "whole": True},
             {"call": "fetch_branch", "args": ["repo", "origin", "main"], "whole": True}]
    case("git-settings", "The whole environment of the Git calls of a read, of a quiet read, of a switch and of a fetch.",
         "gitops_wrappers", ("scene.json", {"setup": [], "calls": calls}), "DIV-CONTROLLER-GIT-SETTINGS", "call")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    git_settings()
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
    foreign = sorted(path.name for path in CASES.glob("c28-*") if path.name not in FOUND)
    print("\n".join([*differ, *(f"{name} is not of this generator" for name in foreign)] or ["nothing differs"]))
    return 1 if foreign or (args.check and differ) else 0


if __name__ == "__main__":
    sys.exit(main())
