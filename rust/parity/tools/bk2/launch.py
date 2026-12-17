"""Run the frozen backlog CLI with the FG3 traceback framing."""
import sys
import traceback
from pathlib import Path


def main(script, args):
    import __main__

    sys.argv = [script, *args]
    sys.path.insert(0, str(Path(script).parent))
    __main__.__file__ = script
    code = compile(Path(script).read_bytes(), script, "exec")
    try:
        exec(code, __main__.__dict__)
    except Exception as exc:
        sys.stdout.flush()
        sys.stderr.write("Traceback (most recent call last):\n" + traceback.format_exception_only(exc)[-1])
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1], sys.argv[2:]))
