#!/usr/bin/env python3
"""Writes the `ps5n-*` function cases of slice 5n (the local plan-review recording and the
plan-review bundle binding of `workflow_state.py`) into CASESDIR: `case.json` and, for the two
functions that read the case's tree, `input/`; `parity.py record` writes `expected/`.
Deterministic: the same inputs give byte-identical cases. Reads nothing from the repository: the
verifying plan-stage bundle of `validate_local_plan_review_preconditions_bound` is embedded (the
bundle of slice 3c-3's `ps-assert-plan-review-bundle-bound-*` cases, work item `wi-1`).
Usage: gen_cases.py CASESDIR [PINS_FILE]   (PINS_FILE: `<case id> <register id>` per line)"""
import base64, json, pathlib, shutil, sys

SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CASES = {}
INPUTS = {}   # case id -> {relative path: str | bytes}
DEFECTS = {}  # case id -> register id
SLUG = {"validate_local_plan_review_preconditions": "pre", "record_local_plan_review": "record",
        "transition_to_awaiting_local_plan_review": "retired", "_plan_review_remedy_rerun": "rerun",
        "assert_plan_review_entry_phase": "entry", "_plan_review_binding_for_write": "forwrite",
        "_assert_not_consumed": "notconsumed", "_plan_amendment_is_open": "open",
        "ensure_plan_review_binding_marker": "marker", "bind_plan_review_bundle": "bind",
        "withdraw_plan_review": "withdraw", "assert_plan_review_withdrawal_allowed": "wallowed",
        "validate_local_plan_review_preconditions_bound": "bound"}


def add(fn, label, args=(), kwargs=None, defect=None, files=None):
    cid = "ps5n-" + SLUG[fn] + "-" + label
    assert cid not in CASES, cid
    case = {
        "id": cid, "kind": "function", "description": label,
        "function": {"python": "parity_wrappers.ps12_" + fn, "rust_op": "pure_state." + fn, "rust_shim": SHIM},
        "args": list(args), "kwargs": kwargs or {}, "env": {}, "normalize": [], "cwd_tree": files is not None,
    }
    if defect:
        case["defect"] = defect
        DEFECTS[cid] = defect
    if files is not None:
        INPUTS[cid] = files
    CASES[cid] = case
    return cid


def nested(depth):
    v = "leaf"
    for _ in range(depth):
        v = [v]
    return v


A, B, C, D, E = ("a" * 64, "b" * 64, "c" * 64, "d" * 64, "e" * 64)
NOW = "2026-12-07T00:00:00Z"
READY = ["AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL"]
NON_READY = ["PLANNING", "REVISING_PLAN", "AMENDING_PLAN"]
OTHER_PHASES = [("implementing", "IMPLEMENTING"), ("self-reviewing", "SELF_REVIEWING_IMPLEMENTATION"),
                ("complete", "MILESTONE_COMPLETE"), ("functional", "AWAITING_FUNCTIONAL_REVIEW")]
# Values a hand edit can put where a dict, a list or a str is expected.
WRONG = [("none", None), ("int", 5), ("true", True), ("false", False), ("zero", 0), ("str", "abc"),
         ("empty-str", ""), ("list", ["a"]), ("empty-list", []), ("dict", {"a": 1}), ("empty-dict", {})]
# Phase values: near misses of a real phase and every type.
PHASE_MISSES = [("lower", "awaiting_local_plan_review"), ("trail-space", "AWAITING_LOCAL_PLAN_REVIEW "),
                ("trail-nl", "AWAITING_LOCAL_PLAN_REVIEW\n"), ("lead-space", " AWAITING_LOCAL_PLAN_REVIEW"),
                ("prefix", "AWAITING_LOCAL_PLAN"), ("planning-lower", "planning"),
                ("revising-trail", "REVISING_PLAN "), ("amending-title", "Amending_Plan"),
                ("wrong-null", None), ("wrong-absent", "@absent"), ("wrong-empty", ""), ("wrong-zero", 0),
                ("wrong-int", 1), ("wrong-true", True), ("wrong-false", False),
                ("wrong-list", ["AWAITING_LOCAL_PLAN_REVIEW"]), ("wrong-empty-list", []),
                ("wrong-dict", {"phase": "PLANNING"}), ("wrong-empty-dict", {})]
LOCAL = "AWAITING_LOCAL_PLAN_REVIEW"
NEAR_KINDS = [("lower", str.lower), ("trail-space", lambda p: p + " "), ("trail-nl", lambda p: p + "\n"),
              ("lead-space", lambda p: " " + p)]


def near_phases(phases):
    """(label, value) near misses (case, a trailing space or newline, a leading space) of each phase in
    `phases` that a function tests; those of AWAITING_LOCAL_PLAN_REVIEW are in PHASE_MISSES."""
    return [("near-%s-%s" % (ph.lower().replace("_", "-"), kind), f(ph))
            for ph in phases if ph != LOCAL for kind, f in NEAR_KINDS]


VERSIONS = [("v21", "2.1"), ("v22", "2.2")]
BAD_VERSIONS = [("v1", "1"), ("v20", "2.0"), ("v23", "2.3"), ("v22-trail", "2.2 "), ("v220", "2.20"),
                ("v22-lead", " 2.2"), ("wrong-null", None), ("wrong-absent", "@absent"), ("wrong-int", 22),
                ("wrong-true", True), ("wrong-empty", ""), ("wrong-list", ["2.2"]), ("wrong-dict", {"2.2": 1})]
REVISIONS = [("absent", "@absent"), ("one", 1), ("seven", 7), ("zero", 0), ("negative", -1),
             ("true", True), ("false", False), ("big", 10 ** 30), ("int64-max", 2 ** 63 - 1),
             ("uint64-max", 2 ** 64 - 1), ("wrong-null", None), ("wrong-str", "3"),
             ("wrong-list", [1]), ("wrong-dict", {"a": 1})]


def put(d, key, value):
    """`d` with `key` set to `value`; `@absent` drops it."""
    d = dict(d)
    if value == "@absent":
        d.pop(key, None)
    else:
        d[key] = value
    return d


def item(phase="AWAITING_LOCAL_PLAN_REVIEW", wid="w", version="2.2", **extra):
    it = {"work_item_id": wid, "governing_workflow_version": version, "phase": phase, "plan_revision": 3,
          "state_revision": 5}
    if version == "@absent":
        del it["governing_workflow_version"]
    if phase == "@absent":
        del it["phase"]
    for k, v in extra.items():
        it = put(it, k, v)
    return it


def st(it, wid="w", extra=None):
    state = {"schema_version": 2, "work_items": {wid: it}}
    if extra:
        state["work_items"].update(extra)
    return state


def consumed(rcid=B, rev=2, legacy=None):
    legacy = rcid is None if legacy is None else legacy
    return {"status": "CONSUMED", "at": "t0", "consumed": {"review_content_id": rcid, "plan_revision": rev,
                                                           "legacy": legacy}, "published": None, "bound": None}


def published(rcid=A, rev=3, cons=None):
    return {"status": "PUBLISHED", "at": "t1", "consumed": cons, "published": {"review_content_id": rcid,
                                                                                "plan_revision": rev}, "bound": None}


def bound(rcid=A, bundle=C, rev=3, cons=None, pub="@default"):
    pub = {"review_content_id": rcid, "plan_revision": rev} if pub == "@default" else pub
    return {"status": "BOUND", "at": "t2", "consumed": cons, "published": pub,
            "bound": {"review_content_id": rcid, "bundle_id": bundle, "plan_revision": rev}}


CONSUMED_LEGACY = {"review_content_id": None, "plan_revision": 2, "legacy": True}
CONSUMED_B = {"review_content_id": B, "plan_revision": 2, "legacy": False}
# Invalid `plan_review_binding` records (`_validate_plan_review_binding` refuses each).
BAD_RECORDS = [
    ("null", None), ("list", []), ("str", "BOUND"), ("missing-keys", {"status": "BOUND"}),
    ("extra-key", dict(published(), x=1)), ("status-unknown", dict(published(), status="DONE")),
    ("status-trail", dict(published(), status="PUBLISHED ")), ("status-lower", dict(published(), status="published")),
    ("status-int", dict(published(), status=1)), ("status-list", dict(published(), status=["BOUND"])),
    ("at-empty", dict(published(), at="")), ("at-int", dict(published(), at=5)),
    ("consumed-not-dict", dict(published(), consumed="x")),
    ("consumed-legacy-mismatch", dict(published(), consumed={"review_content_id": B, "plan_revision": 2, "legacy": True})),
    ("consumed-revision-zero", dict(published(), consumed={"review_content_id": B, "plan_revision": 0, "legacy": False})),
    ("consumed-revision-bool", dict(published(), consumed={"review_content_id": B, "plan_revision": True, "legacy": False})),
    ("consumed-id-upper", dict(published(), consumed={"review_content_id": B.upper(), "plan_revision": 2, "legacy": False})),
    ("consumed-legacy-int", dict(published(), consumed={"review_content_id": None, "plan_revision": 2, "legacy": 1})),
    ("published-short-id", published(rcid="a" * 63)), ("published-revision-str", published(rev="3")),
    ("bound-missing-key", dict(bound(), bound={"review_content_id": A, "plan_revision": 3})),
    ("bound-bad-bundle", bound(bundle="x")),
    ("consumed-status-with-published", dict(consumed(), published={"review_content_id": A, "plan_revision": 3})),
    ("published-status-without-published", dict(published(), published=None)),
    ("published-status-with-bound", dict(published(), bound={"review_content_id": A, "bundle_id": C, "plan_revision": 3})),
    ("bound-status-without-bound", dict(bound(), bound=None)),
]
HISTORIES = [("sorted", [B, D]), ("wrong-unsorted", [D, B]), ("wrong-duplicate", [B, B]),
             ("wrong-not-hex", ["x"]), ("wrong-trail-nl", [B + "\n"]), ("wrong-str", B), ("wrong-null", None),
             ("empty", [])]


