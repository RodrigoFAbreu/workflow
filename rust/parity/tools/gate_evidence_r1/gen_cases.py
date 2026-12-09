#!/usr/bin/env python3
"""Writes the `psr1-*` function cases of slice R1 (the gate-evidence recorders of `workflow_state.py`:
`record_functional_evidence` and `record_pr_fact`, step 6) into CASESDIR: `case.json`; `parity.py record`
writes `expected/`. Deterministic: the same inputs give byte-identical cases. Reads `fixture_repo.json`
(slice GP-3's six-commit repository, a copy of `policy_5p/fixture_repo.json`) next to this file and nothing
else.

The two functions are `_record_gate_evidence` around `gate_policy.ingest_functional_evidence` and
`ingest_pr_facts`, which slices GP-3's `gp3-ingest-*` cases already cover value by value. These cases
cover what the wrappers add: the state read inside the lock (the file absent, empty, not JSON, not an
object, a directory, a symlink, the lock's parent not a directory), the work item lookup against the
state the file holds, what is written (the returned dict and the file, key order of both) and what is
not (every refusal), a second call reading what the first left on disk (`then`), and, for each ingest
refusal class, one case through the wrapper.

Every label names the class of the value it feeds to one decision, as in slice 5p: `member` /
`nonmember` of a set or a pattern, `near-<how>`, `falsy-<value>`, `standin-<value>`, `wrong-<type>`,
`order-<what>` (which of two faults is raised first), `absent-<what>`, `hit` / `miss` (a lookup),
`noop`, `edge-<what>`, and `ok-<what>` for a success. There is no trim: the set is small, so every
case is kept.
Usage: gen_cases.py CASESDIR [PINS_FILE]   (PINS_FILE: `<case id> <register id>` per line)"""
import copy, hashlib, json, pathlib, shutil, sys

HERE = pathlib.Path(__file__).resolve().parent
SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CASES = {}
DEFECTS = {}  # case id -> register id
SLUG = {"record_functional_evidence": "functional", "record_pr_fact": "pr-fact"}
REPO_SPEC = json.loads((HERE / "fixture_repo.json").read_text())

# The fixture's commits (slice GP-3): c0 the base, c2 the reviewed head, c3 HEAD of `main`, c4 on a
# branch `ahead` that `main` does not contain.
C0 = "741aa7cbe1057a6f5d4b151c28d8d1c0816f11dc"
C2 = "07dd1658d679697350556109775d849350f0677b"
C3 = "89df866f9e8411e61079faafb287d75906bc2846"
C4 = "f5906bb5219347eaee9ca96aaf9a21b6d9e827ce"
IMPL_ID = "41753dc18c3ac6a06bca005d73401611769e56d8553ec519746566c0a2eb32a1"
NOW = "2026-02-02T00:00:00Z"
NOW2 = "2026-02-03T00:00:00Z"
STATE_PATH = "docs/ai-workflow/WORKFLOW_STATE.json"
LOCK = ".ai-review/runtime/WORKFLOW_STATE.lock"
ORIGIN = [{"git": ["remote", "add", "origin", "https://github.com/o/r.git"]}]
ZERO = "0" * 64
ABSENT = "@absent"
GIVEN = object()  # the default record or payload (None is a value the cases pass)


def item(**over):
    """Work item `wi`, as slice GP-3's evidence cases have it: a functional-review item whose anchor is
    the reviewed implementation head (`c2`), so the identity at `c3` is `IMPL_ID`."""
    it = {"work_item_id": "wi", "work_item_type": "process", "base_commit": C0,
          "phase": "AWAITING_FUNCTIONAL_REVIEW", "governing_workflow_version": "2.2", "registry_path": None,
          "technical_approval": {"status": "CURRENT", "basis": "POLICY_SATISFIED",
                                 "reviewed_content_commit": C2, "approved_review_content_id": IMPL_ID,
                                 "recorded_at": "2026-01-01T00:00:00Z"}}
    for k, v in over.items():
        if v == ABSENT:
            it.pop(k, None)
        else:
            it[k] = v
    return it


def state(wi=None, extra=None, **top):
    s = {"schema_version": 1, "work_items": {"wi": item() if wi is None else wi}}
    if extra:
        s["work_items"].update(extra)
    s.update(top)
    return s


