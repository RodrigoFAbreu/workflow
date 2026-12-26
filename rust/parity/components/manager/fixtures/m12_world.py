#!/usr/bin/env python3
"""The world of an m12-* function case: the world of `m6_world.py`, with repositories that hold an adopted
retention policy and a stand-in for the retention script.

    m12_world.py SHIM    the Rust side: stdin is the request; its kwargs.world is built here

One more step:

    ["repository", FOLDER, {...}]   FOLDER/t is a repository with one commit; the keys, all optional, are
                                    "policy" (its text or its value; null for no file), "adopted" (`ordinary`,
                                    `unattended` or null), "items" (ids with a review folder) and "engine"
                                    (FOLDER/engine.json, `fixtures/m12_engine.py`; the script is FOLDER/engine.py)

Afterwards CALLS holds every calls.log, and WROTE names what changed in `w/`. A first argument
{"generate": NAME} stands for `m12_plans.calls(NAME)`, and its result is recorded in brief.
"""
import contextlib
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parent))
import m12_plans  # noqa: E402
import m6_world  # noqa: E402

HERE = Path(__file__).resolve().parent
POLICY, ADOPTION = ".workflow-manager/retention-policy.json", ".workflow-manager/retention-adoption.json"
CLEANUP = {"schema_version": 1, "mode": "cleanup", "thresholds": {"finished_items": 1}}
_step, _world = m6_world.step, m6_world.world


def digest(policy):
    text = json.dumps(policy, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def adoption(policy, kind):
    found = digest(policy)
    words = "unattended retention" if kind == "unattended" else "retention"
    record = {"schema_version": 1, "sha256": found, "adopted_at": "2000-01-01T00:00:00Z",
              "confirmation": f"Adopt the {words} policy {found[:12]}.", "policy": policy}
    return json.dumps(record, indent=2) + "\n"


def repository(folder, options):
    root = f"{folder}/t"
    m6_world.write(f"{root}/tracked", "a file\n")
    policy = options.get("policy", CLEANUP)
    if policy is not None:
        m6_world.write(f"{root}/{POLICY}", policy if isinstance(policy, str) else json.dumps(policy) + "\n")
    kind = options.get("adopted", "ordinary")
    if kind:
        m6_world.write(f"{root}/{ADOPTION}", adoption(policy, kind))
    _step("repo", root)
    for item in options.get("items", ()):
        m6_world.write(f"{root}/docs/reviews/{item}/notes.md", "notes\n")
        m6_world.write(f"{root}/docs/reviews/{item}/more.md", "more\n")
    m6_world.write(f"{folder}/engine.json", json.dumps(options.get("engine", {})))
    m6_world.write(f"{folder}/engine.py", (HERE / "m12_engine.py").read_bytes())


def step(kind, *args):
    repository(*args) if kind == "repository" else _step(kind, *args)


m6_world.step = step


@contextlib.contextmanager
def world(steps):
    case, logs = os.getcwd(), []
    with _world(steps) as root:
        yield root
        for path in sorted(Path(root).glob("*/calls.log")):
            logs.append(f"=== {path.parent.name}\n{path.read_text('utf-8')}")
    asked = Path(case, "git.log")
    if asked.exists():
        side = os.path.dirname(os.path.dirname(root))
        asked.write_text(asked.read_text("utf-8").replace(root, "{W}").replace(side, "{SIDE}"), "utf-8")
    if logs:
        m6_world.write(f"{case}/CALLS", "".join(logs))


def main(argv):
    request = json.loads(sys.stdin.read())
    first = request["args"][0] if request["args"] else None
    generated = isinstance(first, dict) and "generate" in first
    if generated:
        request["args"][0] = m12_plans.calls(first["generate"])
    with world(request["kwargs"].pop("world", [])) as root:
        done = subprocess.run([argv[0]], input=json.dumps(m6_world.expand(request, root)).encode("utf-8"),
                              stdout=subprocess.PIPE)
    out = done.stdout.replace(root.encode("utf-8"), b"{W}")
    if generated and out.startswith(b"#json\n"):
        found = json.dumps(m12_plans.brief(json.loads(out[6:])), ensure_ascii=False, separators=(",", ":"))
        out = b"#json\n" + found.encode("utf-8")
    sys.stdout.buffer.write(out)
    return done.returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