def with_history(it, hist):
    return put(it, "consumed_plan_review_content_ids", hist)


# ====================================================== validate_local_plan_review_preconditions
P = "validate_local_plan_review_preconditions"


def pre(label, it, **kw):
    add(P, label, [it], **kw)


for vl, v in VERSIONS:
    pre("ok-" + vl, item(version=v))
for vl, v in BAD_VERSIONS:
    pre("version-" + vl, item(version=v))
pre("version-checked-before-phase", item(version="1", phase="PLANNING"))
pre("version-unhashable-before-phase", item(version=["2.2"], phase=["x"]))
for ph in READY[1:] + NON_READY:
    pre("phase-" + ph.lower().replace("_", "-"), item(phase=ph))
for label, ph in OTHER_PHASES:
    pre("phase-" + label, item(phase=ph))
for label, ph in PHASE_MISSES + near_phases(NON_READY):
    pre("phase-" + label, item(phase=ph))
# the remedy of a non-ready phase: /apply-plan-review only at REVISING_PLAN with no PUBLISHED record
for ph in NON_READY:
    for rl, rec in [("none", "@absent"), ("published", published()), ("consumed", consumed()), ("bound", bound()),
                    ("status-trail", {"status": "PUBLISHED "}), ("status-lower", {"status": "published"}),
                    ("status-missing", {"at": "t"}), ("empty-dict", {}), ("wrong-str", "PUBLISHED"),
                    ("wrong-list", ["PUBLISHED"]), ("wrong-null", None), ("wrong-true", True)]:
        pre("remedy-%s-%s" % (ph.lower().replace("_", "-"), rl), item(phase=ph, plan_review_binding=rec))
pre("remedy-id-missing", item(phase="REVISING_PLAN", work_item_id="@absent"))
pre("other-phase-id-missing", item(phase="IMPLEMENTING", work_item_id="@absent"))
pre("version-id-missing", item(version="1", work_item_id="@absent"))
for label, wid in [("int", 5), ("none", None), ("quote", "it's"), ("unicode", "été"), ("list", ["w"]), ("true", True)]:
    pre("remedy-id-" + label, item(phase="REVISING_PLAN", wid=wid))
    pre("other-phase-id-" + label, item(phase="IMPLEMENTING", wid=wid))
for label, v in WRONG:
    pre("wrong-item-" + label, v)

# ============================================================== record_local_plan_review
R = "record_local_plan_review"
AUDIT = {"verdict_sha256": "f" * 64, "run_ref": "run-1", "reviewer_model": "model-x"}
FINDINGS = "Status: APPROVE\n\n## Optional findings\n\n- O1: consider a shorter name\n- O2: tidy the table\n"


def record(label, it=None, state=None, wid="w", verdict="APPROVE", bundle="bun-1", rcid=A, rnd=1, now=NOW,
           audit="@absent", text="@absent", **kw):
    if state is None:
        state = st(item() if it is None else it)
    kwargs = {"verdict": verdict, "bundle_id": bundle, "review_content_id": rcid, "round": rnd, "now": now}
    if audit != "@absent":
        kwargs["audit"] = audit
    if text != "@absent":
        kwargs["verdict_text"] = text
    add(R, label, [state, wid], kwargs, **kw)


for vd in ("APPROVE", "REVISE", "BLOCK"):
    v = vd.lower()
    record(v, verdict=vd)
    record(v + "-v21", it=item(version="2.1"), verdict=vd)
    record(v + "-wrong-phase", it=item(phase="REVISING_PLAN"), verdict=vd)
    record(v + "-wrong-version", it=item(version="1"), verdict=vd)
    record(v + "-other-items-untouched", state=st(item(), extra={"v": {"phase": "PLANNING", "x": [1]}}), verdict=vd)
    record(v + "-findings", verdict=vd, text=FINDINGS)
    record(v + "-unicode", state=st(item(wid="é"), wid="é"), wid="é", verdict=vd, now="\U0001f600", rcid=A)
    for label, rev in REVISIONS:
        record("%s-revision-%s" % (v, label), it=item(state_revision=rev), verdict=vd)
for label, vd in [("lower", "approve"), ("title", "Approve"), ("trail-space", "APPROVE "), ("trail-nl", "REVISE\n"),
                  ("empty", ""), ("reject", "REJECT"), ("blocked", "BLOCKED"), ("lead-space", " BLOCK")]:
    record("verdict-" + label, verdict=vd)
    record("verdict-%s-before-state" % label, verdict=vd, state=5)
# APPROVE: the fresh ledger, the audit, the round and the bundle id
record("approve-replaces-ledger", it=item(plan_review_stages={
    "review_content_id": B, "LOCAL_MODEL_PLAN_REVIEW": {"bundle_id": "x", "verdict": "APPROVE", "round": 1,
                                                        "completed_at": "t"},
    "MANUAL_EXTERNAL_PLAN_REVIEW": {"bundle_id": "y", "verdict": "APPROVE", "round": 1, "completed_at": "t"}}))
record("approve-legacy-ledger-keys", it=item(plan_review_stages={"local_model_plan_review": {"verdict": "APPROVE"}}))
record("approve-key-order", it={"z": 1, "phase": "AWAITING_LOCAL_PLAN_REVIEW", "work_item_id": "w",
                                "governing_workflow_version": "2.2", "plan_review_stages": None, "last_transition": "o"})
record("approve-audit", audit=AUDIT)
record("approve-audit-null", audit=None)
record("approve-audit-no-model", audit={"verdict_sha256": "f" * 64, "run_ref": None})
record("approve-audit-model-null", audit={"verdict_sha256": "f" * 64, "run_ref": "r", "reviewer_model": None})
record("approve-audit-model-empty", audit={"verdict_sha256": "f" * 64, "run_ref": "r", "reviewer_model": ""})
record("approve-audit-bad-digest", audit={"verdict_sha256": "F" * 64, "run_ref": "r"})
record("approve-audit-run-ref-int", audit={"verdict_sha256": "f" * 64, "run_ref": 5})
record("approve-audit-missing-digest", audit={"run_ref": "r"})
record("approve-audit-empty", audit={})
record("approve-audit-wrong-str", audit="abc")
record("approve-audit-wrong-list", audit=["a"])
record("approve-audit-wrong-int", audit=5)
record("revise-audit-ignored", verdict="REVISE", audit={"run_ref": "r"})
for label, b in [("empty", ""), ("null", None), ("int", 5), ("list", ["b"]), ("dict", {"b": 1}), ("hex", C)]:
    record("approve-bundle-" + label, bundle=b)
for label, rnd in [("zero", 0), ("null", None), ("str", "1"), ("true", True), ("big", 10 ** 30), ("negative", -1),
                   ("list", [1])]:
    record("approve-round-" + label, rnd=rnd)
    record("revise-round-" + label, verdict="REVISE", rnd=rnd, text=FINDINGS)
for label, rc in [("empty", ""), ("short", "a" * 63), ("upper", A.upper()), ("trail-nl", A + "\n"),
                  ("trail-space", A + " "), ("not-hex", "x"), ("unicode", "é")]:
    record("approve-rcid-" + label, rcid=rc)
    record("revise-rcid-" + label, verdict="REVISE", rcid=rc)
for label, t in [("empty", ""), ("no-section", "Status: REVISE\n"), ("empty-section", "## Optional findings\n"),
                 ("placeholder", "## Optional findings\n\n- None\n"), ("heading", "## Optional findings\n\n### O1: x\nbody\n"),
                 ("twice", "## Optional findings\n\n- O1: a\n- O1: a\n")]:
    record("approve-text-" + label, text=t)
    record("revise-text-" + label, verdict="REVISE", text=t)