def write_state(s, path=STATE_PATH):
    text = s if isinstance(s, str) else json.dumps(s, indent=2) + "\n"
    return {"write": path, "text": text}


def add(fn, label, args, kwargs, state_steps=None, defect=None):
    cid = "psr1-" + SLUG[fn] + "-" + label
    assert cid not in CASES, cid
    assert all(c.isalnum() and c.isascii() and (c.islower() or c.isdigit()) or c == "-" for c in label), cid
    kwargs = dict(kwargs)
    steps = list(state_steps or [])
    if steps:
        kwargs["setup"] = steps + list(kwargs.get("setup") or [])
    case = {
        "id": cid, "kind": "function", "description": label,
        "function": {"python": "parity_wrappers.psr1_" + fn, "rust_op": "pure_state." + fn, "rust_shim": SHIM},
        "args": list(args), "kwargs": kwargs, "env": {}, "normalize": [], "cwd_tree": False,
        "repo": copy.deepcopy(REPO_SPEC),
    }
    if defect:
        case["defect"] = defect
        DEFECTS[cid] = defect
    CASES[cid] = case
    return cid


def frec(**over):
    r = {"flow_id": "flow-a", "status": "passed", "head": C3, "ran_at": NOW, "summary": {"n": 1},
         "log_digest": ZERO, "run_ref": "run-1", "reporter": "tester"}
    for k, v in over.items():
        if v == ABSENT:
            r.pop(k, None)
        else:
            r[k] = v
    return r


def rf(label, record=GIVEN, wid="wi", st=None, now=NOW, setup=None, then=None, steps=True, root=".", defect=None):
    """A `record_functional_evidence` case; `st` is the state file (default: `state()`; `False`: the
    committed file, which holds no work item)."""
    kwargs = {"now": now}
    if setup:
        kwargs["setup"] = setup
    if then:
        kwargs["then"] = then
    use = [] if st is False or not steps else [write_state(state() if st is None else st)]
    return add("record_functional_evidence", label, [root, wid, frec() if record is GIVEN else record], kwargs, use,
               defect)


def raw_of(**over):
    pr = {"number": 7, "url": "https://github.com/o/r/pull/7", "state": "OPEN", "headRefOid": C3,
          "reviewDecision": "APPROVED",
          "reviews": [{"id": "R1", "author": {"login": "o"}, "authorAssociation": "OWNER", "state": "APPROVED",
                       "commit": {"oid": C3}}], "statusCheckRollup": []}
    pr.update(over)
    return json.dumps([pr])


RAW = raw_of()


def sha(raw):
    return hashlib.sha256(raw.encode("utf-8")).hexdigest() if isinstance(raw, str) else "0" * 64


def block(raw=RAW, **over):
    b = {"source": "github", "query": "pr-list-v1", "repository": "o/r", "queried_commit": C3,
         "fetched_at": NOW, "fetched_by": {"name": "orch", "version": "1"}, "raw": raw,
         "raw_sha256": sha(RAW if raw == ABSENT else raw)}
    for k, v in over.items():
        if v == ABSENT:
            b.pop(k, None)
        else:
            b[k] = v
    if raw == ABSENT:
        del b["raw"]
    return b


def pay(blk=None, **over):
    p = {"forge": block() if blk is None else blk, "run_ref": "run-9"}
    for k, v in over.items():
        if v == ABSENT:
            p.pop(k, None)
        else:
            p[k] = v
    return p


def rp(label, payload=GIVEN, wid="wi", st=None, now=NOW, repository="o/r", setup=None, then=None, root=".",
       defect=None):
    kwargs = {"now": now}
    if repository != ABSENT:
        kwargs["repository"] = repository
    if setup:
        kwargs["setup"] = setup
    if then:
        kwargs["then"] = then
    use = [] if st is False else [write_state(state() if st is None else st)]
    return add("record_pr_fact", label, [root, wid, pay() if payload is GIVEN else payload], kwargs, use, defect)


# ======================================================================== record_functional_evidence
# -- successes: the flow id's pattern ^[a-z0-9][a-z0-9_-]{0,63}$ (its `$` also matches before one final "\n")
rf("ok-hit-flow-plain")
for name, fid in [("single-letter", "a"), ("digit-first", "0flow"), ("underscore-dash", "a_b-c"),
                  ("max-64", "a" * 64), ("trailing-newline", "flow-a\n")]:
    rf("ok-member-flow-" + name, frec(flow_id=fid))
