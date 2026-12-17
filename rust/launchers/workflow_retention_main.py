"""Inactive cutover entry point appended to the full retention module."""
import contextlib
import importlib.util
import io

if __name__ == "__main__":
    argv = sys.argv[1:]
    # Use the frozen grammar, but leave semantic validation to the executable.
    _original_ttl_of = _ttl_of
    _original_file = __file__
    script_root = str(Path(_original_file).resolve().parent.parent)
    command = None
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
        command = args.command
        root_hint = args.repo_root if args.repo_root != default_root else None
    except (Exception, SystemExit):
        root_hint = None
    finally:
        _ttl_of = _original_ttl_of
        __file__ = _original_file

    if root_hint is None:
        root_hint = script_root
        if command is not None and argv and argv[0] == command:
            argv = [argv[0], "--repo-root", script_root, *argv[1:]]

    spec = importlib.util.spec_from_file_location("workflow_launch", Path(__file__).resolve().with_name("workflow_launch.py"))
    launcher = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(launcher)
    sys.exit(launcher.launch("retention", argv, root_hint))
