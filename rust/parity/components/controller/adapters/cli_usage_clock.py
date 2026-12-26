#!/usr/bin/env python3
"""`python -m controller` with the time of the usage budget from a folder, for the cases of `usage` (`c23c-*`).

    cli_usage_clock.py ARG ...

Without `WORKFLOW_CONTROLLER_PARITY_CLOCK` in the environment it is the same as `-m controller`. The variable names a folder:

    now      the time, a number, which every reading takes from here
    pauses   the length of each pause is added here
    next     a script that runs once, during the next pause, before the time goes on
    block    when it is there, a pause makes `blocked` and waits for a Ctrl-C

`workflow-controller-parity-cli` reads the same folder.
"""
import os
import runpy
import subprocess
import time
from pathlib import Path


def install(folder):
    from controller import cli, job

    def now():
        return float((folder / "now").read_text("utf-8"))

    def pause(seconds):
        with open(folder / "pauses", "a", encoding="utf-8") as log:
            print(float(seconds), file=log)
        if (folder / "next").exists():
            (folder / "next").rename(folder / "running")
            subprocess.run(["/bin/sh", folder / "running"], check=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        if (folder / "block").exists():
            (folder / "blocked").write_text("")
            time.sleep(60)
        (folder / "now").write_text(repr(now() + seconds), "utf-8")

    job.usage_now = now
    cli._usage_sleep = pause


if __name__ == "__main__":
    if "WORKFLOW_CONTROLLER_PARITY_CLOCK" in os.environ:
        install(Path(os.environ["WORKFLOW_CONTROLLER_PARITY_CLOCK"]))
    runpy.run_module("controller", run_name="__main__", alter_sys=True)
