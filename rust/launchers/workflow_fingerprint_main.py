"""Cutover entry point; retain the complete module above this block.

Load the packaged helper by path for isolated Python invocations.
"""
import importlib.util

if __name__ == "__main__":
    spec = importlib.util.spec_from_file_location(
        "workflow_launch", Path(__file__).resolve().with_name("workflow_launch.py")
    )
    launcher = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(launcher)
    root_hint = None
    if "WORKFLOW_PRIVATE_EXECUTABLE" not in os.environ:
        root_hint = launcher.checkout_root()
    sys.exit(launcher.launch("fingerprint", sys.argv[1:], root_hint, None))
