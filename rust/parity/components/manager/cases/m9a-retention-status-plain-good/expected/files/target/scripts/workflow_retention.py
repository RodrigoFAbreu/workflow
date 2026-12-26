import sys
from pathlib import Path

root = Path(sys.argv[sys.argv.index("--repo-root") + 1])
with open(root.parent / "runs.log", "a") as log:
    log.write("the release's script ran: %s\n" % " ".join(sys.argv[1:]).replace(str(root), "ROOT"))
sys.stdout.write((root / "report.json").read_text("utf-8"))