for name, fid in [("empty", ""), ("too-long-65", "a" * 65), ("upper", "Flow"), ("two-newlines", "a\n\n"),
                  ("unicode-digit", "١a")]:
    rf("refused-nonmember-flow-" + name, frec(flow_id=fid))
for name, fid in [("int", 5), ("none", None)]:
    rf("refused-wrong-flow-" + name, frec(flow_id=fid))
# -- status, head, log digest, summary, reporter
rf("ok-member-status-failed", frec(status="failed"))
for name, v in [("upper", "Passed"), ("padded", "passed "), ("none", None), ("true", True)]:
    rf("refused-nonmember-status-" + name, frec(status=v))
rf("ok-member-head-ancestor-reviewed", frec(head=C2))
rf("ok-member-head-base", frec(head=C0))
for name, v in [("not-in-branch", C4), ("short", C3[:7]), ("unknown", "1" * 40), ("symbolic", "HEAD"),
                ("none", None), ("int", 5)]:
    rf("refused-nonmember-head-" + name, frec(head=v))
rf("ok-member-digest-trailing-newline", frec(log_digest=ZERO + "\n"))
for name, v in [("upper", "A" * 64), ("short", "0" * 63), ("none", None)]:
    rf("refused-nonmember-digest-" + name, frec(log_digest=v))
rf("ok-member-summary-empty", frec(summary={}))
rf("ok-member-summary-nested-key-order", frec(summary={"z": 1, "a": {"y": [1, 2], "b": None}}))
for name, v in [("list", []), ("none", None)]:
    rf("refused-wrong-summary-" + name, frec(summary=v))
rf("ok-member-reporter-empty", frec(reporter=""))
for name, v in [("int", 5), ("none", None)]:
    rf("refused-wrong-reporter-" + name, frec(reporter=v))
for name, v in [("none", None), ("int", 5), ("dict", {"a": 1}), ("empty", "")]:
    rf("ok-standin-run-ref-" + name, frec(run_ref=v))
rf("ok-standin-ran-at-int", frec(ran_at=7))
rf("ok-record-key-order-reversed", dict(reversed(list(frec().items()))))
# -- the record's keys
for k in ["flow_id", "run_ref", "reporter"]:
    rf("refused-absent-" + k.replace("_", "-"), frec(**{k: ABSENT}))
r = frec()
r["extra"] = 1
rf("refused-edge-extra-key", r)
for name, v in [("none", None), ("list", [frec()])]:
    rf("refused-wrong-record-" + name, v)
# -- which fault is raised first
rf("refused-order-unknown-item-before-malformed-record", [], wid="nope")
rf("refused-order-flow-before-status", frec(flow_id="", status="x"))
rf("refused-order-status-before-digest", frec(status="x", log_digest="x"))
rf("refused-order-digest-before-summary", frec(log_digest="x", summary=None))
rf("refused-order-summary-before-head", frec(summary=None, head="x"))
rf("refused-order-malformed-before-head", frec(reporter=5, head=C4))

# -- the state read inside the lock and the work item looked up in it
rf("refused-miss-work-item-unknown", wid="nope")
rf("refused-miss-work-item-committed-state-has-none", st=False)
rf("refused-miss-work-item-padded", wid=" wi")
rf("refused-miss-work-item-case", wid="WI")
for name, v in [("empty", ""), ("int", 5), ("none", None), ("list", ["wi"])]:
    rf("refused-wrong-work-item-id-" + name, wid=v)
rf("refused-wrong-work-item-not-a-dict", st=state(extra={"x": 5}), wid="x")
rf("refused-wrong-work-items-list", st={"schema_version": 1, "work_items": [item()]})
rf("refused-falsy-work-items-null", st={"schema_version": 1, "work_items": None})
rf("refused-falsy-work-items-empty", st={"schema_version": 1, "work_items": {}})
rf("refused-absent-work-items", st={"schema_version": 1})
st_file = [{"remove": STATE_PATH}]
rf("refused-absent-state-file", st=False, setup=st_file)
rf("refused-falsy-state-file-empty", st=False, setup=st_file + [write_state("")])
rf("refused-falsy-state-file-empty-object", st="{}\n")
rf("refused-falsy-state-file-null", st="null\n")
rf("refused-wrong-state-file-list", st="[]\n")
rf("refused-wrong-state-file-int", st="5\n")
rf("refused-wrong-state-file-not-json", st="{not json\n")
rf("refused-wrong-state-file-bom", st="﻿" + json.dumps(state()) + "\n")
rf("refused-wrong-state-file-not-utf8", st=False, setup=st_file + [{"write": STATE_PATH, "b64": "/w=="}])
rf("refused-edge-state-file-is-a-directory", st=False, setup=st_file + [{"mkdir": STATE_PATH}])
rf("ok-edge-state-file-is-a-symlink", st=False,
   setup=st_file + [write_state(state(), "docs/other-state.json"), {"symlink": STATE_PATH, "to": "../other-state.json"}])
