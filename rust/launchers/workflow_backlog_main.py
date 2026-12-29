"""Inactive cutover entry point; retain the complete backlog module above it."""
import argparse
import contextlib
import importlib.util
import io

if __name__ == "__main__":
    argv = sys.argv[1:]
    spec = importlib.util.spec_from_file_location(
        "workflow_launch", Path(__file__).resolve().with_name("workflow_launch.py")
    )
    launcher = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(launcher)
    root_hint = None
    if "WORKFLOW_PRIVATE_EXECUTABLE" not in os.environ:
        try:
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                parser = build_parser()
                def suppress_help(current):
                    for action in current._actions:
                        if isinstance(action, argparse._HelpAction):
                            action.__class__ = argparse._StoreTrueAction
                            action.const = True
                        elif isinstance(action, argparse._SubParsersAction):
                            if any(arg in ("-h", "--help") for arg in argv[:argv.index("--") if "--" in argv else None]):
                                action.required = False
                            for child in action.choices.values():
                                suppress_help(child)

                suppress_help(parser)
                root_hint = parser.parse_args(argv).repo_root
        except SystemExit:
            # The full parse failed after it may have accepted --repo-root: keep that root so
            # the root's binary reports the usage error, as the frozen script does.
            try:
                with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                    minimal = argparse.ArgumentParser(add_help=False)
                    minimal.add_argument("--repo-root", default=None)
                    root_hint = minimal.parse_known_args(argv)[0].repo_root
            except SystemExit:
                root_hint = None
        if not root_hint:
            root_hint = launcher.checkout_root()
    sys.exit(launcher.launch("backlog", argv, root_hint, None))
