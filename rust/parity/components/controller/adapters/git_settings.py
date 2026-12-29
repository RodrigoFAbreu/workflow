"""The environment of a recorded `git`, as the logs of the adapters show it.

Of the variables of Git, a log has those of `SHOWN`: where a call works, what it may use and who commits. The environment
has tests of its own.

The settings of a call stand in its options (Python) or in variables (the port). `settled` takes both together as one set
and leaves it out only when it is the whole set that the side has to give to that command. A call with a setting less or
one more shows its whole set, so the two logs differ.
"""
import re

#: Without these, Git 2.56.1 tidies a repository in the background after a commit or a fetch, and a scene that copies,
#: lists or removes it meets the lock file. A script that needs the tidying unsets GIT_CONFIG_COUNT.
NO_TIDYING = {"GIT_CONFIG_COUNT": "2", "GIT_CONFIG_KEY_0": "maintenance.auto", "GIT_CONFIG_VALUE_0": "false",
              "GIT_CONFIG_KEY_1": "gc.auto", "GIT_CONFIG_VALUE_1": "0"}

SHOWN = ("GIT_ALLOW_PROTOCOL", "GIT_AUTHOR_", "GIT_CEILING_DIRECTORIES", "GIT_COMMITTER_", "GIT_CONFIG_GLOBAL",
         "GIT_CONFIG_NOSYSTEM", "GIT_DIR", "GIT_INDEX_FILE", "GIT_LITERAL_PATHSPECS", "GIT_SSH_COMMAND", "GIT_TERMINAL_PROMPT",
         "GIT_WORK_TREE")
#: What the Workflow's own scripts get has a configuration too.
OF_SCRIPTS = (*SHOWN, "GIT_CONFIG_")


#: The commands to which Python gives the options of a read (`host_programs.READING`).
READING = {"cat-file", "check-ref-format", "diff", "diff-files", "diff-index", "diff-tree", "for-each-ref", "log", "ls-files",
           "ls-tree", "merge-base", "rev-list", "rev-parse", "show", "show-ref", "status"}
#: The commands that change a repository, here or elsewhere. The port takes every other command for a read.
CHANGES = {"add", "checkout", "commit", "fetch", "merge", "push", "switch", "tag", "update-ref"}

NO_LOCKS = "optional-locks=off"
CHANGE = {"replace-objects=off"}
READ = CHANGE | {NO_LOCKS, "core.fsmonitor=", "core.hooksPath=/dev/null", "log.showSignature=false"}


#: The options of a read as Python writes them into the text of an error that quotes the whole command.
_QUOTED_READ = ("'--no-optional-locks', '-c', 'core.fsmonitor=', '-c', 'core.hooksPath=/dev/null', "
                "'-c', 'log.showSignature=false', ")


def of_answer(text, port):
    """An answer as a log shows it: the whole set of a read is left out of a command that an error of Python quotes.
    The port quotes the arguments without settings. The calls themselves are in the log, each with its own set."""
    return text if port else text.replace(_QUOTED_READ, "")


def without_read_options(argv):
    """The arguments without the options of a read that only Python writes there, for a log that shows no settings."""
    options = ["--no-optional-locks", "-c", "core.fsmonitor=", "-c", "core.hooksPath=/dev/null", "-c",
               "log.showSignature=false"]
    return argv[len(options):] if argv[:len(options)] == options else argv


def is_port(command):
    """Whether the command of a side starts the port."""
    return not any(part.endswith("py_call.py") for part in command)


def subcommand(argv):
    """The Git command among the arguments: the first that is no option of `git` itself."""
    rest = list(argv)
    while rest:
        if rest[0] == "--no-optional-locks":
            rest = rest[1:]
        elif rest[0] in ("-C", "-c") and len(rest) > 1:
            rest = rest[2:]
        else:
            return rest[0]
    return ""


def setting(key, value):
    # `false` and the empty value both switch `core.fsmonitor` off, from Git 2.36 on. An older Git takes either word
    # that is not empty for the name of a program, which is why both programs give the empty one to their reads.
    if key == "core.fsmonitor" and value == "false":
        value = ""
    return f"{key}={value}"


def effective(argv, env):
    """The settings that the options before the command and the changed variables give, and the arguments without
    those options."""
    found, rest = [], list(argv)
    while rest:
        if rest[0] == "--no-optional-locks":
            found.append(NO_LOCKS)
            rest = rest[1:]
        elif rest[0] == "-c" and len(rest) > 1:
            found.append(setting(*rest[1].partition("=")[::2]))
            rest = rest[2:]
        else:
            break
    if "GIT_OPTIONAL_LOCKS" in env:
        value = env["GIT_OPTIONAL_LOCKS"]
        found.append(NO_LOCKS if value == "0" else f"optional-locks={value}")
    if "GIT_NO_REPLACE_OBJECTS" in env:
        value = env["GIT_NO_REPLACE_OBJECTS"]
        found.append("replace-objects=off" if value == "1" else f"replace-objects={value}")
    given = env.get("GIT_CONFIG_PARAMETERS", "")
    words = re.findall(r"'([^']*)'", given)
    if given != " ".join(f"'{word}'" for word in words):
        found.append(f"GIT_CONFIG_PARAMETERS={given}")
    found += [setting(*word.partition("=")[::2]) for word in words]
    count = env.get("GIT_CONFIG_COUNT", "")
    for i in range(int(count) if count.isdigit() else 0):
        found.append(setting(env.get(f"GIT_CONFIG_KEY_{i}", "?"), env.get(f"GIT_CONFIG_VALUE_{i}", "?")))
    return found, rest


def settled(entry, port):
    """The arguments of a recorded call of the Controller as a log shows them, and the remark that follows them."""
    found, rest = effective(entry["argv"], entry["env"])
    kinds = set(found)
    command = subcommand(rest)
    if port:
        whole = kinds == (CHANGE if command in CHANGES else READ)
    elif command == "check-ref-format":  # the policy's check of a name starts without them, and reads no object
        whole = kinds in (READ, CHANGE)
    elif command in READING:
        whole = kinds == READ
    else:  # some runners of Python take no optional lock for any command
        whole = kinds - {NO_LOCKS} == CHANGE
    if whole:
        return rest, ""
    return entry["argv"], f" (Git settings: {' '.join(sorted(found)) or 'none'})"


def is_shown(name, among=SHOWN):
    return name.startswith(among) or not name.startswith("GIT_")


def line(entry, among=SHOWN):
    """The changed variables of an entry as one line, the names that are gone at its end."""
    words = [f"{name}={value}" for name, value in sorted(entry["env"].items()) if is_shown(name, among)]
    return " ".join(words + [f"-{name}" for name in entry["gone"] if is_shown(name, among)])


def of_scripts(text):
    """The answer of a script of the Workflow that shows its variables in an "env"."""
    return re.sub(r'\\+n +(\\+)"(GIT_\w+)\1": \1"[^"\\]*\1",', lambda it: it[0] if is_shown(it[2], OF_SCRIPTS) else "", text)