record("block-text-ignored", verdict="BLOCK", text=FINDINGS)
record("text-null", text=None)
record("approve-findings-existing", text=FINDINGS, it=item(optional_findings={}))
record("approve-findings-wrong-ledger", text=FINDINGS, it=item(optional_findings=[]))
record("approve-findings-merged", text=FINDINGS, it=item(), rnd=2)
# the round counts: incremented when well formed, left alone otherwise
for label, counts in [("valid", {"plan": {"local": 1, "external": 0}, "implementation": None}),
                      ("plan-null", {"plan": None, "implementation": None}),
                      ("wrong-str", "x"), ("wrong-missing-stage", {"plan": {"local": 1, "external": 0}}),
                      ("wrong-negative", {"plan": {"local": -1, "external": 0}, "implementation": None}),
                      ("wrong-bool", {"plan": {"local": True, "external": 0}, "implementation": None})]:
    record("approve-counts-" + label, it=item(review_round_counts=counts))
    record("revise-counts-" + label, verdict="REVISE", it=item(review_round_counts=counts))
# REVISE: the CONSUMED record from this call's id and the mirror; the history
record("revise-mirror-absent", verdict="REVISE", it=item(plan_revision="@absent"))
record("revise-mirror-null", verdict="REVISE", it=item(plan_revision=None))
record("revise-mirror-str", verdict="REVISE", it=item(plan_revision="3"))
for label, rv in [("zero", 0), ("false", False), ("empty-str", ""), ("empty-list", [])]:
    record("revise-mirror-" + label, verdict="REVISE", it=item(plan_revision=rv))
record("revise-bound-record", verdict="REVISE", it=item(plan_review_binding=bound(rcid=A)))
record("revise-bound-record-consumed", verdict="REVISE",
       it=item(plan_review_binding=bound(cons=CONSUMED_B)))
record("revise-bound-record-legacy", verdict="REVISE",
       it=item(plan_review_binding=bound(cons=CONSUMED_LEGACY)))
record("approve-bound-record-kept", it=item(plan_review_binding=bound()))
for label, hist in HISTORIES:
    record("revise-history-" + label, verdict="REVISE", it=with_history(item(), hist))
record("revise-history-has-id", verdict="REVISE", it=with_history(item(), [A]))
record("revise-history-slot-int", verdict="REVISE", it=item(plan_review_binding={"consumed": {"review_content_id": 5}}))
record("approve-history-wrong-kept", it=with_history(item(), [D, B]))
record("revise-stages-kept", verdict="REVISE", it=item(plan_review_stages={"review_content_id": B,
                                                                          "LOCAL_MODEL_PLAN_REVIEW": None}))
record("revise-stages-wrong", verdict="REVISE", it=item(plan_review_stages={"review_content_id": 5}))
record("approve-stages-wrong-replaced", it=item(plan_review_stages=[1]))
for label, v in WRONG:
    record("wrong-state-" + label, state=v)
    record("wrong-work-items-" + label, state={"work_items": v})
    record("wrong-item-" + label, state=st(v))
    record("block-wrong-item-" + label, state=st(v), verdict="BLOCK")
record("wrong-state-missing-work-items", state={"schema_version": 2})
record("wrong-item-missing", state=st(item(), wid="other"))
for label, ph in PHASE_MISSES:
    record("phase-" + label, it=item(phase=ph))
record("phase-revising-published", it=item(phase="REVISING_PLAN", plan_review_binding=published()))
record("empty-strings", bundle="", rcid="", now="")
record("deep-allowed", it=item(deep=nested(120)))
record("pin-deep", it=item(deep=nested(200)), defect="DIV-NESTING")
record("pin-deep-revise", verdict="REVISE", it=item(deep=nested(200)), defect="DIV-NESTING")
record("pin-deep-block", verdict="BLOCK", it=item(deep=nested(200)), defect="DIV-NESTING")
record("pin-deepcopy-600", it=item(deep=nested(600)), defect="DIV-NESTING")
record("pin-deepcopy-block-600", verdict="BLOCK", it=item(deep=nested(600)), defect="DIV-NESTING")
record("pin-deepcopy-refused-phase-600", it=item(phase="PLANNING", deep=nested(600)), defect="DIV-NESTING")
record("verdict-unknown-deep-600", verdict="NOPE", it=item(deep=nested(600)))

# ============================================================== the retired writer and the remedy
T = "transition_to_awaiting_local_plan_review"
add(T, "always-raises", [st(item(phase="REVISING_PLAN")), "w", NOW])
add(T, "quote-id", [st(item()), "it's \"x\"", NOW])
add(T, "unicode-id", [None, "é\U0001f600", NOW])
add(T, "empty-id", [None, "", NOW])
add(T, "wrong-state-none", [None, "w", NOW])
add(T, "wrong-now-int", [5, "w", 5])
add(T, "newline-id", [{}, "a\nb", None])
RR = "_plan_review_remedy_rerun"
for label, cmd, wid in [("apply", "/apply-plan-review", "w"), ("milestone", "/milestone-plan", "w"),
                        ("empty", "", ""), ("unicode", "/x", "é"), ("braces", "{cmd}", "{w}"),
                        ("quote", "/apply-plan-review", "it's")]:
    add(RR, label, [cmd, wid])

# ============================================================== assert_plan_review_entry_phase
EP = "assert_plan_review_entry_phase"


def entry(label, it, wid="w", command="/milestone-plan", **kw):
    add(EP, label, [it, wid], {"command": command}, **kw)


for ph in READY + NON_READY:
    entry("phase-" + ph.lower().replace("_", "-"), item(phase=ph))
for label, ph in OTHER_PHASES:
    entry("phase-" + label, item(phase=ph))
    entry("phase-%s-apply" % label, item(phase=ph), command="/apply-plan-review")
for label, ph in PHASE_MISSES + near_phases(READY + NON_READY):
    entry("phase-" + label, item(phase=ph))
for vl, v in BAD_VERSIONS:
    entry("version-%s-any-phase" % vl, item(version=v, phase=["x"]))
entry("version-v21-other-phase", item(version="2.1", phase="IMPLEMENTING"))
for label, cmd in [("empty", ""), ("unicode", "/é"), ("spaces", "run it")]:
    entry("command-" + label, item(phase="MILESTONE_COMPLETE"), command=cmd)
entry("quote-id", item(phase="IMPLEMENTING"), wid="it's")
entry("unicode-id", item(phase="MILESTONE_COMPLETE"), wid="é")
for label, v in WRONG:
    entry("wrong-item-" + label, v)

# ============================================================== _plan_review_binding_for_write
FW = "_plan_review_binding_for_write"


def forwrite(label, it, wid="w", **kw):
    add(FW, label, [it, wid], **kw)


for ph in NON_READY + READY:
    pl = ph.lower().replace("_", "-")
    forwrite("none-" + pl, item(phase=ph))
    forwrite("consumed-" + pl, item(phase=ph, plan_review_binding=consumed()))
    forwrite("published-" + pl, item(phase=ph, plan_review_binding=published(cons=CONSUMED_B)))
    forwrite("bound-" + pl, item(phase=ph, plan_review_binding=bound()))
for label, ph in OTHER_PHASES + PHASE_MISSES:
    forwrite("none-phase-" + label, item(phase=ph))
    forwrite("bound-phase-" + label, item(phase=ph, plan_review_binding=bound()))
for label, ph in near_phases(["REVISING_PLAN", "AMENDING_PLAN"]):
    forwrite("none-phase-" + label, item(phase=ph))
forwrite("legacy-marker", item(phase="REVISING_PLAN", plan_review_binding=consumed(rcid=None)))
for label, rec in BAD_RECORDS:
    forwrite("bad-record-" + label, item(phase="REVISING_PLAN", plan_review_binding=rec))
forwrite("bad-record-at-planning", item(phase="PLANNING", plan_review_binding={"status": "BOUND"}))
forwrite("quote-id", item(phase="AMENDING_PLAN"), wid="it's \"x\"")
forwrite("unicode-id-bound", item(phase="PLANNING", plan_review_binding=bound()), wid="é")
forwrite("bad-record-quote-id", item(phase="PLANNING", plan_review_binding=[]), wid="it's")
for label, v in WRONG:
    forwrite("wrong-item-" + label, v)

# ============================================================== _assert_not_consumed
NC = "_assert_not_consumed"


def notc(label, it=None, rec="@published", wid="w", rcid=A, rev=3, **kw):
    it = item(phase="REVISING_PLAN") if it is None else it
    if rec == "@published":
        rec = published()
    add(NC, label, [it, rec, wid, rcid, rev], **kw)


notc("fresh")
notc("record-none", rec=None)
notc("history-has-id", it=with_history(item(), [A]))
notc("history-has-id-among", it=with_history(item(), [A, B, D]))
notc("history-other-ids", it=with_history(item(), [B, D]))
notc("history-has-id-last", it=with_history(item(), [A, B]), rcid=B)
notc("history-has-id-after-first", it=with_history(item(), [A, B, D]), rcid=B)
notc("slot-has-id", it=item(plan_review_binding=consumed(rcid=A)))
notc("slot-other-id", it=item(plan_review_binding=consumed(rcid=B)))
notc("slot-legacy", it=item(plan_review_binding=consumed(rcid=None)))
notc("slot-not-dict", it=item(plan_review_binding="x"))
notc("slot-consumed-not-dict", it=item(plan_review_binding={"consumed": [A]}))
notc("slot-id-int", it=item(plan_review_binding={"consumed": {"review_content_id": 5}}), rcid=5)
notc("history-and-slot", it=with_history(item(plan_review_binding=consumed(rcid=B)), [D]), rcid=B)
for label, hist in HISTORIES:
    notc("history-" + label, it=with_history(item(), hist))
    notc("history-%s-id-consumed" % label, it=with_history(item(), hist), rcid=B)
