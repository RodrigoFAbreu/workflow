"""The second part of the stand-in for a release's scripts/workflow_retention.py: `prune` and a fresh report.

`text()` joins it to `m12_engine.py`, whose log, `engine.json` and answers it keeps, into the one file that a
release ships. Two more CALLs are `dry-run`, a prune without `--apply`, and `apply` with the item's id: it
deletes archives/ID. Each `report` after the first is the CALL `report again`: its document is that of the key
"again", or else the first one with the folders in docs/reviews/ and the archives in archives/ as they are now.

    before    two more steps: ["no-room"] lets no file of the process that the file `pid` names grow beyond the
              size that the audit file has now, and ["close-errors"] is ["close"] for its stderr
"""
import copy
import json
import os
import resource
import sys
import time
from pathlib import Path

import m12_engine as first  # not in the joined file, where the names below are its own

AUDIT = "user/.local/state/workflow-manager/retention-audit.jsonl"


def text():
    here = Path(__file__).resolve().parent
    one, two = (here / "m12_engine.py").read_text("utf-8"), Path(__file__).read_text("utf-8")
    end = 'if __name__ == "__main__":'
    imported = next(line for line in two.splitlines(True) if line.startswith("import m12_engine as first"))
    joined = "import types\n\nfirst = types.SimpleNamespace(main=main, step=step)\n"
    return one[:one.rindex(end)] + two.replace(imported, joined, 1)


def step(folder, kind, *args):
    if kind == "no-room":
        while not (folder / "pid").exists():
            time.sleep(0.01)
        pid, size = int((folder / "pid").read_text()), (folder / AUDIT).stat().st_size
        resource.prlimit(pid, resource.RLIMIT_FSIZE, (size, resource.prlimit(pid, resource.RLIMIT_FSIZE)[1]))
    elif kind == "close-errors":
        (folder / "close-stderr").touch()
        while not (folder / "closed-stderr").exists():
            time.sleep(0.01)
    else:
        first.step(folder, kind, *args)


def as_it_is_now(report, root, folder):
    report = copy.deepcopy(report)
    for entry in report["finished"]:
        review = entry["review_folder"]
        review["present"] = review["present"] and (root / "docs/reviews" / entry["work_item_id"]).exists()
    if isinstance(report.get("archives"), list):
        report["archives"] = [a for a in report["archives"] if (folder / "archives" / a["work_item_id"]).exists()]
    return report


def pruned(setup, words, folder, effect):
    apply = "--apply" in words
    ids = [word for word in words[1:words.index("--json")] if word != "--apply"]
    known = {a["work_item_id"]: a for a in setup.get("again", setup["report"]).get("archives", ())}
    if apply and effect:
        for item in ids:
            (folder / "archives" / item).unlink()
    return {"schema_version": 1, "kind": "retention-prune", "mode": "apply" if apply else "dry-run",
            "ttl_days": int(words[words.index("--ttl-days") + 1]), "archives": [known[item] for item in sorted(ids)],
            "result": {"removed": ids if apply else [], "bytes": 0}}


def answer_prune(argv):
    root = Path(argv[argv.index("--repo-root") + 1])
    folder, words = root.parent, argv[:argv.index("--repo-root")]
    log_path = folder / "calls.log"
    earlier = log_path.read_text("utf-8").splitlines() if log_path.exists() else []
    if words[0] == "report":
        name = "report again" if any(line.split(" ")[0] == "report" for line in earlier) else "report"
    else:
        name = f"apply {words[1]}" if "--apply" in words else "dry-run"
    own = Path(__file__).resolve().is_relative_to(root.resolve())
    with open(log_path, "a", encoding="utf-8") as log:
        log.write(" ".join(words) + (" (the repository's own script)" if own else "")
                  + ("" if Path.cwd() == root.resolve() else f" (in {Path.cwd().name})") + "\n")
    setup = json.loads((folder / "engine.json").read_text("utf-8"))
    answer = setup.get("answers", {}).get(name, {})
    for entry in answer.get("before", ()):
        step(folder, *entry)
    if name == "report":
        document = setup["report"]
    elif name == "report again":
        document = setup["again"] if "again" in setup else as_it_is_now(setup["report"], root, folder)
    else:
        document = pruned(setup, words, folder, answer.get("effect", True) and not answer.get("exit"))
    for key, value in answer.get("change", {}).items():
        both = isinstance(value, dict) and isinstance(document.get(key), dict)
        document[key] = document[key] | value if both else value
    sys.stderr.buffer.write(answer.get("stderr", "").encode("latin-1"))
    printed = answer["stdout"].encode("latin-1") if "stdout" in answer else json.dumps(document).encode()
    if not answer.get("exit") or "stdout" in answer:
        sys.stdout.buffer.write(printed)
    sys.stdout.flush()
    sys.stderr.flush()
    if "signal" in answer:
        os.kill(os.getpid(), answer["signal"])
    return answer.get("exit", 0)


def main(argv):
    return answer_prune(argv) if argv[0] in ("report", "prune") else first.main(argv)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
