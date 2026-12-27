#!/usr/bin/env python3
"""Run a command whose output is a terminal, and print what the terminal got.

    run_in_terminal.py COLUMNS [--pythonpath DIR] -- COMMAND [ARGUMENT ...]

The terminal has COLUMNS columns, and the environment says nothing of a width. HOME and TMPDIR are the case's working
directory. Colours are off. The exit status is that of the command.
"""
import fcntl
import os
import pty
import struct
import subprocess
import sys
import termios


def main(argv):
    columns, options, command = int(argv[0]), argv[1:argv.index("--")], argv[argv.index("--") + 1:]
    env = {**os.environ, "HOME": os.getcwd(), "TMPDIR": os.getcwd(), "NO_COLOR": "1", "TERM": "xterm"}
    for name in ("COLUMNS", "LINES", "FORCE_COLOR", "PYTHON_COLORS"):
        env.pop(name, None)
    if options:
        env["PYTHONPATH"] = options[1]
    ours, theirs = pty.openpty()
    fcntl.ioctl(theirs, termios.TIOCSWINSZ, struct.pack("4H", 40, columns, 0, 0))
    side = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=theirs, stderr=theirs)
    os.close(theirs)
    got = b""
    while True:
        try:
            data = os.read(ours, 65536)
        except OSError:  # nobody has the other end any more
            break
        if not data:
            break
        got += data
    sys.stdout.buffer.write(got.replace(b"\r\n", b"\n"))
    return side.wait()


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
