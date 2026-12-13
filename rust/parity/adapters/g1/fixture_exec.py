"""Match the reference adapter's optional fixture cwd and Git environment."""
import os
import sys

if subdir := os.environ.get("PARITY_G1_SUBDIR"):
    os.chdir(subdir)
if diff_opts := os.environ.get("PARITY_G1_GIT_DIFF_OPTS"):
    os.environ["GIT_DIFF_OPTS"] = diff_opts
os.execv(sys.argv[1], sys.argv[1:])
