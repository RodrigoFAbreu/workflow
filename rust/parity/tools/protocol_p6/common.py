"""Shared fixtures and the current pending-row oracle for slice P6 tools."""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import sys

REPO = Path(__file__).resolve().parents[4]
PARITY = REPO / "rust/parity"
sys.dont_write_bytecode = True
sys.path[:0] = [str(REPO / "scripts"), str(PARITY), str(PARITY / "adapters")]

import parity as harness
import parity_wrappers as wrappers
import workflow_gate_policy as gp
import workflow_protocol as protocol
import workflow_state as ws
import workflow_test_harness as helpers

STATE = ws.DEFAULT_STATE_PATH.as_posix()
CONFIG = ws.DEFAULT_CONFIG_PATH.as_posix()
LOCK = ws.STATE_LOCK_PATH.as_posix()
NOW = "2000-01-01T00:00:00Z"
IDENTITY = "ab" * 32
BASE = {"id": "base", "message": "base\n", "files": {"base.txt": "base\n"}}
REPO_FIXTURE = {"commits": [BASE]}
REJECTED = {".ai-review/wi/REJECTED": "review withdrawn\n"}
VERSIONS = sorted(protocol.SUPPORTED_GOVERNING_VERSIONS)
PUBLISHED = {"status": "PUBLISHED", "at": NOW, "consumed": None, "bound": None,
             "published": {"plan_revision": 1, "review_content_id": IDENTITY}}
PENDING = dict(re.findall(
    r'\("([0-9a-z]+)", "(P5[a-z0-9-]+)"\)',
    (REPO / "rust/crates/workflow-core/src/protocol_rows.rs").read_text(),
))
assert set(PENDING) <= protocol.ROWS_BY_ID.keys()


@contextmanager
def pending_rows():
    saved = {rid: protocol.ROWS_BY_ID[rid].predicate for rid in PENDING}
    try:
        for rid, slice_name in PENDING.items():
            def raise_pending(ctx, rid=rid, slice_name=slice_name):
                raise NotImplementedError(
                    f"workflow_protocol._row_{rid} is not ported (step 6, slice {slice_name})"
                )
            protocol.ROWS_BY_ID[rid].predicate = raise_pending
        yield
    finally:
        for rid, predicate in saved.items():
            protocol.ROWS_BY_ID[rid].predicate = predicate


def dumps(value):
    return json.dumps(value, indent=2, ensure_ascii=False) + "\n"


def item(phase="PLANNING", version="2.2", **fields):
    defaults = {"work_item_id": "wi", "state_revision": 1, "base_commit": "a" * 40}
    return helpers.base_work_item(phase=phase, governing_workflow_version=version, **(defaults | fields))


def state(active="wi", **items):
    return dict(helpers.base_state(**items), active_work_item_id=active)


def config(version="2.2"):
    return dumps({"schema_version": 1, "default_workflow_version": version, "supported_versions": VERSIONS})


def decision(row_id="7", phase="PLANNING", version="2.2", wid="wi"):
    row = protocol.ROWS_BY_ID[row_id]
    result = {"row": row_id, "disposition": row.disposition,
              "action": protocol.render_action(row.action_id, None if row.no_item else wid),
              "satisfied_by": [], "alternatives": [], "reason": {"code": "test", "text": "test"}}
    if row.no_item:
        return dict(result, snapshot={"work_item_ids": []})
    return dict(result,
                basis={"work_item_id": wid, "phase": phase, "state_identity": IDENTITY,
                       "state_revision": 1, "head_commit": "b" * 40, "checkpoints": {}},
                snapshot={"phase": phase, "governing_workflow_version": version, "plan_revision": 1,
                          "implementation_revision": 1, "review_round": {}, "checkpoint_progress": {}})


def slug(value):
    return value.lower().replace("_", "-").replace(".", "-")


def put(folder, rel, content):
    path = folder / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, tuple):
        path.symlink_to(content[0])
    elif isinstance(content, bytes):
        path.write_bytes(content)
    else:
        path.write_text(content, encoding="utf-8")


@contextmanager
def in_directory(path):
    previous = Path.cwd()
    os.chdir(path)
    try:
        yield
    finally:
        os.chdir(previous)
