"""Cutover entry point; retain the complete workflow_protocol module above it.

Package workflow_launch.py alongside the protocol module and include it in private
copies. Load it by file path because isolated Python omits the script directory.
"""
import importlib.util
from pathlib import Path
import sys

if __name__ == "__main__":
    spec = importlib.util.spec_from_file_location("workflow_launch", Path(__file__).with_name("workflow_launch.py"))
    launcher = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(launcher)
    sys.exit(launcher.launch_protocol(WORKFLOW_RELEASE))