rf("refused-edge-state-file-dangling-symlink", st=False,
   setup=st_file + [{"symlink": STATE_PATH, "to": "nowhere.json"}])
rf("refused-edge-lock-parent-is-a-file", setup=[{"mkdir": ".ai-review"}, {"write": ".ai-review/runtime", "text": "x"}])
rf("ok-edge-state-file-has-no-trailing-newline", st=json.dumps(state()))
rf("ok-edge-state-file-keys-unsorted", st=json.dumps({"work_items": {"wi": item()}, "schema_version": 1}) + "\n")
rf("ok-edge-state-file-extra-top-keys", st=state(extra=None, zzz=[1, {"b": 1, "a": 2}], aaa=None))
rf("ok-edge-state-file-unicode", st=state(wi=item(note="é中 \U0001f600")))
rf("ok-edge-state-schema-version-other", st=state(schema_version=2))
rf("ok-edge-other-work-item-untouched", st=state(extra={"other": item(work_item_id="other")}))
rf("ok-edge-item-key-order-kept", st=state(wi=dict(reversed(list(item().items())))))
for name, v in [("str", NOW2), ("empty", ""), ("int", 7), ("none", None)]:
    rf("ok-standin-now-" + name, now=v)

# -- the repository root: `Path("")` and `Path("./")` are `.`
rf("ok-edge-repo-root-empty", root="")
rf("ok-edge-repo-root-dot-slash", root="./")
rf("refused-edge-repo-root-elsewhere", root="nowhere")
# -- git itself failing (the head cannot be resolved, so the evidence is refused, nothing is written)
rf("refused-edge-git-dir-broken", setup=[{"write": ".git/HEAD", "text": "garbage\n"}])

# -- gate evidence already in the state
prior_flow = {"flow_id": "flow-b", "status": "failed", "head": C2, "ran_at": NOW, "summary": {}, "log_digest": ZERO,
              "run_ref": None, "reporter": "t", "identity": "0" * 64, "recorded_at": NOW}
rf("ok-hit-flow-replaced-keeps-position",
   st=state(wi=item(gate_evidence={"functional": {"flow-b": prior_flow, "flow-a": dict(prior_flow, flow_id="flow-a"),
                                                  "flow-c": dict(prior_flow, flow_id="flow-c")},
                                   "pr": None, "pr_reported": None,
                                   "pr_keys": {"reopened_for": [], "applied": [], "ingest_seq": 0}})))
rf("ok-miss-flow-added-last", st=state(wi=item(gate_evidence={"functional": {"flow-b": prior_flow},
                                                                 "pr": None, "pr_reported": None,
                                                                 "pr_keys": {"reopened_for": ["k"], "applied": [],
                                                                             "ingest_seq": 4}})))
rf("ok-edge-partial-gate-evidence-completed", st=state(wi=item(gate_evidence={"pr_keys": {"ingest_seq": 2}})))
rf("ok-edge-unknown-gate-evidence-key-dropped", st=state(wi=item(gate_evidence={"functional": {}, "extra": 1})))
rf("ok-falsy-gate-evidence-null", st=state(wi=item(gate_evidence=None)))
rf("ok-falsy-gate-evidence-empty-list", st=state(wi=item(gate_evidence=[])))
rf("refused-wrong-gate-evidence-list", st=state(wi=item(gate_evidence=["functional"])))
rf("refused-wrong-gate-evidence-functional-null", st=state(wi=item(gate_evidence={"functional": None})))
rf("refused-wrong-gate-evidence-functional-list", st=state(wi=item(gate_evidence={"functional": []})))
rf("ok-wrong-gate-evidence-str", st=state(wi=item(gate_evidence="x")))
# -- anchors that decide the identity stored
rf("ok-edge-identity-differs-by-head-c0", frec(head=C0), st=state(wi=item(technical_approval=ABSENT)))
rf("ok-edge-item-without-approval", st=state(wi=item(technical_approval=ABSENT)))
rf("ok-edge-item-phase-other", st=state(wi=item(phase="IMPLEMENTING")))

