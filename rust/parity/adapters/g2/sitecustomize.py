"""Use the FG3 traceback convention in the frozen script's Python children."""

import sys
import traceback


def report(cls, exc, tb):
    if not isinstance(exc, Exception):
        return sys.__excepthook__(cls, exc, tb)
    sys.stdout.flush()
    sys.stderr.write("Traceback (most recent call last):\n")
    sys.stderr.write(traceback.format_exception_only(cls, exc)[-1])


sys.excepthook = report
