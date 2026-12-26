"""The environment of a recorded `git`, as the logs of the adapters show it.

Of the variables of Git, a log has those of `SHOWN`: where a call works, what it may use and who commits. The environment
has tests of its own.
"""
import re

SHOWN = ("GIT_ALLOW_PROTOCOL", "GIT_AUTHOR_", "GIT_CEILING_DIRECTORIES", "GIT_COMMITTER_", "GIT_CONFIG_GLOBAL",
         "GIT_CONFIG_NOSYSTEM", "GIT_DIR", "GIT_INDEX_FILE", "GIT_LITERAL_PATHSPECS", "GIT_SSH_COMMAND", "GIT_TERMINAL_PROMPT",
         "GIT_WORK_TREE")
#: What the Workflow's own scripts get has a configuration too.
OF_SCRIPTS = (*SHOWN, "GIT_CONFIG_")


def is_shown(name, among=SHOWN):
    return name.startswith(among) or not name.startswith("GIT_")


def line(entry, among=SHOWN):
    """The changed variables of an entry as one line, the names that are gone at its end."""
    words = [f"{name}={value}" for name, value in sorted(entry["env"].items()) if is_shown(name, among)]
    return " ".join(words + [f"-{name}" for name in entry["gone"] if is_shown(name, among)])


def of_scripts(text):
    """The answer of a script of the Workflow that shows its variables in an "env"."""
    return re.sub(r'\\+n +(\\+)"(GIT_\w+)\1": \1"[^"\\]*\1",', lambda it: it[0] if is_shown(it[2], OF_SCRIPTS) else "", text)