for label, rc in [("upper", A.upper()), ("trail-nl", A + "\n"), ("trail-space", A + " "), ("prefix", A[:63]),
                  ("lead-space", " " + A), ("int", 5), ("null", None), ("list", [A]), ("dict", {A: 1}),
                  ("true", True), ("empty", "")]:
    notc("rcid-" + label, it=with_history(item(), [A]), rcid=rc)
notc("rcid-empty-in-history", it=item(plan_review_binding={"consumed": {"review_content_id": ""}}), rcid="")
LEGACY_REC = published(cons=CONSUMED_LEGACY)
for label, rev in [("below", 1), ("equal", 2), ("above", 3), ("far-above", 10 ** 30), ("true", True),
                   ("false", False), ("zero", 0), ("negative", -1), ("wrong-str", "3"), ("wrong-null", None),
                   ("wrong-list", [3]), ("wrong-dict", {"a": 3}), ("wrong-empty-str", "")]:
    notc("legacy-revision-" + label, rec=LEGACY_REC, rev=rev)
    notc("nonlegacy-revision-" + label, rec=published(cons=CONSUMED_B), rev=rev)
notc("legacy-history-first", it=with_history(item(), [A]), rec=LEGACY_REC, rev=1)
notc("legacy-marker-one", rec=published(cons={"review_content_id": None, "plan_revision": 1, "legacy": True}), rev=1)
# a record handed in as it is (the two callers pass the shape-checked one)
for label, cons in [("legacy-one", {"legacy": 1, "plan_revision": 2}), ("legacy-str", {"legacy": "x", "plan_revision": 2}),
                    ("legacy-zero", {"legacy": 0, "plan_revision": 9}), ("legacy-null", {"legacy": None, "plan_revision": 9}),
                    ("legacy-empty-list", {"legacy": [], "plan_revision": 9}),
                    ("legacy-false", {"legacy": False, "plan_revision": 9}),
                    ("legacy-missing", {"plan_revision": 2}), ("revision-missing", {"legacy": True}),
                    ("revision-str", {"legacy": True, "plan_revision": "2"}),
                    ("revision-null", {"legacy": True, "plan_revision": None}),
                    ("revision-list", {"legacy": True, "plan_revision": [2]}),
                    ("revision-equal-list", {"legacy": True, "plan_revision": [3]}),
                    ("wrong-str", "abc"), ("wrong-list", [1]), ("wrong-int", 5), ("wrong-true", True),
                    ("wrong-empty-dict", {}), ("wrong-false", False), ("wrong-zero", 0)]:
    rv = [3] if label == "revision-equal-list" else 3
    notc("given-consumed-" + label, rec={"consumed": cons}, rev=rv)
notc("given-revision-list-pair", rec={"consumed": {"legacy": True, "plan_revision": [3, "x"]}}, rev=[3, 1])
notc("given-revision-list-unequal", rec={"consumed": {"legacy": True, "plan_revision": [None]}}, rev=[None])
notc("given-revision-list-dicts", rec={"consumed": {"legacy": True, "plan_revision": [{}]}}, rev=[{"a": 1}])
notc("given-revision-none-pair", rec={"consumed": {"legacy": True, "plan_revision": None}}, rev=None)
for label, v in [("str", "abc"), ("list", [1]), ("int", 5), ("true", True), ("false", False), ("zero", 0),
                 ("empty-dict", {}), ("empty-list", []), ("empty-str", "")]:
    notc("given-record-" + label, rec=v)
notc("given-record-history-first", it=with_history(item(), [A]), rec="abc")
notc("quote-id", it=with_history(item(), [A]), wid="it's \"x\"")
notc("legacy-quote-id", rec=LEGACY_REC, rev=2, wid="it's")
for label, v in WRONG:
    notc("wrong-item-" + label, it=v)

# ============================================================== _plan_amendment_is_open
OP = "_plan_amendment_is_open"


def opened(label, history="@absent", it=None):
    it = item(phase="AMENDING_PLAN") if it is None else it
    add(OP, label, [put(it, "amendment_history", history) if it is not None and isinstance(it, dict) else it])


opened("absent")
for label, h in [("null", None), ("empty-list", []), ("empty-str", ""), ("zero", 0), ("false", False),
                 ("empty-dict", {})]:
    opened("falsy-" + label, h)
for label, last in [("empty-entry", {}), ("resolved-null", {"resolved_at_plan_revision": None}),
                    ("resolved-int", {"resolved_at_plan_revision": 3}), ("resolved-zero", {"resolved_at_plan_revision": 0}),
                    ("resolved-false", {"resolved_at_plan_revision": False}),
                    ("resolved-empty-str", {"resolved_at_plan_revision": ""}),
                    ("resolved-empty-list", {"resolved_at_plan_revision": []}),
                    ("resolved-str", {"resolved_at_plan_revision": "3"}),
                    ("resolved-key-trail", {"resolved_at_plan_revision ": 3}),
                    ("other-keys", {"superseded_plan_revision": 2})]:
    opened("last-" + label, [last])
opened("last-open-after-resolved", [{"resolved_at_plan_revision": 2}, {}])
opened("last-resolved-after-open", [{}, {"resolved_at_plan_revision": 2}])
for label, last in [("int", 5), ("str", "x"), ("list", [1]), ("null", None), ("true", True), ("empty-list", [])]:
    opened("last-wrong-" + label, [{}, last])
for label, h in [("str", "ab"), ("dict", {"a": 1}), ("int", 5), ("true", True), ("one-char", "x")]:
    opened("history-wrong-" + label, h)
for label, v in WRONG:
    add(OP, "wrong-item-" + label, [v])

# ============================================================== ensure_plan_review_binding_marker
M = "ensure_plan_review_binding_marker"


def marker(label, it=None, state=None, wid="w", now=NOW, **kw):
    if state is None:
        state = st(item(phase="REVISING_PLAN") if it is None else it)
    add(M, label, [state, wid, now], **kw)


AMEND_OPEN = {"superseded_plan_approval": {"approved_review_content_id": B}, "superseded_plan_revision": 2}
marker("revising-legacy")
marker("amending-no-history", it=item(phase="AMENDING_PLAN"))
marker("amending-open", it=item(phase="AMENDING_PLAN", amendment_history=[AMEND_OPEN]))
marker("amending-open-second", it=item(phase="AMENDING_PLAN", amendment_history=[
    {"resolved_at_plan_revision": 1}, AMEND_OPEN]))
marker("amending-resolved", it=item(phase="AMENDING_PLAN", amendment_history=[
    dict(AMEND_OPEN, resolved_at_plan_revision=2)]))
marker("amending-resolved-zero", it=item(phase="AMENDING_PLAN", amendment_history=[
    dict(AMEND_OPEN, resolved_at_plan_revision=0)]))
marker("revising-with-open-amendment", it=item(phase="REVISING_PLAN", amendment_history=[AMEND_OPEN]))
for label, sup in [("null", None), ("empty-dict", {}), ("empty-str", ""), ("zero", 0), ("false", False),
                   ("empty-list", []), ("absent", "@absent")]:
    marker("superseded-falsy-" + label,
           it=item(phase="AMENDING_PLAN", amendment_history=[put(AMEND_OPEN, "superseded_plan_approval", sup)]))
for label, sup in [("str", "x"), ("list", [1]), ("int", 5), ("true", True)]:
    marker("superseded-wrong-" + label,
           it=item(phase="AMENDING_PLAN", amendment_history=[put(AMEND_OPEN, "superseded_plan_approval", sup)]))
for label, aid in [("absent", "@absent"), ("null", None), ("int", 5), ("list", [B]), ("empty", ""),
                   ("not-hex", "x"), ("upper", B.upper()), ("trail-nl", B + "\n")]:
    marker("approved-id-" + label, it=item(phase="AMENDING_PLAN", amendment_history=[
        dict(AMEND_OPEN, superseded_plan_approval=put({"x": 1}, "approved_review_content_id", aid))]))
for label, rv in [("absent", "@absent"), ("null", None), ("str", "2"), ("list", [2]), ("true", True),
                  ("false", False), ("zero", 0), ("negative", -1), ("big", 10 ** 30), ("dict", {"a": 2})]:
    marker("superseded-revision-" + label, it=item(phase="AMENDING_PLAN", amendment_history=[
        put(AMEND_OPEN, "superseded_plan_revision", rv)]))
