"""Inactive cutover entry point appended to the full retention module."""
import contextlib
import importlib.util
import io
import subprocess

if __name__ == "__main__":
    argv = sys.argv[1:]
    # Use the frozen grammar, but leave semantic validation to the executable.
    _original_ttl_of = _ttl_of
    _original_file = __file__
    try:
        _ttl_of = lambda value: value
        __file__ = str(Path.cwd() / ".workflow-retention-root-hint" / "scripts" / "launcher.py")
        # argparse's help action stops parsing at that point. Probe the prefix
        # without the action, supplying a placeholder for required IDs.
        probe = list(argv)
        for index, value in enumerate(probe):
            if value == "--":
                break
            if value in ("-h", "--h", "--he", "--hel", "--help"):
                probe = probe[:index]
                break
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            try:
                args = _parse(probe)
            except RetentionError:
                if len(probe) == len(argv) or not probe or probe[0] not in ("archive", "remove", "prune"):
                    raise
                args = _parse(probe + ["__launcher_probe_id__"])
        default_root = str(Path(__file__).resolve().parent.parent)
        root_hint = args.repo_root if args.repo_root != default_root else None
    except (RetentionError, SystemExit):
        root_hint = None
    finally:
        _ttl_of = _original_ttl_of
        __file__ = _original_file

    if root_hint is None:
        try:
            result = subprocess.run(["git", "rev-parse", "--show-toplevel"],
                                    stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                    check=True)
            root_hint = os.fsdecode(result.stdout.rstrip(b"\n")) or os.getcwd()
        except (OSError, subprocess.SubprocessError):
            root_hint = os.getcwd()

    spec = importlib.util.spec_from_file_location("workflow_launch", Path(__file__).with_name("workflow_launch.py"))
    launcher = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(launcher)
    sys.exit(launcher.launch("retention", argv, root_hint))
