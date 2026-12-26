"""How the adapters show the environment that a recorded `git` got.

The port gives every Git call one of two fixed sets of settings, `READ` or `CHANGE`; Python gives none. In a log a set of the
port is left out when it is there as a whole, with exactly these names and values. A call without a set, one with
another value, a name less or a name more, and one with the set of the other kind of command are shown as they are, with
a remark, so the case differs. Nothing of Python's side is left out but `GIT_OPTIONAL_LOCKS`, which no log shows: the set
of a read has it, and that is looked at here for each call. The case `c28-git-settings` shows both sets.
"""
import re

LOCKS = "GIT_OPTIONAL_LOCKS"
CHANGE = {"GIT_NO_REPLACE_OBJECTS": "1"}
CONFIG = [("core.fsmonitor", "false"), ("core.hooksPath", "/dev/null"), ("log.showSignature", "false")]
READ = {**CHANGE, LOCKS: "0", "GIT_CONFIG_COUNT": str(len(CONFIG)),
        **{f"GIT_CONFIG_KEY_{i}": key for i, (key, _) in enumerate(CONFIG)},
        **{f"GIT_CONFIG_VALUE_{i}": value for i, (_, value) in enumerate(CONFIG)}}
#: The commands that change a repository, here or elsewhere.
CHANGES = {"add", "checkout", "commit", "fetch", "merge", "push", "switch", "tag", "update-ref"}


def is_port(command):
    """Whether the command of a side starts the port."""
    return not any(part.endswith("py_call.py") for part in command)


def is_setting(name):
    return name in READ or name.startswith(("GIT_CONFIG_COUNT", "GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"))


def subcommand(argv):
    rest = list(argv)
    while len(rest) > 1 and rest[0] in ("-C", "-c"):
        rest = rest[2:]
    return rest[0] if rest else ""


def left(entry, port, isolated=False):
    """The variables of the entry of a log that are shown, and the remark. `isolated`: a call may be of
    the environment for the Workflow's own scripts, which has the set of a change and more settings, the same as on
    Python's side, and always `GIT_ALLOW_PROTOCOL`."""
    env = dict(entry["env"])
    if not port:
        env.pop(LOCKS, None)
        return env, None
    found = {name: value for name, value in env.items() if is_setting(name)}
    others = {name: value for name, value in env.items() if name not in found}
    if isolated and "GIT_ALLOW_PROTOCOL" in env:
        if found.get("GIT_NO_REPLACE_OBJECTS") != "1":
            return env, "without the Git settings"
        return {name: value for name, value in env.items() if name not in (*CHANGE, LOCKS)}, None
    if not found:
        return env, "without the Git settings"
    if found not in (READ, CHANGE):
        return env, "with other Git settings"
    if (found == CHANGE) != (subcommand(entry["argv"]) in CHANGES):
        return env, "with the Git settings of another command"
    return others, None


def line(entry, port, isolated=False, whole=False):
    """The changed variables of an entry as one line, the names that are gone at its end. `whole` leaves nothing out."""
    env, remark = (entry["env"], None) if whole else left(entry, port, isolated)
    words = [f"{name}={value}" for name, value in sorted(env.items())] + [f"-{name}" for name in entry["gone"]]
    return " ".join(words + ([f"({remark})"] if remark else []))


def of_scripts(text, port):
    """The answer of a script of the Workflow that shows its variables in an "env": on the port's side each of them has the
    set of a change, which is left out; a remark says when one has not."""
    if not port:
        return text
    name = "GIT_NO_REPLACE_OBJECTS"
    text, found = re.subn(rf'\\+n +(\\+)"{name}\1": \1"1\1",', "", text)
    shown = len(re.findall(r'\\+"env\\+": \{', text))
    return text if found == shown and name not in text else f"{text} (without the Git settings)"