for label, h in [("str", "ab"), ("dict", {"a": 1}), ("int", 5), ("last-int", [5]), ("last-null", [None])]:
    marker("amendment-history-wrong-" + label, it=item(phase="AMENDING_PLAN", amendment_history=h))
    marker("revising-amendment-history-wrong-" + label, it=item(phase="REVISING_PLAN", amendment_history=h))
for ph in ["PLANNING"] + READY:
    marker("noop-phase-" + ph.lower().replace("_", "-"), it=item(phase=ph))
for label, ph in OTHER_PHASES + PHASE_MISSES + near_phases(["REVISING_PLAN", "AMENDING_PLAN"]):
    marker("noop-phase-" + label, it=item(phase=ph))
for vl, v in VERSIONS:
    marker("version-" + vl, it=item(phase="AMENDING_PLAN", version=v))
for vl, v in BAD_VERSIONS:
    marker("noop-version-" + vl, it=item(version=v, phase="REVISING_PLAN"))
for rl, rec in [("consumed", consumed()), ("published", published()), ("bound", bound()),
                ("legacy", consumed(rcid=None))]:
    marker("noop-record-" + rl, it=item(phase="REVISING_PLAN", plan_review_binding=rec))
    marker("noop-record-amending-" + rl, it=item(phase="AMENDING_PLAN", plan_review_binding=rec,
                                                 amendment_history=[AMEND_OPEN]))
for label, rec in BAD_RECORDS:
    marker("bad-record-" + label, it=item(phase="REVISING_PLAN", plan_review_binding=rec))
marker("bad-record-at-planning-noop", it=item(phase="PLANNING", plan_review_binding=[]))
for label, rv in [("absent", "@absent"), ("null", None), ("str", "3"), ("zero", 0)]:
    marker("mirror-" + label, it=item(phase="REVISING_PLAN", plan_revision=rv))
for label, hist in HISTORIES:
    marker("history-" + label, it=with_history(item(phase="REVISING_PLAN"), hist))
    marker("amending-history-" + label, it=with_history(item(phase="AMENDING_PLAN", amendment_history=[AMEND_OPEN]), hist))
marker("amending-history-has-id", it=with_history(item(phase="AMENDING_PLAN", amendment_history=[AMEND_OPEN]), [B]))
for label, rev in REVISIONS:
    marker("revision-" + label, it=item(phase="REVISING_PLAN", state_revision=rev))
marker("key-order", it={"z": 1, "phase": "REVISING_PLAN", "last_transition": "o", "governing_workflow_version": "2.2",
                        "state_revision": 1})
marker("other-items-untouched", state=st(item(phase="REVISING_PLAN"), extra={"v": item(phase="REVISING_PLAN", wid="v")}))
marker("unicode", state=st(item(phase="REVISING_PLAN", wid="é"), wid="é"), wid="é", now="\U0001f600")
for label, v in WRONG:
    marker("wrong-state-" + label, state=v)
    marker("wrong-work-items-" + label, state={"work_items": v})
    marker("wrong-item-" + label, state=st(v))
marker("wrong-state-missing-work-items", state={"schema_version": 2})
marker("wrong-item-missing", state=st(item(), wid="other"))
marker("deep-allowed", it=item(phase="REVISING_PLAN", deep=nested(120)))
marker("pin-deep", it=item(phase="REVISING_PLAN", deep=nested(200)), defect="DIV-NESTING")
marker("pin-deepcopy-600", it=item(phase="AMENDING_PLAN", amendment_history=[AMEND_OPEN], deep=nested(600)),
       defect="DIV-NESTING")
marker("pin-noop-deep-600", it=item(phase="PLANNING", deep=nested(600)), defect="DIV-NESTING")
marker("bad-record-deep-600", it=item(phase="REVISING_PLAN", plan_review_binding=[], deep=nested(600)))

# ============================================================== bind_plan_review_bundle
BD = "bind_plan_review_bundle"
BINDING = {"review_content_id": A, "bundle_id": C, "plan_revision": 3}


def bind(label, it=None, state=None, wid="w", binding=None, now=NOW, **kw):
    if state is None:
        state = st(item(phase="REVISING_PLAN", plan_review_binding=published()) if it is None else it)
    add(BD, label, [state, wid], {"binding": dict(BINDING) if binding is None else binding, "now": now}, **kw)


def pit(phase="REVISING_PLAN", rec="@pub", **extra):
    return item(phase=phase, plan_review_binding=published() if rec == "@pub" else rec, **extra)


for ph in NON_READY:
    pl = ph.lower().replace("_", "-")
    bind("ok-" + pl, it=pit(ph))
    bind("ok-%s-consumed-other" % pl, it=pit(ph, published(cons=CONSUMED_B)))
    bind("ok-%s-legacy-above" % pl, it=pit(ph, published(cons=CONSUMED_LEGACY)))
    bind("no-record-" + pl, it=item(phase=ph))
    bind("bound-record-" + pl, it=item(phase=ph, plan_review_binding=bound()))
    bind("consumed-record-" + pl, it=item(phase=ph, plan_review_binding=consumed()))
for vl, v in VERSIONS:
    bind("version-" + vl, it=pit(version=v))
for vl, v in BAD_VERSIONS:
    bind("version-" + vl, it=pit(version=v))
bind("version-before-binding", it=pit(version="1"), binding=5)
bind("ok-v21", it=pit(version="2.1"))
# the binding's shape: a dict with exactly the three keys, values unchecked
for label, b in [("null", None), ("list", [A, C, 3]), ("str", "abc"), ("int", 5), ("empty", {}),
                 ("missing-bundle", {"review_content_id": A, "plan_revision": 3}),
                 ("extra-key", dict(BINDING, x=1)), ("key-trail", {"review_content_id ": A, "bundle_id": C, "plan_revision": 3}),
                 ("nested-repr", {"review_content_id": A, "bundle_id": [1, {"k": "it's"}]})]:
    bind("binding-" + label, binding=b)
bind("binding-checked-before-phase", it=pit("IMPLEMENTING"), binding=[])
bind("binding-key-order", binding={"plan_revision": 3, "bundle_id": C, "review_content_id": A})
for label, bun in [("null", None), ("int", 5), ("list", [C]), ("empty", ""), ("not-hex", "x")]:
    bind("bundle-" + label, binding=dict(BINDING, bundle_id=bun))
# the ready phases: only a BOUND same-content AWAITING_LOCAL_PLAN_REVIEW is a no-op
bind("ready-local-bound-same", it=item(phase=LOCAL, plan_review_binding=bound()))
bind("ready-local-bound-same-other-bundle", it=item(phase=LOCAL, plan_review_binding=bound()),
     binding=dict(BINDING, bundle_id=D, plan_revision=9))
bind("ready-local-bound-same-binding-junk", it=item(phase=LOCAL, plan_review_binding=bound()),
     binding={"review_content_id": A, "bundle_id": None, "plan_revision": "x"})
bind("ready-local-bound-other", it=item(phase=LOCAL, plan_review_binding=bound(rcid=B)))
for label, rc in [("upper", A.upper()), ("trail-nl", A + "\n"), ("trail-space", A + " "), ("prefix", A[:63]),
                  ("lead-space", " " + A), ("lead-nl", "\n" + A), ("int", 5), ("null", None), ("list", [A])]:
    bind("ready-local-bound-near-" + label, it=item(phase=LOCAL, plan_review_binding=bound()),
         binding=dict(BINDING, review_content_id=rc))
bind("ready-local-no-record", it=item(phase=LOCAL))
bind("ready-local-consumed", it=item(phase=LOCAL, plan_review_binding=consumed()))
bind("ready-local-published", it=item(phase=LOCAL, plan_review_binding=published()))
for label, rec in BAD_RECORDS:
    bind("ready-bad-record-" + label, it=item(phase=LOCAL, plan_review_binding=rec))
for ph in READY[1:]:
    pl = ph.lower().replace("_", "-")
    bind("ready-bound-same-" + pl, it=item(phase=ph, plan_review_binding=bound()))
    bind("ready-no-record-" + pl, it=item(phase=ph))
for label, ph in OTHER_PHASES + PHASE_MISSES + near_phases(READY + NON_READY):
    bind("phase-" + label, it=pit(ph))
# _plan_review_binding_for_write's refusals and the record shape
for label, rec in BAD_RECORDS:
    bind("bad-record-" + label, it=item(phase="REVISING_PLAN", plan_review_binding=rec))
# consumed content never re-binds
bind("consumed-history", it=with_history(pit(), [A]))
bind("consumed-history-other", it=with_history(pit(), [B, D]))
bind("consumed-history-has-id-last", it=with_history(pit(rec=published(rcid=D)), [A, B, D]),
     binding=dict(BINDING, review_content_id=D))
# the consumed check reads the binding's id, not the published one
bind("consumed-binding-id-other-than-published", it=with_history(pit(), [D]), binding=dict(BINDING, review_content_id=D))
bind("consumed-slot", it=pit(rec=published(cons={"review_content_id": A, "plan_revision": 2, "legacy": False})))
for label, hist in HISTORIES:
    bind("history-" + label, it=with_history(pit(), hist))
