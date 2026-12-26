"""How an adapter ends when its scene, not the program under test, fails.

What the program under test does is a result: an adapter tells it in its output and ends with 0. A setup step or an own
check of the scene that fails is none. The adapter then ends with FAILED, which `parity.py` never records and which no
recording holds, and says why behind the mark SETUP-FAILED, with a word of this run alone: two sides that break in the
same way do not agree, in `both` either.
"""
import os
import sys
import traceback

#: `parity.SETUP_FAILED_EXIT`.
FAILED = 97


def report(why):
    text = f"SETUP-FAILED {os.urandom(8).hex()}: {why}\n"
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.write(text)
            stream.flush()
        except (OSError, ValueError, AttributeError):
            pass                        # a case can leave an adapter without that stream


def run(main, *args, results=(0,), **options):
    """Ends the process with what `main(*args, **options)` returns, if that is one of `results`."""
    try:
        try:
            code = main(*args, **options) or 0
        except SystemExit as stop:
            if isinstance(stop.code, str):
                report(stop.code)
                sys.exit(FAILED)
            code = stop.code or 0
    except Exception:  # noqa: BLE001 -- the adapter itself failed
        report(traceback.format_exc())
        sys.exit(FAILED)
    if code not in results:
        report(f"the adapter ended with {code}")
        sys.exit(FAILED)
    sys.exit(code)