# -- the transaction: a second call re-reads what the first left on disk, inside its own lock
rf("tx-ok-two-flows-accumulate", then=[{"record": frec(flow_id="flow-b", status="failed"), "now": NOW2}])
rf("tx-ok-same-flow-replaced", then=[{"record": frec(status="failed", reporter="second"), "now": NOW2}])
rf("tx-ok-same-record-twice-noop-but-time", then=[{"now": NOW2}])
rf("tx-ok-three-flows-order", then=[{"record": frec(flow_id="flow-b")}, {"record": frec(flow_id="flow-a", head=C2)}])
rf("tx-refused-after-ok-keeps-first", then=[{"record": frec(flow_id="", status="failed")}])
rf("tx-refused-then-ok-writes-second", frec(status="x"), then=[{"record": frec(flow_id="flow-z")}])
rf("tx-refused-twice-writes-nothing", wid="nope", then=[{"work_item_id": "nope2"}])
rf("tx-ok-then-refused-no-declaration-other-item", st=state(extra={"two": item(work_item_id="two")}),
   then=[{"work_item_id": "two", "record": frec(flow_id="flow-two")}])
rf("tx-ok-then-refused-no-declaration-new-item", then=[{"setup": [write_state(state(extra={"two": item(work_item_id="two")}))],
                                                "work_item_id": "two", "record": frec(flow_id="flow-two")}])
rf("tx-ok-edit-between-calls-drops-first-result",
   then=[{"setup": [write_state(state())], "record": frec(flow_id="flow-b")}])
rf("tx-ok-then-refused-item-emptied-between-calls", then=[{"setup": [write_state(state(wi={}, extra=None))]}])
rf("tx-refused-then-file-restored-ok", wid="wi", st=False,
   then=[{"setup": [write_state(state())], "record": frec(flow_id="flow-r")}])
rf("tx-ok-state-file-removed-between-calls-refused", then=[{"setup": [{"remove": STATE_PATH}]}])

# ======================================================================== record_pr_fact
rp("ok-hit-explicit-repository")
rp("ok-hit-repository-from-origin", repository=ABSENT, setup=ORIGIN)
for name, v in [("none", None), ("empty", ""), ("zero", 0), ("empty-list", [])]:
    rp("ok-falsy-repository-" + name + "-reads-origin", repository=v, setup=ORIGIN)
rp("refused-falsy-repository-none-no-origin", repository=None)
rp("refused-absent-origin-explicit-repository-falsy", repository="")
for name, v in [("other", "o/x"), ("upper", "O/R"), ("int", 5), ("true", True)]:
    rp("refused-nonmember-repository-" + name, repository=v)
rp("refused-nonmember-origin-different-repository", repository=ABSENT,
   setup=[{"git": ["remote", "add", "origin", "https://github.com/o/other.git"]}])
rp("refused-wrong-origin-not-github", repository=ABSENT,
   setup=[{"git": ["remote", "add", "origin", "https://gitlab.com/o/r.git"]}])
rp("ok-edge-origin-ssh-form", repository=ABSENT,
   setup=[{"git": ["remote", "add", "origin", "git@github.com:o/r.git"]}])
# -- the forge block
for name, v in [("absent", ABSENT), ("none", None), ("str", "github")]:
    rp("refused-" + ("absent" if v == ABSENT else "wrong") + "-forge-block-" + name, pay(forge=v))
r = pay()
del r["forge"]
rp("refused-absent-forge-block-key", r)
for name, v in [("none", None), ("list", [])]:
    rp("refused-wrong-payload-" + name, v)
for k in ["source", "fetched_by", "raw", "raw_sha256"]:
    rp("refused-absent-block-" + k.replace("_", "-"), pay(block(**{k: ABSENT})))
for name, v in [("upper", "GitHub"), ("none", None)]:
    rp("refused-nonmember-source-" + name, pay(block(source=v)))