for label, rev, pub_rev, mirror in [("legacy-below", 1, 1, 1), ("legacy-equal", 2, 2, 2), ("legacy-above", 3, 3, 3),
                                     ("legacy-true", True, 1, 1), ("legacy-false", False, 0, 0)]:
    bind("revision-" + label, it=pit(rec=published(rev=pub_rev, cons=CONSUMED_LEGACY), plan_revision=mirror),
         binding=dict(BINDING, plan_revision=rev))
bind("legacy-revision-str", it=pit(rec=published(cons=CONSUMED_LEGACY)), binding=dict(BINDING, plan_revision="3"))
bind("legacy-revision-null", it=pit(rec=published(cons=CONSUMED_LEGACY)), binding=dict(BINDING, plan_revision=None))
bind("legacy-revision-list", it=pit(rec=published(cons=CONSUMED_LEGACY)), binding=dict(BINDING, plan_revision=[3]))
bind("nonlegacy-revision-below", it=pit(rec=published(cons=dict(CONSUMED_B, plan_revision=5))))
# the published content: the record's status, `published ==` the binding's pair, the mirror
bind("published-other-id", it=pit(rec=published(rcid=B)))
bind("published-other-revision", it=pit(rec=published(rev=4)))
bind("mirror-other", it=pit(plan_revision=4))
bind("mirror-absent", it=pit(plan_revision="@absent"))
bind("mirror-null", it=pit(plan_revision=None))
bind("mirror-str", it=pit(plan_revision="3"))
for label, rv in [("zero", 0), ("false", False), ("empty-str", ""), ("empty-list", [])]:
    bind("mirror-" + label, it=pit(plan_revision=rv))
bind("binding-revision-str-mirror-str", it=pit(plan_revision="3"), binding=dict(BINDING, plan_revision="3"))
bind("mirror-true", it=pit(rec=published(rev=1), plan_revision=True), binding=dict(BINDING, plan_revision=1))
bind("binding-revision-true", it=pit(rec=published(rev=1), plan_revision=1), binding=dict(BINDING, plan_revision=True))
bind("binding-revision-str", binding=dict(BINDING, plan_revision="3"))
bind("binding-revision-null", binding=dict(BINDING, plan_revision=None))
bind("binding-revision-big", it=pit(rec=published(rev=10 ** 30), plan_revision=10 ** 30),
     binding=dict(BINDING, plan_revision=10 ** 30))
for label, rc in [("upper", A.upper()), ("trail-nl", A + "\n"), ("trail-space", A + " "), ("prefix", A[:63]),
                  ("lead-space", " " + A), ("lead-nl", "\n" + A), ("int", 5), ("null", None), ("list", [A]),
                  ("empty", "")]:
    bind("binding-id-" + label, binding=dict(BINDING, review_content_id=rc))
bind("binding-id-trail-nl-published", it=pit(rec=published(rcid=A + "\n")), binding=dict(BINDING, review_content_id=A + "\n"))
bind("binding-id-trail-nl-published-consumed", it=with_history(pit(rec=published(rcid=A + "\n")), [A]),
     binding=dict(BINDING, review_content_id=A + "\n"))
bind("consumed-status-repr", it=pit(rec=consumed(rcid=B)))
bind("consumed-legacy-status-repr", it=pit(rec=consumed(rcid=None)))
bind("published-key-order-repr", it=pit(rec=dict(published(rcid=B), published={"plan_revision": 3, "review_content_id": B})))
bind("key-order", it={"z": 1, "phase": "REVISING_PLAN", "governing_workflow_version": "2.2", "plan_revision": 3,
                      "current_bundle_id": "old", "plan_review_binding": published(), "last_transition": "o"})
bind("current-bundle-new-key", it=pit())
for label, rev in REVISIONS:
    bind("revision-" + label, it=pit(state_revision=rev))
bind("other-items-untouched", state=st(pit(), extra={"v": pit(phase="PLANNING")}))
bind("unicode", state=st(pit(wid="é"), wid="é"), wid="é", now="\U0001f600")
bind("quote-id-not-published", state=st(item(phase="PLANNING", wid="it's"), wid="it's"), wid="it's")
for label, v in WRONG:
    bind("wrong-state-" + label, state=v)
    bind("wrong-work-items-" + label, state={"work_items": v})
    bind("wrong-item-" + label, state=st(v))
bind("wrong-state-missing-work-items", state={"schema_version": 2})
bind("wrong-item-missing", state=st(item(), wid="other"))
bind("deep-allowed", it=pit(deep=nested(120)))
bind("pin-deep", it=pit(deep=nested(200)), defect="DIV-NESTING")
bind("pin-deepcopy-600", it=pit(deep=nested(600)), defect="DIV-NESTING")
bind("pin-noop-deep-600", it=item(phase=LOCAL, plan_review_binding=bound(), deep=nested(600)), defect="DIV-NESTING")
bind("already-ready-deep-600", it=item(phase=LOCAL, plan_review_binding=bound(rcid=B), deep=nested(600)))
bind("consumed-deep-600", it=with_history(pit(deep=nested(600)), [A]))

# ============================================================== withdraw_plan_review
W = "withdraw_plan_review"


def withdraw(label, it=None, state=None, wid="w", now=NOW, **kw):
    if state is None:
        state = st(item(phase=LOCAL, plan_review_binding=bound()) if it is None else it)
    add(W, label, [state, wid, now], **kw)


for ph in READY:
    pl = ph.lower().replace("_", "-")
    withdraw("bound-" + pl, it=item(phase=ph, plan_review_binding=bound()))
    withdraw("no-record-" + pl, it=item(phase=ph))
    withdraw("bound-amending-" + pl, it=item(phase=ph, plan_review_binding=bound(), amendment_history=[{}]))
for ph in NON_READY:
    withdraw("not-ready-" + ph.lower().replace("_", "-"), it=item(phase=ph, plan_review_binding=consumed()))
for label, ph in OTHER_PHASES + PHASE_MISSES + near_phases(READY):
    withdraw("phase-" + label, it=item(phase=ph, plan_review_binding=bound()))
for vl, v in VERSIONS:
    withdraw("version-" + vl, it=item(version=v, plan_review_binding=bound()))
for vl, v in BAD_VERSIONS:
    withdraw("version-" + vl, it=item(version=v, plan_review_binding=bound()))
# the record is read, not shape-checked: a BOUND status with a `str` bound id is consumed as it is
withdraw("bound-consumed-carried", it=item(phase=LOCAL, plan_review_binding=bound(cons=CONSUMED_B)))
withdraw("bound-legacy-carried", it=item(phase=LOCAL, plan_review_binding=bound(cons=CONSUMED_LEGACY)))
withdraw("record-consumed", it=item(phase=LOCAL, plan_review_binding=consumed()))
withdraw("record-published", it=item(phase=LOCAL, plan_review_binding=published()))
for label, rec in [("status-trail", dict(bound(), status="BOUND ")), ("status-lower", dict(bound(), status="bound")),
                   ("status-trail-nl", dict(bound(), status="BOUND\n")),
                   ("status-lead-space", dict(bound(), status=" BOUND")),
                   ("status-missing", {"bound": bound()["bound"]}), ("status-int", dict(bound(), status=1)),
                   ("status-list", dict(bound(), status=["BOUND"])),
                   ("wrong-str", "BOUND"), ("wrong-list", [bound()]), ("wrong-null", None), ("wrong-int", 5),
                   ("empty-dict", {})]:
    withdraw("record-" + label, it=item(phase=LOCAL, plan_review_binding=rec))
for label, b in [("missing", "@absent"), ("null", None), ("str", A), ("list", [A]), ("empty", {}),
                 ("id-missing", {"plan_revision": 3}), ("id-null", {"review_content_id": None, "plan_revision": 3}),
                 ("id-int", {"review_content_id": 5, "plan_revision": 3}),
                 ("id-list", {"review_content_id": [A], "plan_revision": 3}),
                 ("id-empty", {"review_content_id": "", "plan_revision": 3}),
                 ("id-not-hex", {"review_content_id": "x", "plan_revision": 3}),
                 ("id-trail-nl", {"review_content_id": A + "\n", "plan_revision": 3}),
                 ("revision-missing", {"review_content_id": A}),
                 ("revision-null", {"review_content_id": A, "plan_revision": None}),
                 ("revision-str", {"review_content_id": A, "plan_revision": "3"}),
                 ("revision-bool", {"review_content_id": A, "plan_revision": True}),
                 ("revision-zero", {"review_content_id": A, "plan_revision": 0}),
                 ("extra-keys", {"review_content_id": A, "plan_revision": 3, "bundle_id": C, "x": 1})]:
    withdraw("bound-fact-" + label, it=item(phase=LOCAL, plan_review_binding=put(bound(), "bound", b)))
