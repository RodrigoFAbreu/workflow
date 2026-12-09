#!/usr/bin/env python3
"""Generate the boundary table of `rust/crates/workflow-core/tests/protocol_next_boundary.rs`.

For every (phase, gv) pair of the catalogue (`KNOWN_PHASES` x "1", "2.1", "2.2"), with clean guards
(no marker, no binding record) and with a REJECTED marker, the frozen Python's `evaluate_catalogue`
runs with every row that `PENDING_ROWS` lists (read from `protocol_rows.rs`) patched to raise the
Rust registry's `NotImplementedError`. The table is therefore Python's own catalogue walk cut at the
first unported row: `row:<id>:<disposition>:<code>` where a ported row answers, else the exception
text. A slice that ports rows (and so removes them from `PENDING_ROWS`) regenerates it:

    python3 rust/parity/tools/protocol_p5a/boundary_table.py           # rewrite the TABLE in place
    python3 rust/parity/tools/protocol_p5a/boundary_table.py --check   # exit 1 when it is stale

The repository is a scratch git repository with one empty commit, under the system temp dir."""
import os, pathlib, re, shutil, subprocess, sys, tempfile

REPO = pathlib.Path(__file__).resolve().parents[4]
TEST = REPO / "rust/crates/workflow-core/tests/protocol_next_boundary.rs"
sys.path[:0] = [str(REPO / "scripts")]
sys.dont_write_bytecode = True
import workflow_protocol as p  # noqa: E402
import workflow_state as ws  # noqa: E402

src = (REPO / "rust/crates/workflow-core/src/protocol_rows.rs").read_text()
PENDING = dict(re.findall(r'\("([0-9a-z]+)", "(P5[a-z0-9-]+)"\)', src))
assert PENDING and set(PENDING) <= set(p.ROWS_BY_ID), sorted(PENDING)
for rid, sl in PENDING.items():
    def raiser(ctx, rid=rid, sl=sl):
        raise NotImplementedError(f"workflow_protocol._row_{rid} is not ported (step 6, slice {sl})")
    p.ROWS_BY_ID[rid].predicate = raiser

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
                    except NotImplementedError as e:
                        res = "NotImplementedError: " + str(e)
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
