#!/usr/bin/env python3
"""Write the c25-* cases: the environment that `step` and its worker give to the programs that they start.

    gen_c25_cases.py           write every case.json and input/scene.json
    gen_c25_cases.py --check   exit 1 when the committed ones differ

It never touches expected/: record a new case with `parity.py record`. `adapters/cli_step_wrappers.py` makes the scenes.
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "adapters"))
from gen_c23b_cases import CASES, PYTHON, RUST

START = ["{PYTHON}", "{COMPONENT}/adapters/cli_step_wrappers.py", "scene.json"]
FOUND = {}

LOCALE = 'LC_ALL=${LC_ALL-unset} LC_CTYPE=${LC_CTYPE-unset} LANG=${LANG-unset}'
#: Programs in front of PATH that add their locale to `seen`. Python 3 finds its own and is not one of them.
WATCHED = "\n".join([
    'for name in git workflow-manager; do',
    '  real=$(PATH="$root/bin:$PATH" command -v $name); [ -e bin/$name ] && mv bin/$name bin/real-$name && real=$root/bin/real-$name',
    "  printf '%s\\n' '#!/bin/sh' \"echo \\\"$name: " + LOCALE.replace("$", "\\$") + "\\\" >> $root/seen\" \"exec $real \\\"\\$@\\\"\" > bin/$name",
    "  chmod 755 bin/$name", "done"])
WORKER = f'echo "worker: {LOCALE}" >> "$here/../seen"\nturn; eof\n'
SEEN = {"sh": "LC_ALL=C sort -u seen"}


def text_of(value):
    return json.dumps(value, indent=2, ensure_ascii=False) + "\n"


def case(label, note, runs, common=None, defect=None, under=()):
    """`under` starts the program of each side."""
    name = f"c25-{label}"
    sides = {side: words.index("--") + 1 for side, words in (("python", PYTHON), ("rust", RUST))}
    spec = {"id": name, "kind": "cli", "note": note, "cwd_tree": True, "argv": {
        side: [*START, *words[:sides[side]], *under, *words[sides[side]:]] for side, words in (("python", PYTHON), ("rust", RUST))}}
    if defect:
        spec["defect"] = defect
    scene = {"common": common or {}, "runs": [{"note": note, **run} for note, run in runs.items()]}
    FOUND[name] = {"case.json": text_of(spec), "input/scene.json": text_of(scene)}


def step(env):
    return {"calls": [{"sh": WATCHED}, {"args": ["step", "repo"], "cwd": ".", "env": env}, SEEN]}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    case("locale", "The locale of Git, the Manager and a worker, by the locale of the Controller.", {
        "no variable": step({"LC_ALL": None}),
        "LANG=C": step({"LC_ALL": None, "LANG": "C"}),
        "LC_CTYPE=POSIX before another LANG": step({"LC_ALL": None, "LC_CTYPE": "POSIX", "LANG": "C.UTF-8"}),
        "an empty LC_ALL": step({"LC_ALL": "", "LANG": "C"}),
        "LC_ALL=C": step({"LC_ALL": "C"}),
        "LANG=C.UTF-8": step({"LC_ALL": None, "LANG": "C.UTF-8"}),
        "turned off": step({"LC_ALL": None, "PYTHONCOERCECLOCALE": "0"}),
    }, {"claude": WORKER, "whole": False})
    case("locale-unknown", "A locale that is not installed.", {
        "LANG": step({"LC_ALL": None, "LANG": "xx_YY.UTF-8"}),
    }, {"claude": WORKER, "whole": False}, "DIV-CONTROLLER-UNKNOWN-LOCALE")
    case("file-size", "A limit on the size of files: a write of the Controller fails, and does not end it.", {
        "a text": {"calls": [{"args": ["--version"], "stdout": "file"}]},
    }, under=["/bin/sh", "-c", 'ulimit -f 0; exec "$0" "$@"'])
    case("file-size-worker", "A worker that writes more than its own limit ends by the signal, as everywhere else.", {
        "a step": {"calls": [["step", "repo"], {"sh": "cat seen"}]},
    }, {"claude": '{ (ulimit -f 1; exec dd if=/dev/zero of="$here/big" bs=4096 count=1 2> /dev/null); echo "dd: $?" > "$here/../seen"; } 2> "$here/said"\n'
        # Whether the kernel writes a core file is a setting of the machine.
        "sed 's/ (core dumped)//' \"$here/said\" >&2\nturn; eof\n", "whole": False})
    case("no-repository", "A folder that is no repository and holds the programs of the system. Git's words are "
         "those of an English Git with /usr on the root file system: a translation, or /usr as a mount of its own, reads differently.", {
        "the root": {"calls": [["inspect", "/"], ["explain", "/"], ["step", "/"]]},
        "a folder with programs": {"calls": [["inspect", "/usr"], ["inspect", "/usr/bin"]]},
    })
    case("no-folder", "The working directory is deleted.", {
        "a step": {"calls": [["inspect", "."], ["inspect", "repo"], ["step", "."]]},
    }, under=["/bin/sh", "-c", 'mkdir gone && cd gone && rmdir ../gone; exec "$0" "$@"'])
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
    left = sorted(path.name for path in CASES.glob("c25-*") if path.name not in FOUND)
    print(f"{len(FOUND)} cases, {len(differ)} files {'differ' if args.check else 'written'}, without a source: {left}")
    return 1 if args.check and (differ or left) else 0


if __name__ == "__main__":
    sys.exit(main())