rp("ok-edge-block-extra-key", pay(dict(block(), extra=1)))
rp("ok-edge-block-query-not-checked-here", pay(block(query="other")))
rp("refused-edge-digest-mismatch", pay(block(raw_sha256="0" * 64)))
rp("refused-near-digest-upper", pay(block(raw_sha256=sha(RAW).upper())))
rp("refused-wrong-raw-int", pay(block(raw=5)))
rp("refused-edge-raw-unparseable", pay(block(raw="not json")))
rp("ok-edge-raw-no-pull-request", pay(block(raw="[]")))
rp("ok-edge-raw-merged", pay(block(raw=raw_of(state="MERGED"))))
rp("ok-edge-raw-changes-requested", pay(block(raw=raw_of(reviewDecision="CHANGES_REQUESTED"))))
rp("refused-nonmember-head-not-in-branch", pay(block(raw=raw_of(headRefOid=C4))))
rp("refused-nonmember-head-unknown", pay(block(raw=raw_of(headRefOid="1" * 40))))
rp("refused-near-queried-commit-short", pay(block(queried_commit=C3[:7])))
rp("ok-edge-queried-commit-other", pay(block(queried_commit=C2)))
rp("ok-standin-run-ref-absent", pay(run_ref=ABSENT))
for name, v in [("none", None), ("dict", {"a": 1})]:
    rp("ok-standin-run-ref-" + name, pay(run_ref=v))
rp("ok-standin-now-int", now=7)
rp("ok-standin-now-none", now=None)
rp("ok-edge-fetched-by-unicode", pay(block(fetched_by={"name": "é", "version": 1})))
# -- the work item and the state
rp("refused-order-unknown-item-before-forge-block", pay(forge=None), wid="nope")
rp("refused-miss-work-item-unknown", wid="nope")
rp("refused-miss-work-item-committed-state-has-none", st=False)
for name, v in [("int", 5), ("none", None), ("list", ["wi"])]:
    rp("refused-wrong-work-item-id-" + name, wid=v)
rp("refused-absent-state-file", st=False, setup=[{"remove": STATE_PATH}])
rp("refused-wrong-state-file-not-json", st="{x\n")
rp("refused-wrong-state-file-list", st="[]\n")
rp("refused-edge-state-file-is-a-directory", st=False, setup=[{"remove": STATE_PATH}, {"mkdir": STATE_PATH}])
rp("refused-edge-lock-parent-is-a-file", setup=[{"mkdir": ".ai-review"}, {"write": ".ai-review/runtime", "text": "x"}])
prior_pr = {"checks": {"failing": [], "state": "success"}, "fact_id": "f" * 64, "findings": None, "head": C3,
            "identity_at_head": IMPL_ID, "ingest_seq": 1, "observed_at": NOW, "pr": {"number": 3, "url": "u"},
            "provenance": {"source": "workflow_gh"}, "queried_commit": C2, "repository": "o/r",
            "review_decision": None, "review_id": None, "reviewed_head": None, "state": "open"}
ev0 = {"functional": {}, "pr": prior_pr, "pr_reported": None, "pr_keys": {"reopened_for": ["k"], "applied": [],
                                                                         "ingest_seq": 1}}
rp("ok-hit-pr-slot-untouched-seq-advances", st=state(wi=item(gate_evidence=ev0)))
rp("ok-hit-pr-reported-replaced", st=state(wi=item(gate_evidence=dict(ev0, pr_reported=dict(prior_pr, ingest_seq=1)))))
rp("ok-edge-partial-gate-evidence-completed", st=state(wi=item(gate_evidence={"functional": {"f": 1}})))
rp("ok-falsy-gate-evidence-null", st=state(wi=item(gate_evidence=None)))
rp("refused-wrong-seq-str", st=state(wi=item(gate_evidence={"pr_keys": {"ingest_seq": "1"}})))
rp("ok-wrong-gate-evidence-list", st=state(wi=item(gate_evidence=["x"])))
rp("refused-wrong-gate-evidence-pr-keys-null", st=state(wi=item(gate_evidence={"pr_keys": None})))
rp("ok-edge-other-work-item-untouched", st=state(extra={"other": item(work_item_id="other")}))
rp("ok-edge-item-key-order-kept", st=state(wi=item(zzz=1, aaa=2)))
# -- the transaction
rp("ok-edge-repo-root-empty", root="")
rp("refused-edge-git-dir-broken", setup=[{"write": ".git/HEAD", "text": "garbage\n"}])
rp("refused-edge-git-dir-broken-origin-read", repository=None, setup=[{"write": ".git/HEAD", "text": "garbage\n"}])
rp("tx-ok-two-facts-seq-advances", then=[{"payload": pay(block(raw=raw_of(number=8)))}])
rp("tx-ok-same-fact-twice", then=[{"now": NOW2}])
rp("tx-refused-after-ok-keeps-first", then=[{"payload": pay(block(raw_sha256="0" * 64))}])
rp("tx-refused-then-ok-writes-second", pay(block(raw_sha256="0" * 64)), then=[{"payload": pay()}])
rp("tx-ok-edit-between-calls-is-reread",
   then=[{"setup": [write_state(state(wi=item(gate_evidence={"pr_keys": {"ingest_seq": 5}})))]}])
