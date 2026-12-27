"""The Git of a scene for the commands that only read. The scenes with a branch start hundreds of them, and their recording
program (`release_wrappers.py`) is a Python of its own each time, although most of these scenes show none of them.

`install` puts a small shell program before the recording one. It runs a command of READS with the real Git, as the recording
program does: without stdin, and with one line in the place of the error text of a Git that fails. Every other command goes
to the recording program, and so does each one while the file `loud` is there: the scene shows every call then, or has a rule
for one that reads. So a call that a recording shows is never passed over.

In a scene that kills the Controller at its programs one that reads can be such a place, but only while a binding says that a
push is done (`lifecycle_stops.py`). So all are recorded while a binding has an "outcome".
"""
#: The commands that move no branch and do not talk to the remote. The Controller only reads with them.
READS = ("cat-file", "config", "diff", "for-each-ref", "log", "ls-files", "merge-base", "rev-list", "rev-parse", "show", "status")
SHIM = """#!/bin/sh
command= value=
for word; do
    [ -z "$value" ] || { value=; continue; }
    case $word in -C | -c) value=yes ;; *) command=$word; break ;; esac
done
case $command in @READS@) ;; *) exec @RECORDS@ "$@" ;; esac
[ ! -e @ROOT@/loud ] || exec @RECORDS@ "$@"
if [ -e @ROOT@/stops ]; then
    case $(cat @ROOT@/rt/repositories/*/milestones/*.json 2> /dev/null) in *'"outcome"'*) exec @RECORDS@ "$@" ;; esac
fi
unset PWD
exec 3>&1
said=$(@REAL@ "$@" 2>&1 >&3 3>&- < /dev/null)
status=$?
if [ -n "$said" ]; then
    [ $status = 0 ] || said="<stderr of git $command>"
    printf '%s\\n' "$said" >&2
fi
exit $status
"""


def install(root, real, moves, stops=False):
    """`bin/git` of the scene in `root` is the recording program until now, and gets its place in `recording/git`. `moves` are
    the commands that the output of the scene shows: none of them may be one of READS."""
    assert not set(READS) & set(moves), moves
    (root / "recording").mkdir()
    (root / "bin/git").rename(root / "recording/git")
    text = SHIM.replace("@READS@", " | ".join(READS)).replace("@RECORDS@", str(root / "recording/git"))
    path = root / "bin/git"
    path.write_text(text.replace("@ROOT@", str(root)).replace("@REAL@", real), "utf-8")
    path.chmod(0o755)
    if stops:
        (root / "stops").write_text("")


def loud(root, shows_all, rules):
    """From now on every call is recorded when the scene shows all of them, or has a rule for one that reads."""
    found = [rule["at"][1:] for rule in rules if rule["at"][0] == "git"]
    if shows_all or any(not words or set(words) & set(READS) for words in found):
        (root / "loud").write_text("")
    else:
        (root / "loud").unlink(missing_ok=True)
