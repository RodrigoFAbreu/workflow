"""Cutover entry point; retain the complete workflow_protocol module above it.

Package workflow_launch.py alongside the protocol module and include it in private
copies. Load it by file path because isolated Python omits the script directory.
"""
import importlib.util

if __name__ == "__main__":
    argv = sys.argv[1:]
    try:
        _global_parser().parse_known_args(argv)
        root_hint = _parser().parse_args(argv).repo_root
    except _ArgumentError:
        root_hint = None

    def on_failure(exc):
        error = ProtocolError("internal_error", f"{type(exc).__name__}: {exc}")
        body = envelope(_operation_hint(argv), error=error)
        sys.stdout.write(json.dumps(body, sort_keys=True, ensure_ascii=False) + "\n")
        return exit_code_for("internal_error")

    spec = importlib.util.spec_from_file_location("workflow_launch", Path(__file__).resolve().with_name("workflow_launch.py"))
    launcher = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(launcher)
    sys.exit(launcher.launch("protocol", argv, root_hint, on_failure))
