"""The recording programs of a command of `lifecycle_wrappers.py` that is killed again and again.

A run with "stops": "before" or "after" has a first rule for every `git` and every `gh`. Until the command has a job, each
`gh` and each `git` that moves a branch or talks to the remote is a place to kill the Controller: before the program does
anything, or after it did everything. So is a `git` that only reads while a binding says that a push is done, which the next
write takes away: the first after each of those programs, as nothing changes between two that read. A place is the program,
its arguments, how often the command ran the same before, and the states of the bindings; for one that reads, also the
program before it that does not. Only a program that the Controller itself started is a place. The places in `skip` were used
by the attempts before. It imports only what Python has loaded anyway, until `gh` or a rule of the scene needs more.
"""
import json
import marshal
import os
import signal
import sys
import time

import release_recorder

#: The Git commands between which a binding is written.
MOVES = ("push", "fetch", "ls-remote", "switch", "checkout", "branch", "merge", "update-ref", "pull")


def parent(pid):
    with open(f"/proc/{pid}/stat", encoding="utf-8", errors="replace") as handle:
        return int(handle.read().rpartition(")")[2].split()[1])


def controller(plan):
    """The command of the scene, when it is the parent of this program; None when a program between them started this one."""
    path = os.path.join(plan["root"], "controller.pid")
    above, pid = [], os.getppid()
    while pid > 1:
        above.append(pid)
        pid = parent(pid)
    # The scene writes the number just after it started the command.
    for _ in range(1000):
        try:
            with open(path, encoding="ascii") as handle:
                found = int(handle.read())
            if found in above:
                return found if found == above[0] else None
        except (OSError, ValueError):
            pass
        time.sleep(0.02)
    with open(os.path.join(plan["root"], "failed"), "w", encoding="utf-8") as handle:
        handle.write(f"the command of the scene is not above {os.getpid()}: {above}\n")
    return None


def send(plan, name):
    pid = controller(plan)
    if pid is not None:
        os.kill(pid, getattr(signal, "SIG" + name))


def bindings(root):
    found = []
    top = os.path.join(root, "rt", "repositories")
    for place, _, files in os.walk(top):
        for name in sorted(files):
            if name.endswith(".json") and os.path.basename(place) == "milestones":
                with open(os.path.join(place, name), encoding="utf-8") as handle:
                    record = json.load(handle)
                push = (record.get("last_observation") or {}).get("push") or {}
                found.append([record["work_item_id"], record["state"], bool(push.get("intent")), bool(push.get("outcome"))])
    return sorted(found)


def moves(program, argv):
    return program == "gh" or release_recorder.subcommand(argv) in MOVES


def jobs(root):
    folder = os.path.join(root, "rt", "jobs")
    return len(os.listdir(folder)) if os.path.isdir(folder) else 0


def real(plan, program, argv, earlier):
    rules = [rule for rule in plan["on"] if "every" not in rule]
    rule = {}
    for found in rules:
        count = 1 + sum(release_recorder.fits(found, old["program"], old["argv"]) for old in earlier)
        if release_recorder.fits(found, program, argv) and found.get("nth", count) == count:
            rule = found
            break
    if "signal" in rule:
        send(plan, rule["signal"])
    if program == "git" and not rule:
        sys.stdout.flush()
        err, status = release_recorder.real_git(plan["real"], argv)
        return b"", err, status
    import trunk_wrappers
    return trunk_wrappers.answer({**plan, "module": "trunk_wrappers"}, rule, program, argv, earlier)


def answer(plan, rule, program, argv, earlier):
    kill = plan.get("kill")
    place = None
    if kill and "every" in rule and jobs(plan["root"]) == kill["jobs"]:
        states = bindings(plan["root"])
        same = sum(old["program"] == program and old["argv"] == argv for old in earlier)
        place = [program, argv, same, states]
        if moves(program, argv):
            used = place in kill["skip"]
        else:
            place.append(next(([n, old["argv"]] for n, old in reversed(list(enumerate(
                old for old in earlier if moves(old["program"], old["argv"]))))), None))
            used = not any(state[3] for state in states) or any(old[3:] == place[3:] for old in kill["skip"])
        place = None if used or controller(plan) is None else place
    if place and kill["where"] == "before":
        out, err, status = b"", b"", 1
    else:
        out, err, status = real(plan, program, argv, earlier)
    if place:
        with open(os.path.join(plan["root"], "kills"), "a", encoding="utf-8") as handle:
            handle.write(json.dumps(place) + "\n")
        send(plan, "KILL")
    return out, err, status