# the amendment test: open -> AMENDING_PLAN, else REVISING_PLAN
for label, h in [("open", [{}]), ("open-null", [{"resolved_at_plan_revision": None}]),
                 ("resolved", [{"resolved_at_plan_revision": 2}]), ("resolved-zero", [{"resolved_at_plan_revision": 0}]),
                 ("resolved-false", [{"resolved_at_plan_revision": False}]), ("empty", []), ("null", None),
                 ("open-last", [{"resolved_at_plan_revision": 1}, {}]),
                 ("wrong-str", "ab"), ("wrong-dict", {"a": 1}), ("wrong-int", 5), ("wrong-last-int", [5]),
                 ("wrong-last-null", [None])]:
    withdraw("amendment-" + label, it=item(phase="AWAITING_PLAN_APPROVAL", plan_review_binding=bound(),
                                           amendment_history=h))
for label, rv in [("absent", "@absent"), ("null", None), ("str", "3"), ("zero", 0)]:
    withdraw("mirror-" + label, it=item(phase=LOCAL, plan_revision=rv))
    withdraw("mirror-bound-" + label, it=item(phase=LOCAL, plan_revision=rv, plan_review_binding=bound()))
for label, hist in HISTORIES:
    withdraw("history-" + label, it=with_history(item(phase=LOCAL, plan_review_binding=bound()), hist))
    withdraw("history-legacy-" + label, it=with_history(item(phase=LOCAL), hist))
withdraw("history-has-bound-id", it=with_history(item(phase=LOCAL, plan_review_binding=bound()), [A]))
withdraw("stages-kept", it=item(phase="AWAITING_PLAN_APPROVAL", plan_review_binding=bound(), current_bundle_id=C,
                                plan_review_stages={"review_content_id": A, "LOCAL_MODEL_PLAN_REVIEW": None}))
for label, rev in REVISIONS:
    withdraw("revision-" + label, it=item(phase=LOCAL, plan_review_binding=bound(), state_revision=rev))
withdraw("key-order", it={"z": 1, "phase": LOCAL, "governing_workflow_version": "2.2", "plan_review_binding": bound(),
                          "last_transition": "o", "consumed_plan_review_content_ids": []})
withdraw("other-items-untouched", state=st(item(phase=LOCAL), extra={"v": item(phase=LOCAL, wid="v")}))
withdraw("unicode", state=st(item(phase=LOCAL, wid="é"), wid="é"), wid="é", now="\U0001f600")
withdraw("quote-id-not-ready", state=st(item(phase="PLANNING", wid="it's"), wid="it's"), wid="it's")
for label, v in WRONG:
    withdraw("wrong-state-" + label, state=v)
    withdraw("wrong-work-items-" + label, state={"work_items": v})
    withdraw("wrong-item-" + label, state=st(v))
withdraw("wrong-state-missing-work-items", state={"schema_version": 2})
withdraw("wrong-item-missing", state=st(item(), wid="other"))
withdraw("deep-allowed", it=item(phase=LOCAL, plan_review_binding=bound(), deep=nested(120)))
withdraw("pin-deep", it=item(phase=LOCAL, plan_review_binding=bound(), deep=nested(200)), defect="DIV-NESTING")
withdraw("pin-deepcopy-600", it=item(phase=LOCAL, plan_review_binding=bound(), deep=nested(600)), defect="DIV-NESTING")
withdraw("pin-deepcopy-amendment-error-600", it=item(phase=LOCAL, amendment_history=5, deep=nested(600)),
         defect="DIV-NESTING")
withdraw("not-ready-deep-600", it=item(phase="PLANNING", deep=nested(600)))

# ============================================================== assert_plan_review_withdrawal_allowed
WA = "assert_plan_review_withdrawal_allowed"
JOURNAL_PATH = ".ai-review/runtime/PLAN_APPROVAL_JOURNAL.json"
TOKEN = "0123456789abcdef0123456789abcdef"


def journal(wid="w", **over):
    j = {k: "x" for k in ("owner_token", "quiescence_authorization", "stage", "repo_root", "git_common_dir",
                          "worktree_root", "pre_procedure_head", "pre_procedure_state_b64",
                          "pre_procedure_state_sha256", "base_commit", "expected_bundle_id",
                          "expected_review_content_id", "user_confirmation", "approval_now",
                          "expected_post_state_b64", "expected_post_state_sha256", "created_at")}
    # a minted-shape owner token (32 lowercase hex characters), which the journal reader requires
    j.update(owner_token=TOKEN, schema_version=3, work_item_id=wid, applicable_paths=[],
             fifth_member_applies=False, takeover_count=0, previous_owner_tokens=[])
    j.update(over)
    return json.dumps(j, indent=2) + "\n"


def wallowed(label, explicit=True, wid="w", files=None, **kw):
    add(WA, label, [".", wid], {"explicit_id": explicit}, files={} if files is None else files, **kw)


wallowed("no-journal")
wallowed("not-explicit")
wallowed("not-explicit-no-journal", explicit=False)
wallowed("not-explicit-journal-names-item", explicit=False, files={JOURNAL_PATH: journal()})
wallowed("not-explicit-journal-corrupt", explicit=False, files={JOURNAL_PATH: "{"})
wallowed("not-explicit-quote-id", explicit=False, wid="it's \"x\"")
wallowed("journal-names-item", files={JOURNAL_PATH: journal()})
wallowed("journal-names-other", files={JOURNAL_PATH: journal("v")})
for label, jid in [("upper", "W"), ("trail-space", "w "), ("trail-nl", "w\n"), ("prefix", "")]:
    wallowed("journal-near-" + label, files={JOURNAL_PATH: journal(jid)})
wallowed("journal-unicode", wid="é", files={JOURNAL_PATH: journal("é")})
wallowed("journal-quote-id", wid="it's", files={JOURNAL_PATH: journal("it's")})
wallowed("journal-corrupt", files={JOURNAL_PATH: "{"})
wallowed("journal-empty-file", files={JOURNAL_PATH: ""})
wallowed("journal-not-utf8", files={JOURNAL_PATH: b"\xff\xfe"})
wallowed("journal-list", files={JOURNAL_PATH: "[]"})
wallowed("journal-schema-old", files={JOURNAL_PATH: journal(schema_version=2)})
wallowed("journal-id-int", files={JOURNAL_PATH: journal(5)})
wallowed("journal-id-null", files={JOURNAL_PATH: journal(None)})
wallowed("journal-missing-fields", files={JOURNAL_PATH: journal(takeover_count=True)})
for label, tok in [("not-hex", "x"), ("upper", TOKEN.upper()), ("short", TOKEN[:31]), ("trail-nl", TOKEN + "\n")]:
    wallowed("journal-token-" + label, files={JOURNAL_PATH: journal(owner_token=tok)})
wallowed("journal-directory", files={JOURNAL_PATH + "/x": "1"})
wallowed("journal-dangling-symlink", files={JOURNAL_PATH: {"symlink": "missing.json"}})

# ============================================================== validate_local_plan_review_preconditions_bound
BB = "validate_local_plan_review_preconditions_bound"
BUNDLE = {
    ".ai-review/wi-1/current/files/plan.md": base64.b64decode("IyBQbGFuCg=="),
    ".ai-review/wi-1/current/MANIFEST.md": base64.b64decode(
        "IyBSZXZpZXcgYnVuZGxlIG1hbmlmZXN0CgpzdGFnZTogcGxhbgp3b3JrX2l0ZW1faWQ6IHdpLTEKcGxhbl9yZXZpc2lvbjogMgpidW5kbGVf"
        "aWQ6IGRiYmMxOTFlYmI3NTY3MzU5MThlMDI4ZTc0Y2NmMzRiOGI3OTIwMzA4NGNjMjJmYTc0NWQzNjU1MzI3NTBjOTgKcmV2aWV3X2NvbnRl"
        "bnRfaWQ6IGFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWEK"),
    ".ai-review/wi-1/review-bundle.tar.gz": base64.b64decode(
        "H4sIAAAAAAAC/+3VPU+EMAAGYOb+iibOev2gFNgcNHHQGHUntBTTCD0DnPf37aGLFz8GPaLxfZYCgUJ4y4vdDIML0yo5IBZppeYx2h/f2dap0Al"
        "VyQI241QP8ZbJ/2Rf8788vbo4P7u9O+mbg+SfpemH+Usl3ubPOVcxf4b8D+6I3rgn77bUbELTOdrXwbdunAiJ7+XelfSxqwPZroeHyk+ur3xT0q0"
        "/5mR3vBritaNfh5IK8jLBfEJjjOUFd8ZolWmpCp47JnKnU2tbmZrc6EIwyfK4L0Rb61Q1MlNKCq2YLXIyzM9U2XWY4uKc56y/iSTwyfff+s6Nq1/"
        "S/5wpydH/y+e/+6h//g/wVf/H1bGXv2BMoP+X6f/rXcGjCAEAAAAAAAAAAAAAAAAA/rhnqhfm7QAoAAA="),
    "docs/registry.json": base64.b64decode("eyJ3b3JrX2l0ZW1faWQiOiAid2ktMSIsICJwbGFuX3JldmlzaW9uIjogMn0="),
}
BUNDLE_ID = "dbbc191ebb756735918e028e74ccf34b8b79203084cc22fa745d365532750c98"
STATE_PATH = "docs/ai-workflow/WORKFLOW_STATE.json"
SEAM = {"plan_id": A}


