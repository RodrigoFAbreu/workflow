#!/usr/bin/env python3
"""The published Manager's command line, from the extracted wheel.

Usage: python3 -s -S -B manager_cli.py [--pins FILE] [--checkout DIR] TREE [ARGUMENT ...]

`-s -S` keep the host's site-packages out; the harness builds the environment from nothing.
`--pins` replaces the pin file, as the Manager's own tests do, for a case that needs a pinned
synthetic release. `--checkout` makes `--version` describe DIR as the checkout of a Manager
that has no installed version. Nothing else of the Manager is changed.
"""
import sys
from pathlib import Path

import network_guard


def main(argv):
    pins = None
    if argv[:1] == ["--pins"]:
        pins, argv = Path(argv[1]), argv[2:]
    checkout = None
    if argv[:1] == ["--checkout"]:
        checkout, argv = Path(argv[1]), argv[2:]
    sys.path[0] = argv[0]  # instead of this script's folder
    network_guard.install()
    from workflow_manager import cli, source

    if pins is not None:
        source.PINS_PATH = pins
    if checkout is not None:
        described = cli.version_text
        cli.version_text = lambda: described(checkout, lambda: None)
    sys.argv = ["workflow-manager", *argv[1:]]
    return cli.main()


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
