"""The normalizers of the Controller's cases."""

NORMALIZERS = {
    # An argument that switches `core.fsmonitor` off: recordings hold `false` in a few of Python's own arguments, the
    # port writes the empty value. From Git 2.36 on both mean off. Before that, Git takes a word that is not empty for
    # the name of a program, so `false` started `/bin/false` there, which names no changed file either. Any other
    # value stays as it is and makes a difference.
    "git-fsmonitor-off": r"""core\.fsmonitor=(?:false)?(?=["' \\\],]|$)""",
}