def bitem(phase=LOCAL, rec="@bound", wid="wi-1", **extra):
    rec = bound(rcid=A, bundle=BUNDLE_ID, rev=2, pub=None) if rec == "@bound" else rec
    it = {"work_item_id": wid, "work_item_type": "process", "governing_workflow_version": "2.2", "phase": phase,
          "plan_revision": 2, "state_revision": 5, "registry_path": "docs/registry.json",
          "current_bundle_id": BUNDLE_ID}
    if rec != "@absent":
        it["plan_review_binding"] = rec
    it.update(extra)
    return it


def bstate(it=None, items=None):
    return json.dumps({"schema_version": 1, "active_work_item_id": None,
                       "work_items": {"wi-1": bitem() if it is None else it} if items is None else items},
                      indent=2) + "\n"


def bound_case(label, work_item=None, state="@default", seam=SEAM, bundle=True, extra_files=None, **kw):
    files = dict(BUNDLE) if bundle else {}
    if state == "@default":
        state = bstate()
    if state is not None:
        files[STATE_PATH] = state
    files.update(extra_files or {})
    add(BB, label, [".", bitem() if work_item is None else work_item, seam], files=files, **kw)


bound_case("bound")
bound_case("bound-advisory", state=bstate(bitem(current_bundle_id=D)))
bound_case("bound-pointer-null", state=bstate(bitem(current_bundle_id=None)))
bound_case("drift", seam={"plan_id": B})
bound_case("not-canned", seam={})
bound_case("seam-raises", seam={"plan_id": {"raise": ["PlanRevisionMismatchError", "m"]}})
bound_case("unverified-no-bundle", bundle=False)
bound_case("legacy-ready-no-record", state=bstate(bitem(rec="@absent")))
bound_case("legacy-ready-no-record-no-bundle", state=bstate(bitem(rec="@absent")), bundle=False)
bound_case("file-consumed-at-ready", state=bstate(bitem(rec=consumed(rcid=B))))
bound_case("file-record-malformed", state=bstate(bitem(rec={"status": "BOUND"})))
bound_case("file-mirror-other", state=bstate(bitem(plan_revision=3)))
for ph in ["PLANNING", "REVISING_PLAN", "IMPLEMENTING"]:
    bound_case("file-phase-" + ph.lower().replace("_", "-"), state=bstate(bitem(phase=ph)))
for ph in READY[1:]:
    bound_case("file-ready-" + ph.lower().replace("_", "-"), state=bstate(bitem(phase=ph)))
bound_case("file-absent", state=None)
bound_case("file-corrupt", state="{")
bound_case("file-list", state="[]")
bound_case("file-item-missing", state=bstate(items={"wi-2": bitem(wid="wi-2")}))
bound_case("file-work-items-list", state=json.dumps({"work_items": [bitem()]}))
# the work item handed in is checked first, before any file is read
for vl, v in BAD_VERSIONS:
    bound_case("item-version-" + vl, work_item=put(bitem(), "governing_workflow_version", v), state=None)
for ph in ["PLANNING", "REVISING_PLAN", "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW"]:
    bound_case("item-phase-" + ph.lower().replace("_", "-"), work_item=bitem(phase=ph), state=None)
for label, ph in PHASE_MISSES:
    bound_case("item-phase-" + label, work_item=put(bitem(), "phase", ph), state=None)
bound_case("item-revising-published", work_item=bitem(phase="REVISING_PLAN", rec=published()), state=None)
bound_case("item-id-missing", work_item=put(bitem(), "work_item_id", "@absent"))
bound_case("item-id-other", work_item=bitem(wid="wi-2"))
bound_case("item-id-other-in-file", work_item=bitem(wid="wi-2"),
           state=bstate(items={"wi-1": bitem(), "wi-2": bitem(wid="wi-2", phase="PLANNING")}))
for label, v in WRONG:
    bound_case("wrong-item-" + label, work_item=v, state=None)
# a work item id that is not a str is looked up in the file's work_items as Python does
for label, wid in [("int", 5), ("null", None), ("true", True), ("zero", 0), ("list", ["wi-1"]), ("dict", {"a": 1}),
                   ("big", 10 ** 30)]:
    bound_case("id-%s-dict-items" % label, work_item=bitem(wid=wid))
LIST_ITEMS = json.dumps({"work_items": [bitem(phase="PLANNING"), "s", bitem()]})
for label, wid in [("zero", 0), ("one", 1), ("true", True), ("false", False), ("negative", -1), ("negative-two", -2),
                   ("out-of-range", 3), ("negative-out-of-range", -4), ("big", 10 ** 30), ("null", None),
                   ("list", [0])]:
    bound_case("id-%s-list-items" % label, work_item=bitem(wid=wid), state=LIST_ITEMS,
               defect="DIV-NONSTR-WORK-ITEM-ID" if label == "negative" else None)
for label, wid in [("zero", 0), ("negative", -1), ("out-of-range", 2), ("null", None)]:
    bound_case("id-%s-str-items" % label, work_item=bitem(wid=wid), state=json.dumps({"work_items": "ab"}))
bound_case("id-int-null-items", work_item=bitem(wid=0), state=json.dumps({"work_items": None}))
bound_case("id-int-no-file", work_item=bitem(wid=0), state=None)
bound_case("id-int-list-items-not-ready", work_item=bitem(wid=0),
           state=json.dumps({"work_items": [bitem(phase=["x"])]}))
for label, ph in PHASE_MISSES[:4] + near_phases(READY):
    bound_case("id-int-list-items-phase-" + label, work_item=bitem(wid=0),
               state=json.dumps({"work_items": [bitem(phase=ph)]}))
bound_case("id-int-list-items-phase-absent", work_item=bitem(wid=0),
           state=json.dumps({"work_items": [{"work_item_id": 0}]}))

# ============================================================== added for the first mutant survivors
# the revision step runs before the ledger check: a bad revision and a bad audit name the revision
record("approve-audit-bad-digest-revision-str", audit={"verdict_sha256": "F" * 64, "run_ref": "r"},
       it=item(state_revision="3"))
# list membership of a non-str id: an `int` is not the `str` of its digits
notc("slot-id-str-five-rcid-int", it=item(plan_review_binding={"consumed": {"review_content_id": "5"}}), rcid=5)
# a truthy `legacy` that is not `True`, at or below the marker
notc("given-consumed-legacy-one-at-marker", rec={"consumed": {"legacy": 1, "plan_revision": 9}}, rev=3)
notc("given-consumed-legacy-str-at-marker", rec={"consumed": {"legacy": "x", "plan_revision": 9}}, rev=3)
# `True <= 1`: Python orders a bool as the int it is
notc("legacy-marker-one-revision-true", rec=published(cons={"review_content_id": None, "plan_revision": 1,
                                                            "legacy": True}), rev=True)
# two `str` revisions order, and the refusal prints them with `str()`
notc("given-revision-str-pair", rec={"consumed": {"legacy": True, "plan_revision": "2"}}, rev="1")
# a ready item whose record is not BOUND has no `bound` fact to compare, even with a null binding id
bind("ready-local-consumed-binding-id-null", it=item(phase=LOCAL, plan_review_binding=consumed()),
     binding=dict(BINDING, review_content_id=None))
bind("ready-local-published-binding-id-null", it=item(phase=LOCAL, plan_review_binding=published()),
     binding=dict(BINDING, review_content_id=None))
# a bound id of digits only and the `int` of those digits are not equal
bind("ready-local-bound-near-int-digits", it=item(phase=LOCAL, plan_review_binding=bound(rcid="1" * 64)),
     binding=dict(BINDING, review_content_id=int("1" * 64)))


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("ps5n-*"):
        if old.name not in CASES:
            shutil.rmtree(old)
    for cid, case in CASES.items():
        d = out / cid
        d.mkdir(exist_ok=True)
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        tree = d / "input"
        if tree.exists():
            shutil.rmtree(tree)
        for rel, content in INPUTS.get(cid, {}).items():
            path = tree / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(content, dict) and "symlink" in content:
                path.symlink_to(content["symlink"])
            elif isinstance(content, bytes):
                path.write_bytes(content)
            else:
                with open(path, "w", encoding="utf-8", newline="") as handle:
                    handle.write(content)
        if cid in INPUTS and not INPUTS[cid]:
            tree.mkdir(parents=True, exist_ok=True)
            (tree / ".keep").write_text("")
    pins = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else None
    if pins:
        pins.write_text("".join(f"{c} {d}\n" for c, d in sorted(DEFECTS.items())))
    print(len(CASES), "cases,", len(DEFECTS), "pins declared up front")


if __name__ == "__main__":
    main()
