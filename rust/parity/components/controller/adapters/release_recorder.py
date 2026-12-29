"""The quick part of the recording programs of `release_wrappers.py`, which one case starts hundreds
of times. It writes the call down. When no rule fits, it runs the real Git itself; anything else is
left to `answer` of the wrapper's module. It imports only what Python has loaded anyway.
"""
import marshal
import os
import signal
import sys


def fits(rule, program, argv):
    return rule["at"][0] == program and all(word in argv for word in rule["at"][1:])


def subcommand(argv):
    """The Git command among the arguments, as in `gitops_wrappers.py`."""
    rest = list(argv)
    while rest[:1] == ["--no-optional-locks"] or len(rest) > 1 and rest[0] in ("-C", "-c"):
        rest = rest[1 if rest[0] == "--no-optional-locks" else 2:]
    return rest[0] if rest else ""


def read_log(path):
    """The calls so far. Each is one line, the hex form of its marshalled record."""
    if not os.path.exists(path):
        return []
    with open(path, encoding="ascii") as handle:
        return [marshal.loads(bytes.fromhex(line)) for line in handle]


def real_git(real, argv):
    """Runs Git. When it fails, its own error text, which changes between releases, is hidden. Only the paragraph of
    `git interpret-trailers` reaches it."""
    readable, writable = os.pipe()
    child = os.fork()
    if not child:
        os.dup2(writable, 2)
        if subcommand(argv) != "interpret-trailers":
            os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
        os.execv(real, ["git", *argv])
    os.close(writable)
    with os.fdopen(readable, "rb") as handle:
        err = handle.read()
    status = os.waitstatus_to_exitcode(os.waitpid(child, 0)[1])
    return b"<stderr of git %s>\n" % subcommand(argv).encode() if status and err else err, status


def marks(folder):
    """What tells one state of the files below `folder` from another."""
    found = []
    for place, _, files in os.walk(folder or ""):
        for name in files:
            stat = os.stat(os.path.join(place, name))
            found.append((os.path.join(place, name), stat.st_ino, stat.st_size, stat.st_mtime_ns))
    return sorted(found)


def record(control, program, argv):
    with open(control, "rb") as handle:
        plan = marshal.load(handle)
    earlier = read_log(plan["log"])
    base = plan["env"]
    # The shell that starts this sets it.
    os.environ.pop("PWD", None)
    entry = {"program": program, "argv": argv, "cwd": os.getcwd(),
             "stdin": "null" if os.path.samestat(os.fstat(0), os.stat(os.devnull)) else "other",
             "env": {name: value for name, value in os.environ.items() if base.get(name) != value},
             "gone": sorted(base.keys() - os.environ.keys()), "marks": marks(plan["watch"])}
    with open(plan["log"], "a", encoding="ascii") as handle:
        handle.write(marshal.dumps(entry).hex() + "\n")
    if plan["stop"] == ["before", len(earlier) + 1]:
        os.kill(os.getppid(), signal.SIGKILL)
        return 1
    rule = {}
    for found in plan["on"]:
        count = 1 + sum(fits(found, old["program"], old["argv"]) for old in earlier)
        if fits(found, program, argv) and found.get("nth", count) == count:
            rule = found
            break
    if program == "git" and not rule:
        err, status = real_git(plan["real"], argv)
    else:
        out, err, status = __import__(plan["module"]).answer(plan, rule, program, argv, earlier)
        sys.stdout.buffer.write(out)
        sys.stdout.buffer.flush()
    sys.stderr.buffer.write(err)
    sys.stderr.buffer.flush()
    if plan["stop"] == ["after", len(earlier) + 1]:
        os.kill(os.getppid(), signal.SIGKILL)
    return status
