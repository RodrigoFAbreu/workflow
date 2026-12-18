"""Cutover entry point; retain the complete module above this block.

Load the packaged helper by path for isolated Python invocations.
"""
import importlib.util
import subprocess

if __name__ == "__main__":
    root_hint = None
    if "WORKFLOW_PRIVATE_EXECUTABLE" not in os.environ:
        try:
            root_hint = subprocess.run(
                ["git", "rev-parse", "--show-toplevel"],
                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=True,
            ).stdout.decode().strip() or os.getcwd()
        except (OSError, subprocess.CalledProcessError, UnicodeError):
            root_hint = os.getcwd()

    spec = importlib.util.spec_from_file_location(
        "workflow_launch", Path(__file__).resolve().with_name("workflow_launch.py")
    )
    launcher = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(launcher)
    sys.exit(launcher.launch("fingerprint", sys.argv[1:], root_hint, None))
