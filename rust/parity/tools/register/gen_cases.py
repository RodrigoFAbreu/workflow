#!/usr/bin/env python3
"""Write the case.json and input/ of some reg-* cases: streams, folders and names that a caller gives.

    gen_cases.py CASES_FOLDER

It never touches expected/: record a new case with `parity.py record` and `record-rust`.
"""
import copy
import json
import sys
from pathlib import Path

PARITY = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(PARITY))
from parity import store_tree  # noqa: E402

STATE = "docs/ai-workflow/WORKFLOW_STATE.json"


def committed(name):
    return json.loads((PARITY / "cases" / name / "case.json").read_text("utf-8"))


#: Runs a script and prints only the last line of a traceback.
SHORT = next(word for word in committed("reg-protocol-closed-stdout")["argv"]["python"] if "exec(code" in word)

#: Runs the command in a folder whose name is no UTF-8, with the repository of the case in it.
ODD_FOLDER = """top=$(pwd -P); odd=$(printf '.git/r\\377')
git clone -q . "$odd" && cp -R docs "$odd" && cd "$odd" || exit 97
"$@" >"$top/.git/out" 2>"$top/.git/err"; status=$?
cd "$top" || exit 97
for stream in out err; do
  LC_ALL=C sed -e "s|$top|<top>|g" -e 's|"workflow_release": "[0-9.]*"|"workflow_release": <release>|' \\
    ".git/$stream" >".git/$stream-shown"
done
cat .git/out-shown; cat .git/err-shown >&2
exit $status"""

#: Runs the command in `elsewhere`, beside the repository that holds the Python script.
ELSEWHERE = """top=$(pwd -P); scripts=$1; shift
cp -R "$scripts" repo/scripts; cd elsewhere || exit 97
"$@" 2>"$top/err"; status=$?
cd "$top" || exit 97
sed "s|$top|<top>|g" err >&2; rm -r err repo/scripts
exit $status"""


def around(script, argv, *more):
    """Both sides through `sh -c script`."""
    return {side: ["sh", "-c", script, "sh", *more, *words] for side, words in argv.items()}


def commands(script, *args):
    noun = {"workflow_protocol.py": "protocol", "workflow_backlog.py": "backlog", "workflow_retention.py": "retention"}
    return {"python": ["{PYTHON}", "-c", SHORT, "{WF}/scripts/" + script, *args],
            "rust": ["{RUST_TARGET}/workflow", noun[script], *args]}


def case(name, description, argv, defect, **more):
    return {"id": "reg-" + name, "kind": "cli", "description": description, "argv": argv, "cwd_tree": False,
            **more, "defect": defect}


def cases():
    yield case("backlog-closed-stdout", "backlog status without a stdout",
               around('"$@" >&-', commands("workflow_backlog.py", "status")), "DIV-CLOSED-STDERR"), None
    yield case("protocol-readonly-stdout", "protocol describe with a stdout that is open only for reading",
               around('"$@" 1</dev/null', commands("workflow_protocol.py", "describe")), "DIV-UNWRITABLE-STDOUT"), None

    flat = committed("g2-output-flat-closed")
    del flat["env"]["PARITY_G2_STDOUT"]
    argv = {side: copy.copy(words) for side, words in flat["argv"].items()}
    # The note on stderr is about this file.
    old = {".ai-review/current/MANIFEST.md": "previous manifest\n"}
    yield case("g2-closed-stderr", "prepare-review of the flat layout without a stderr",
               around('"$@" 2>&-', argv), "DIV-CLOSED-STDERR",
               **{key: flat[key] for key in ("repo", "normalize", "env")}) | {"cwd_tree": True}, old

    argv = commands("workflow_retention.py", "report")
    argv["python"][3] = argv["python"][3].replace("{WF}", "../repo")
    files = {f"repo/{STATE}": '{"schema_version": 1, "active_work_item_id": null, "work_items": {}}\n',
             "elsewhere/note.txt": "no repository\n"}
    yield case("retention-outside", "retention report started outside the repository", {
        side: ["sh", "-c", ELSEWHERE, "sh", "{WF}/scripts", *words] for side, words in argv.items()},
        "DIV-RETENTION-DEFAULT-ROOT") | {"cwd_tree": True}, files

    repo = json.loads((PARITY / "tools/protocol_p7/fixtures.json").read_text("utf-8"))["impl-2.2"]["repo"]
    yield case("protocol-odd-folder", "protocol next-action in a repository whose path is not UTF-8",
               around(ODD_FOLDER, commands("workflow_protocol.py", "next-action", "--work-item", "wi")),
               "DIV-NONUTF8-REPOSITORY", repo=repo), None


def main():
    directory = Path(sys.argv[1])
    for spec, files in cases():
        folder = directory / spec["id"]
        folder.mkdir(parents=True, exist_ok=True)
        if files and not (folder / "input").exists():
            store_tree(folder / "input", files)
        (folder / "case.json").write_text(json.dumps(spec, indent=2) + "\n", "utf-8")
        print(spec["id"])


if __name__ == "__main__":
    main()
