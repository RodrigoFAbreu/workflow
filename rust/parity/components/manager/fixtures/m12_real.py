"""Started as a release's scripts/workflow_retention.py: the published script of `workflow-2.29.22/`, which
does all the work, with an answer of its own for the one question to the forge. Every finished item's commit
has a merged pull request.
"""
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "published"))
sys.modules.pop("workflow_retention", None)
import workflow_retention  # noqa: E402


def resolve(repo_root):
    return {"path": "/usr/bin/gh", "sha256": "0" * 64}


def run(argv, timeout):
    commit, repository = argv[argv.index("--search") + 1], argv[argv.index("--repo") + 1]
    return json.dumps([{"number": 7, "url": f"https://github.com/{repository}/pull/7", "state": "MERGED",
                        "headRefOid": commit}])


if __name__ == "__main__":
    sys.exit(workflow_retention.main(sys.argv[1:], run=run, resolve=resolve))
