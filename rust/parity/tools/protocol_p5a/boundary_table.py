#!/usr/bin/env python3
"""Generate the boundary table of `rust/crates/workflow-core/tests/protocol_next_boundary.rs`.

For every (phase, gv) pair of the catalogue (`KNOWN_PHASES` x "1", "2.1", "2.2"), with clean guards
(no marker, no binding record) and with a REJECTED marker, the frozen Python's `evaluate_catalogue`
walks the catalogue: `row:<id>:<disposition>:<code>` where a row answers, else the exception text.
Every catalogue row is ported (slice P5f ported the last), so the table is Python's whole walk:

    python3 rust/parity/tools/protocol_p5a/boundary_table.py           # rewrite the TABLE in place
    python3 rust/parity/tools/protocol_p5a/boundary_table.py --check   # exit 1 when it is stale

The repository is a scratch git repository with one empty commit, under the system temp dir."""
import os, pathlib, shutil, subprocess, sys, tempfile

REPO = pathlib.Path(__file__).resolve().parents[4]
sys.path.append(str(REPO / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
TEST = REPO / "rust/crates/workflow-core/tests/protocol_next_boundary.rs"
sys.path[:0] = [str(frozen_scripts())]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_state as ws  # noqa: E402

GIT_ENV = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_AUTHOR_NAME="a",
               GIT_AUTHOR_EMAIL="a@a", GIT_COMMITTER_NAME="a", GIT_COMMITTER_EMAIL="a@a",
               GIT_AUTHOR_DATE="2000-01-01T00:00:00Z", GIT_COMMITTER_DATE="2000-01-01T00:00:00Z")


def table():
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="p5a-boundary-"))
    try:
        root = tmp / "r"
        root.mkdir()
        for a in (["init", "-q", "-b", "main"], ["commit", "-q", "--allow-empty", "-m", "c0"]):
            subprocess.run(["git", *a], cwd=root, env=GIT_ENV, check=True)
        base = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, env=GIT_ENV, text=True).strip()
        out = []
        for marker in (False, True):
            if marker:
                m = root / ".ai-review/wi/REJECTED"
                m.parent.mkdir(parents=True, exist_ok=True)
                m.write_text("r\n")
            for ph in sorted(ws.KNOWN_PHASES):
                for gv in ("1", "2.1", "2.2"):
                    item = {"work_item_type": "process", "work_item_kind": "process", "work_item_id": "wi",
                            "parent_work_item_id": None, "governing_workflow_version": gv, "phase": ph,
                            "checkpoints": {}, "plan_review_stages": None, "plan_revision": 1,
                            "state_revision": 1, "base_commit": base}
                    state = {"schema_version": 1, "active_work_item_id": "wi", "work_items": {"wi": item}}
                    try:
                        d, _ = p.evaluate_catalogue(root, state, "wi")
                        res = "row:" + d["row"] + ":" + d["disposition"] + ":" + d["reason"]["code"]
                    except Exception as e:  # noqa: BLE001 -- the table holds the exception text
                        res = type(e).__name__ + ": " + str(e)
                    out.append(f'    ({str(marker).lower()}, "{ph}", "{gv}", "{res}"),\n')
        return "".join(out)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


BEGIN = "const TABLE: &[(bool, &str, &str, &str)] = &[\n"
END = "];\n"
text = TEST.read_text()
start = text.index(BEGIN) + len(BEGIN)
stop = text.index(END, start)
new = text[:start] + table() + text[stop:]
if sys.argv[1:] == ["--check"]:
    sys.exit(0 if new == text else "the boundary table is stale: run boundary_table.py")
TEST.write_text(new)
