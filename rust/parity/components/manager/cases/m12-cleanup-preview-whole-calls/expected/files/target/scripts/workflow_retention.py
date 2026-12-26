"""A stand-in for a release's scripts/workflow_retention.py. It keeps a log and answers as it is told.

The folder beside the repository holds `calls.log`, to which each start adds a line, and `engine.json`:
{"report": DOCUMENT, "answers": {CALL: ANSWER}}. A CALL is `report`, or `archive`, `verify` or `remove`
with the item's id. Without an ANSWER the script does what the real one does, in small: `archive` writes
archives/ID, `remove --apply` deletes docs/reviews/ID, and each prints its document. An ANSWER may have

    before    steps done first: ["write", PATH, TEXT], ["remove", PATH], ["link", PATH, TO], ["sleep", SECONDS],
              ["part", PATH] (deletes one file of a folder), ["close"] (run_case.py closes the reader of the
              Manager's stdout) and ["stop"] (SIGINT for the process that the file `pid` names)
    effect    false: change nothing
    change    fields for the printed document; `result` and `verify` are merged
    stdout    this text instead of the document; a character is a byte
    stderr    the same
    exit, signal
"""
import json
import os
import shutil
import signal
import sys
import time
from pathlib import Path


def step(folder, kind, *args):
    if kind == "sleep":
        time.sleep(args[0])
    elif kind == "close":
        (folder / "close-stdout").touch()
        while not (folder / "closed-stdout").exists():
            time.sleep(0.01)
    elif kind == "stop":
        while not (folder / "pid").exists():
            time.sleep(0.01)
        os.kill(int((folder / "pid").read_text()), signal.SIGINT)
        time.sleep(60)  # the Manager ends this
    else:
        path = folder / args[0]
        if kind == "part":
            sorted(path.iterdir())[0].unlink()
        elif kind == "write":
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(args[1], "utf-8")
        else:
            shutil.rmtree(path) if path.is_dir() and not path.is_symlink() else path.unlink()
            if kind == "link":
                path.symlink_to(args[1])


def main(argv):
    root = Path(argv[argv.index("--repo-root") + 1])
    folder = root.parent
    words = argv[:argv.index("--repo-root")]
    name = words[0] if words[0] == "report" else f"{words[0]} {words[1]}"
    if words[0] == "remove" and "--apply" not in words:
        name = f"verify {words[1]}"
    own = Path(__file__).resolve().is_relative_to(root.resolve())
    with open(folder / "calls.log", "a", encoding="utf-8") as log:
        log.write(" ".join("TARGET" if w == os.path.realpath(root) else w for w in argv) + (" (the repository's own script)" if own else "")
                  + ("" if Path.cwd() == root.resolve() else f" (in {Path.cwd().name})") + "\n")
    setup = json.loads((folder / "engine.json").read_text("utf-8"))
    answer = setup.get("answers", {}).get(name, {})
    for entry in answer.get("before", ()):
        step(folder, *entry)
    effect = answer.get("effect", True) and not answer.get("exit")
    if name == "report":
        document = setup["report"]
    else:
        item = words[1]
        review, archive = root / "docs/reviews" / item, folder / "archives" / item
        document = {"schema_version": 1, "work_item_id": item}
        if name.startswith("archive"):
            if effect:
                archive.parent.mkdir(exist_ok=True)
                archive.write_text("".join(f"{p.name}\n" for p in sorted(review.iterdir())), "utf-8")
            document |= {"kind": "retention-archive", "mode": "apply", "result": {"archived": True}}
        elif name.startswith("verify"):
            document |= {"kind": "retention-remove", "mode": "dry-run", "verify": {"matches": True}}
        else:
            if effect:
                shutil.rmtree(review)
            document |= {"kind": "retention-remove", "mode": "apply", "result": {"removed": True}}
    for key, value in answer.get("change", {}).items():
        both = isinstance(value, dict) and isinstance(document.get(key), dict)
        document[key] = document[key] | value if both else value
    sys.stderr.buffer.write(answer.get("stderr", "").encode("latin-1"))
    text = answer["stdout"].encode("latin-1") if "stdout" in answer else json.dumps(document).encode()
    if not answer.get("exit") or "stdout" in answer:
        sys.stdout.buffer.write(text)
    sys.stdout.flush()
    sys.stderr.flush()
    if "signal" in answer:
        os.kill(os.getpid(), answer["signal"])
    return answer.get("exit", 0)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