rp("tx-ok-origin-added-between-calls", repository=None,
   then=[{"setup": ORIGIN, "repository": None}])
rp("tx-ok-second-call-other-repository", then=[{"repository": "o/x"}])
rp("tx-refused-twice-writes-nothing", wid="nope", then=[{"work_item_id": "nope2"}])


# ======================================================================== what the review of #378 found missing
# -- nesting: a value the recorders store as it came sits seven levels down in the state (a flow's record under
# `gate_evidence.functional.<flow>`, a fact under `gate_evidence.pr_reported`), so the Rust canonical writer
# (refuses more than 127 levels, D-008) and Python (writes them) part at different list depths per field. Each field
# has the last depth both record (`ok-edge-nesting-*`) and the first at which they part (`pin-nesting-*`,
# DIV-NESTING, expected-rust/ recorded), and one at 600 levels where Python itself meets its recursion limit.
def deep(n):
    """`n` lists nested, an empty one at the bottom."""
    v = None
    for _ in range(n):
        v = [v]
    return v


# (field, last depth both record, a record or payload that carries a value `d` deep)
rf("ok-edge-nesting-summary-120", frec(summary={"k": deep(120)}))
rf("pin-nesting-summary-121", frec(summary={"k": deep(121)}), defect="DIV-NESTING")
rf("pin-nesting-summary-600", frec(summary={"k": deep(600)}), defect="DIV-NESTING")
rf("ok-edge-nesting-run-ref-121", frec(run_ref=deep(121)))
rf("pin-nesting-run-ref-122", frec(run_ref=deep(122)), defect="DIV-NESTING")
rf("ok-edge-nesting-now-121", now=deep(121))
rf("pin-nesting-now-122", now=deep(122), defect="DIV-NESTING")
rp("ok-edge-nesting-fetched-by-121", pay(block(fetched_by=deep(121))))
rp("pin-nesting-fetched-by-122", pay(block(fetched_by=deep(122))), defect="DIV-NESTING")
rp("pin-nesting-fetched-by-600", pay(block(fetched_by=deep(600))), defect="DIV-NESTING")
rp("ok-edge-nesting-run-ref-121", pay(run_ref=deep(121)))
rp("pin-nesting-run-ref-122", pay(run_ref=deep(122)), defect="DIV-NESTING")
rp("ok-edge-nesting-now-122", now=deep(122))
rp("pin-nesting-now-123", now=deep(123), defect="DIV-NESTING")

# -- an error out of git inside the writer (not a refusal of it): with HEAD's tree object gone from the object store,
# `git diff` exits 128 and Python raises CalledProcessError out of the transaction; the state is left as it was.
# A compact (not canonical) file shows that nothing is rewritten either.
RM_HEAD_TREE = {"git": ["-c", "alias.x=!f=.git/objects/$(git rev-parse HEAD^{tree} | cut -c1-2)/"
                        "$(git rev-parse HEAD^{tree} | cut -c3-); test -f $f && rm -f $f", "x"]}
COMPACT = json.dumps(state(), separators=(",", ":"))
rf("refused-edge-git-object-missing", setup=[RM_HEAD_TREE])
rf("refused-edge-git-object-missing-state-not-canonical", st=COMPACT, setup=[RM_HEAD_TREE])
rp("refused-edge-git-object-missing", setup=[RM_HEAD_TREE])
rp("refused-edge-git-object-missing-state-not-canonical", st=COMPACT, setup=[RM_HEAD_TREE])

# -- a head that resolves, but to another object: an annotated tag's id names the commit it points at, so `rev-parse
# <id>^{commit}` answers HEAD's id, not `<id>`: refused as unknown (`evidence_head_unknown`, `pr_head_unknown`).
TAG_BODY = "object %s\ntype commit\ntag t\ntagger a <a@a> 0 +0000\n\nm\n" % C3
TAG = hashlib.sha1(("tag %d\0" % len(TAG_BODY)).encode() + TAG_BODY.encode()).hexdigest()
MKTAG = [{"git": ["-c", "alias.x=!printf 'object %s\\ntype commit\\ntag t\\ntagger a <a@a> 0 +0000\\n\\nm\\n' | git mktag" % C3,
                  "x"]}]
rf("refused-edge-head-annotated-tag-object", frec(head=TAG), setup=MKTAG)
rp("refused-edge-head-annotated-tag-object", pay(block(raw=raw_of(headRefOid=TAG))), setup=MKTAG)

# -- the head of a merged pull request is held to the same checks as an open one's
rp("refused-nonmember-head-merged-not-in-branch", pay(block(raw=raw_of(state="MERGED", headRefOid=C4))))
rp("refused-nonmember-head-merged-unknown", pay(block(raw=raw_of(state="MERGED", headRefOid="1" * 40))))

# -- an explicit `repository` is the one compared, `origin` is not read when it is given
rp("ok-hit-explicit-repository-origin-differs",
   setup=[{"git": ["remote", "add", "origin", "https://github.com/o/other.git"]}])

# -- the digest is taken over `raw` as it is (a trailing newline counts)
RAW_NL = RAW + "\n"
rp("ok-edge-raw-trailing-newline-digest-of-untrimmed", pay(block(raw=RAW_NL)))
rp("refused-edge-raw-trailing-newline-digest-of-trimmed", pay(block(raw=RAW_NL, raw_sha256=sha(RAW))))

# -- the state file as the transaction finds it: not canonical on a refusal, a no-op, a refusal after the writer
STORED = dict(frec(), identity=IMPL_ID, recorded_at=NOW)
FULL = {"functional": {"flow-a": STORED}, "pr": None, "pr_reported": None,
        "pr_keys": {"reopened_for": [], "applied": [], "ingest_seq": 0}}
rf("refused-edge-state-file-not-canonical-compact", frec(status="x"), st=COMPACT)
rf("refused-edge-state-file-not-canonical-indent-4", frec(head=C4), st=json.dumps(state(), indent=4) + "\n\n")
rp("refused-edge-state-file-not-canonical-compact", pay(block(raw_sha256=ZERO)), st=COMPACT)
# an unchanged state is rewritten in the canonical form all the same
rf("ok-edge-noop-state-file-not-canonical-compact", st=json.dumps(state(wi=item(gate_evidence=FULL)), separators=(",", ":")))
# the pin ledger check runs after the writer and before the publication (another work item that is no dict)
rf("refused-edge-pin-check-other-item-not-a-dict", st=state(extra={"other": 5}))
rp("refused-edge-pin-check-other-item-not-a-dict", st=state(extra={"other": 5}))
rf("refused-edge-pin-check-other-item-not-a-dict-state-not-canonical",
   st=json.dumps(state(extra={"other": 5}), separators=(",", ":")))
# the lock file is not followed through a symlink
for name, steps in [("to-a-file", [{"write": "lockfile", "text": ""}, {"symlink": LOCK, "to": "../../lockfile"}]),
                    ("loop", [{"symlink": LOCK, "to": "WORKFLOW_STATE.lock"}])]:
    rf("refused-edge-lock-file-symlink-" + name, setup=steps)
    rp("refused-edge-lock-file-symlink-" + name, setup=steps)


def main():
    out = pathlib.Path(sys.argv[1])
    for cid, case in CASES.items():
        d = out / cid
        if d.exists():
            shutil.rmtree(d)
        d.mkdir(parents=True)
        (d / "case.json").write_text(json.dumps(case, indent=2) + "\n")
    if len(sys.argv) > 2:
        pathlib.Path(sys.argv[2]).write_text("".join("%s %s\n" % kv for kv in sorted(DEFECTS.items())))
    print(len(CASES), "cases")


main()
