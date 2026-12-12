#!/usr/bin/env python3
"""Write the `protocol-p5a-*` cases of slice P5a (`case.json` and, where a case reads a tree, its
`input/`) into OUTDIR, the full set before the trim; `parity.py record OUTDIR` writes `expected/`.
Deterministic. WT is the checkout whose frozen `scripts/` the cases are built against.

Families (function cases through `py_call` unless noted):
- `decide`: `decide(repo_root, state, work_item_id, expect_state_identity)` with the state as an
  argument and the config, bundle markers and registry in `input/`; every no-item row, every
  `(phase, gv)` pair whose catalogue chain slice P5a ports (rows 2, 3, 4, 6a, 7, and 5 before 7),
  rows 5 and 6 at every pair where they come first, each refusal of `decide`, value-level near
  misses of the work item id, the identity, the phase and the `gv`;
- `op-next-action`: `op_next_action` over a state file (the state read, then `decide`);
- `evaluate`: `evaluate_catalogue`, with the `(row, function)` calls the evaluation reached;
- `context-call`: `_Context.call` over canned thunks, one case per catalogue row (every declared
  function, every declared class, an undeclared class, a builtin, an undeclared function), and the
  memo paths;
- `context-method`: `_Context.base_commit`, `registry()`, `regenerate_implementation_command()`;
- `modules`: `_CONDITION_FUNCTION_MODULES`; `gate-blocked`: `_gate_blocked`;
- `e2e-*`: CLI cases (`next-action` through the script and the Rust binary).

Usage: gen_cases.py WT OUTDIR"""
import base64
import copy
import json
import os
import pathlib
import sys

WT = pathlib.Path(sys.argv[1]).resolve()
sys.path.append(str(WT / "rust" / "parity"))
from oracle import frozen_scripts  # noqa: E402  (the frozen Python, never the installed scripts/)
OUT = pathlib.Path(sys.argv[2])
sys.path[:0] = [str(frozen_scripts()), str(WT / "rust/parity")]
sys.dont_write_bytecode = True
import workflow_state as ws  # noqa: E402
import workflow_protocol as p  # noqa: E402
import workflow_test_harness as h  # noqa: E402

sys.path.insert(0, str(WT / "rust/parity/tools/protocol_p8"))
import finalize as P8  # noqa: E402  (the internal-error runner and its note)

W = "parity_wrappers."
FUNCS = {
    "decide": (W + "p5a_decide", "protocol.decide"),
    "op-next-action": (W + "p5a_op_next_action", "protocol.op_next_action"),
    "evaluate": (W + "p5a_evaluate_catalogue", "protocol.evaluate_catalogue"),
    "context-call": (W + "p5a_context_call", "protocol._Context.call"),
    "context-method": (W + "p5a_context_method", "protocol._Context.method"),
    "modules": (W + "p5a_condition_function_modules", "protocol._CONDITION_FUNCTION_MODULES"),
    "gate-blocked": (W + "p5a_gate_blocked", "protocol._gate_blocked"),
    "decision": (W + "p5a_decision", "protocol._decision"),
}
cases = []
seen = set()


def add(fn, name, args, kwargs=None, **extra):
    cid = "protocol-p5a-%s-%s" % (fn, name)
    assert cid not in seen, cid
    seen.add(cid)
    cases.append((cid, fn, args, kwargs or {}, name, extra))


STATE = ws.DEFAULT_STATE_PATH.as_posix()
CONFIG = ws.DEFAULT_CONFIG_PATH.as_posix()
BIG = 10 ** 30
BASE_REPO = {"commits": [{"id": "base", "message": "commit\n", "files": {"f-base": "base\n"}}]}
ACTIVATED_REPO = {"commits": [{"id": "base", "message": "activate\n\nWorkflow-Activation: 2.2\n",
                               "files": {"f-base": "base\n"}}]}
ROLLED_BACK_REPO = {"commits": [{"id": "base", "message": "roll back\n\nWorkflow-Rollback: 2.2\n",
                                 "files": {"f-base": "base\n"}}]}
ZERO = "0" * 40
PHASES = sorted(ws.KNOWN_PHASES)
VERSIONS = ("1", "2.1", "2.2")


def slug(text):
    return text.lower().replace("_", "-").replace(".", "")


def dumps(v):
    return json.dumps(v, indent=2) + "\n"


def item(phase="PLANNING", gv="2.2", **kw):
    kw.setdefault("base_commit", ZERO)
    kw.setdefault("work_item_id", "wi")
    return h.base_work_item(phase=phase, governing_workflow_version=gv, state_revision=1, **kw)


def state(active="wi", **items):
    s = h.base_state(**items)
    s["active_work_item_id"] = active
    return s


def config(default, supported=("1", "2.1", "2.2")):
    return dumps({"schema_version": 1, "default_workflow_version": default, "supported_versions": list(supported)})


def ident(s, wid="wi"):
    return p.state_identity(wid, s)


def covered_chain(phase, gv):
    """The rows covering (phase, gv) in catalogue order."""
    return [r.row_id for r in p.CATALOGUE if not r.no_item and r.covers(phase, gv)]


P5A_ROWS = {"1", "1b", "1a", "2", "3", "4", "5", "6", "6a", "7"}

# ================================================================== decide
D = "decide"


def dec(name, st, wid=None, expect=None, inp=None, repo=BASE_REPO, **extra):
    args = [".", st]
    if wid is not None or expect is not None:
        args.append(wid)
    if expect is not None:
        args.append(expect)
    add(D, name, args, input=inp, repo=repo, **extra)


# -- no item: rows 1, 1b, 1a over the config
NO_ITEM = state(active=None)
dec("no-item-no-config-no-repo-git-fails", NO_ITEM, repo=None)
dec("no-item-no-config", NO_ITEM)
dec("no-item-no-config-activated-refused", NO_ITEM, repo=ACTIVATED_REPO)
dec("no-item-no-config-rolled-back-refused", NO_ITEM, repo=ROLLED_BACK_REPO)
dec("no-item-corrupt-config-activated-refused", NO_ITEM, inp={CONFIG: "{bad"}, repo=ACTIVATED_REPO)
for default in ("2.2", "2.1", "1"):
    dec("no-item-default-%s" % slug(default), NO_ITEM, inp={CONFIG: config(default)})
    dec("no-item-default-%s-no-repo" % slug(default), NO_ITEM, inp={CONFIG: config(default)}, repo=None)
# value-level near misses of the default (each listed in supported_versions, so the config is valid)
for tag, default in (("2-2-space", "2.2 "), ("space-2-2", " 2.2"), ("2-2-newline", "2.2\n"), ("2-1-newline", "2.1\n"),
                     ("2-10", "2.10"), ("2", "2"), ("empty", ""), ("fullwidth-2-2", "２.２"), ("2-2-0", "2.2.0"),
                     ("v2-2", "v2.2"), ("2-1-space", "2.1 "), ("1-0", "1.0"), ("multibyte", "2.2é")):
    dec("no-item-default-%s" % tag, NO_ITEM, inp={CONFIG: config(default, ("1", "2.1", "2.2", default))})
dec("no-item-default-2-2-supported-only", NO_ITEM, inp={CONFIG: config("2.2", ("2.2",))})
# a config that refuses or is not read
dec("no-item-config-bad-schema-refused", NO_ITEM, inp={CONFIG: dumps({"schema_version": 2})})
dec("no-item-config-default-unsupported-refused", NO_ITEM, inp={CONFIG: config("2.3")})
dec("no-item-config-supported-not-list-refused", NO_ITEM,
    inp={CONFIG: dumps({"schema_version": 1, "default_workflow_version": "2.2", "supported_versions": "2.2"})})
dec("no-item-config-default-int-refused", NO_ITEM,
    inp={CONFIG: dumps({"schema_version": 1, "default_workflow_version": 2, "supported_versions": ["2.2"]})})
dec("no-item-config-list-attribute-error", NO_ITEM, inp={CONFIG: "[]\n"})
dec("no-item-config-null-defaults", NO_ITEM, inp={CONFIG: "null\n"})
dec("no-item-config-corrupt-defaults", NO_ITEM, inp={CONFIG: "{bad"})
dec("no-item-config-empty-defaults", NO_ITEM, inp={CONFIG: ""})
dec("no-item-config-not-utf8", NO_ITEM, inp={CONFIG: {"base64": base64.b64encode(b"\xff{}").decode()}})
dec("no-item-config-directory", NO_ITEM, inp={CONFIG + "/x": ""})
dec("no-item-config-unreadable", NO_ITEM, inp={CONFIG: config("2.2")}, chmod={CONFIG: "0o000"})
# the no-item snapshot: the sorted ids, whatever work_items holds
for tag, items in (("two", {"b": item(work_item_id="b"), "a": item(work_item_id="a")}), ("empty", {}),
                   ("multibyte", {"é": item(work_item_id="é"), "z": item(work_item_id="z"), "A": item(work_item_id="A")})):
    s = h.base_state(**items)
    dec("no-item-ids-" + tag, s, inp={CONFIG: config("2.2")})
for tag, value in (("null", None), ("absent", "ABSENT"), ("list", ["b", "a"]), ("list-mixed", ["a", 1]),
                   ("str", "ba"), ("zero", 0), ("false", False)):
    s = {"schema_version": 1, "active_work_item_id": None}
    if value != "ABSENT":
        s["work_items"] = value
    dec("no-item-work-items-" + tag, s, inp={CONFIG: config("2.2")})
s = {"schema_version": 1, "work_items": {}}
dec("no-item-active-absent", s, inp={CONFIG: config("2.2")})
dec("no-item-explicit-none-active-none", NO_ITEM, None, inp={CONFIG: config("2.2")})
# --expect-state-identity with no item
for tag, value in (("hex", "0" * 64), ("empty", ""), ("int", 0), ("false", False)):
    dec("no-item-expect-%s-invalid-request" % tag, NO_ITEM, None, value, inp={CONFIG: config("2.2")})
dec("state-list-attribute-error", [], None)
dec("state-str-attribute-error", "x", None)

# -- every pair of the catalogue whose chain ends inside slice P5a (rows 5 and 7 at PLANNING/AMENDING)
full_pairs = []
for phase in PHASES:
    for gv in VERSIONS:
        chain = covered_chain(phase, gv)
        upto = []
        for r in chain:
            upto.append(r)
            if p.ROWS_BY_ID[r].unconditional:
                break
        if set(upto) <= P5A_ROWS:
            full_pairs.append((phase, gv))
            dec("pair-%s-%s" % (slug(phase), slug(gv)), state(wi=item(phase, gv)))
assert len(full_pairs) == 33, len(full_pairs)
# the same decisions named explicitly, with the active pointer elsewhere or unset, and without a repository
for phase, gv in (("PLANNING", "2.2"), ("LEGACY_READY", "1"), ("SELF_REVIEWING_PLAN", "2.1")):
    tag = "%s-%s" % (slug(phase), slug(gv))
    dec("explicit-%s" % tag, state(active="other", wi=item(phase, gv), other=item(work_item_id="other")), "wi")
    dec("explicit-%s-active-none" % tag, state(active=None, wi=item(phase, gv)), "wi")
    dec("no-repo-%s" % tag, state(wi=item(phase, gv)), repo=None)
# the work item id's text in the row texts (ids the state holds as keys)
for tag, wid in (("space", "a b"), ("multibyte", "é"), ("newline", "wi\n"), ("empty", ""), ("upper", "WI"),
                 ("quote", "it's"), ("long-65", "w" * 65)):
    dec("id-text-legacy-ready-%s" % tag, state(active=wid, **{wid: item("LEGACY_READY", "1", work_item_id=wid)}))
    dec("id-text-planning-2-2-%s" % tag, state(active=wid, **{wid: item("PLANNING", "2.2", work_item_id=wid)}))

# -- rows 5 and 6 at every pair where they come first
REJECTED_SCOPED = {".ai-review/wi/REJECTED": "withdrawn by the reviewer\n"}
AT = "2000-01-01T00:00:00Z"
BOUND = {"status": "BOUND", "at": AT, "consumed": None, "published": None,
         "bound": {"plan_revision": 1, "review_content_id": "a" * 64, "bundle_id": "b" * 64}}
PUBLISHED = {"status": "PUBLISHED", "at": AT, "consumed": None, "bound": None,
             "published": {"plan_revision": 1, "review_content_id": "a" * 64}}
CONSUMED = {"status": "CONSUMED", "at": AT, "published": None, "bound": None,
            "consumed": {"plan_revision": 1, "review_content_id": "a" * 64, "legacy": False}}
for phase in sorted(p.TWO_STAGE_PLAN_PHASES):
    for gv in ("2.1", "2.2"):
        tag = "%s-%s" % (slug(phase), slug(gv))
        ready = phase in p.PLAN_READY_PHASES
        record = PUBLISHED if ready else BOUND
        dec("row-5-inconsistent-%s" % tag, state(wi=item(phase, gv, plan_review_binding=record)))
for phase, record, tag in (("AWAITING_LOCAL_PLAN_REVIEW", CONSUMED, "consumed"),
                           ("AWAITING_PLAN_APPROVAL", dict(BOUND, status="BOGUS"), "bogus-refused"),
                           ("PLANNING", dict(BOUND, status="bound"), "lower-bound-refused"),
                           ("PLANNING", dict(BOUND, status="BOUND "), "bound-space-refused"),
                           ("PLANNING", PUBLISHED, "published"), ("AMENDING_PLAN", CONSUMED, "consumed"),
                           ("PLANNING", dict(BOUND, at=""), "at-empty-refused")):
    dec("row-5-record-%s-%s" % (slug(phase), tag), state(wi=item(phase, "2.2", plan_review_binding=record)))
for tag, record in (("list", []), ("str", "BOUND"), ("no-status", {}), ("int", 1)):
    dec("row-5-malformed-record-%s-refused" % tag, state(wi=item("PLANNING", "2.2", plan_review_binding=record)))
    dec("row-5-malformed-record-%s-ready-refused" % tag,
        state(wi=item("AWAITING_PLAN_APPROVAL", "2.2", plan_review_binding=record)))
dec("row-5-registry-missing-passes", state(wi=item("PLANNING", "2.2", registry_path="reg.json")))
dec("row-5-registry-corrupt-passes", state(wi=item("AMENDING_PLAN", "2.1", registry_path="reg.json")),
    inp={"reg.json": "{bad"})
dec("row-5-registry-plan-revision-zero-refused", state(wi=item("PLANNING", "2.2", registry_path="reg.json")),
    inp={"reg.json": dumps({"plan_revision": 0})})
dec("row-5-ready-no-bundle-then-6", state(wi=item("AWAITING_LOCAL_PLAN_REVIEW", "2.2")), inp=REJECTED_SCOPED)
dec("row-5-id-upper-passes", state(active="A", A=item("PLANNING", "2.2", work_item_id="A")))
dec("row-5-id-newline-passes", state(active="wi\n", **{"wi\n": item("PLANNING", "2.2", work_item_id="wi\n")}))
dec("row-5-v1-not-reached", state(wi=item("PLANNING", "1", plan_review_binding=BOUND)))

row6_pairs = []
for phase in PHASES:
    for gv in VERSIONS:
        chain = covered_chain(phase, gv)
        if "6" not in chain:
            continue
        before = chain[:chain.index("6")]
        if any(p.ROWS_BY_ID[r].unconditional for r in before):
            continue  # row 4 decides first
        row6_pairs.append((phase, gv))
        tag = "%s-%s" % (slug(phase), slug(gv))
        dec("row-6-rejected-%s" % tag, state(wi=item(phase, gv)), inp=REJECTED_SCOPED)
for phase, gv in (("AWAITING_EXTERNAL_PLAN_REVIEW", "1"), ("REVISING_PLAN", "2.2"), ("AWAITING_LOCAL_PLAN_REVIEW", "2.1"),
                  ("APPLYING_REVIEW_FEEDBACK", "2.1")):
    tag = "%s-%s" % (slug(phase), slug(gv))
    dec("row-6-flat-%s" % tag, state(wi=item(phase, gv)), inp={".ai-review/REJECTED": "flat\n"})
    dec("row-6-empty-marker-%s" % tag, state(wi=item(phase, gv)), inp={".ai-review/wi/REJECTED": ""})
    dec("row-6-unsearchable-%s" % tag, state(wi=item(phase, gv)), inp={".ai-review/wi/REJECTED": "x\n"},
        chmod={".ai-review/wi": "0o000"})
dec("row-6-marker-directory", state(wi=item("APPLYING_REVIEW_FEEDBACK", "2.2")), inp={".ai-review/wi/REJECTED/x": ""})
dec("row-6-marker-unreadable", state(wi=item("APPLYING_REVIEW_FEEDBACK", "1")), inp={".ai-review/wi/REJECTED": "x\n"},
    chmod={".ai-review/wi/REJECTED": "0o000"})
dec("row-6-marker-not-utf8", state(wi=item("AWAITING_EXTERNAL_PLAN_REVIEW", "1")),
    inp={".ai-review/wi/REJECTED": {"base64": base64.b64encode(b"\xff\n").decode()}})
dec("row-6-marker-multibyte", state(wi=item("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "2.1")),
    inp={".ai-review/wi/REJECTED": "  rejeté \n\n"})
dec("row-6-marker-symlink-loop", state(wi=item("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "2.2")),
    inp={".ai-review/wi/REJECTED": ("symlink", "REJECTED")})
dec("row-6-marker-dangling", state(wi=item("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "1")),
    inp={".ai-review/wi/REJECTED": ("symlink", "nowhere")})
dec("row-6-ai-review-is-file", state(wi=item("AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW", "2.2")),
    inp={".ai-review": "x\n"})
dec("row-6-invalid-id-refused", state(active="A", A=item("APPLYING_REVIEW_FEEDBACK", "2.2", work_item_id="A")))
dec("row-6-unported-next-row", state(wi=item("APPLYING_REVIEW_FEEDBACK", "2.2")))  # row 35a since slice P5d

# -- decide's refusals, in Python's order, and their near misses
GOOD = state(wi=item())
dec("unknown-id-named", GOOD, "other")
for tag, wid in (("upper", "WI"), ("space", "wi "), ("newline", "wi\n"), ("empty", ""), ("prefix", "w"),
                 ("int", 1), ("true", True), ("zero", 0), ("big", BIG), ("list", ["wi"]), ("dict", {})):
    dec("unknown-id-%s" % tag, GOOD, wid)
dec("unknown-id-active", state(active="gone", wi=item()))
dec("unknown-id-active-list", state(active=["wi"], wi=item()))
dec("unknown-id-work-items-null", {"schema_version": 1, "active_work_item_id": "wi", "work_items": None})
dec("unknown-id-work-items-absent", {"schema_version": 1, "active_work_item_id": "wi"})
right = ident(GOOD)
dec("identity-current", GOOD, "wi", right)
dec("identity-current-active", GOOD, None, right)
for tag, value in (("upper", right.upper()), ("short", right[:-1]), ("newline", right + "\n"), ("space", " " + right),
                   ("zeros", "0" * 64), ("empty", ""), ("int", 1), ("list", [right]), ("other-item", "f" * 64)):
    dec("identity-stale-%s" % tag, GOOD, "wi", value)
other = state(wi=item(), other=item(work_item_id="other"))
dec("identity-of-other-item-stale", other, "wi", ident(other, "other"))
dec("identity-stale-before-gv", state(wi=item(gv="9.9")), "wi", "0" * 64)
dec("identity-current-then-gv", state(wi=item(gv="9.9")), "wi", ident(state(wi=item(gv="9.9"))))
for tag, gv in (("9-9", "9.9"), ("2-2-space", "2.2 "), ("space-2-2", " 2.2"), ("2-2-newline", "2.2\n"), ("2-10", "2.10"),
                ("empty", ""), ("fullwidth", "２.２"), ("2-2-0", "2.2.0"), ("v2-2", "v2.2"), ("1-0", "1.0"),
                ("null", None), ("int-1", 1), ("int-2", 2), ("true", True), ("list", ["2.2"]), ("dict", {"2.2": 1}),
                ("big", BIG)):
    dec("gv-not-applicable-%s" % tag, state(wi=item(gv=gv)))
s = state(wi=item())
del s["work_items"]["wi"]["governing_workflow_version"]
dec("gv-absent-not-applicable", s)
dec("gv-before-phase", state(wi=item(phase="bogus", gv="9.9")))
for tag, phase in (("lower", "planning"), ("space", "PLANNING "), ("newline", "PLANNING\n"), ("empty", ""),
                   ("fullwidth", "ＰLANNING"), ("prefix", "PLAN"), ("null", None), ("int", 1), ("true", True),
                   ("list", ["PLANNING"]), ("dict", {}), ("big", BIG), ("vocabulary-typo", "SELF_REVIEWING_PLANS")):
    dec("phase-unknown-%s" % tag, state(wi=item(phase=phase)))
s = state(wi=item())
del s["work_items"]["wi"]["phase"]
dec("phase-absent-unknown", s)
for tag, wi_value in (("list", [1]), ("str", "x"), ("null", None), ("int", 3), ("empty-dict", {})):
    dec("work-item-%s" % tag, state(wi=wi_value))
# the snapshot's fields: the approval records, the revisions, the review rounds
for tag, extra in (("approvals-dicts", {"plan_approval": {"status": "APPROVED"}, "technical_approval": {"status": "x"}}),
                   ("approvals-not-dicts", {"plan_approval": "APPROVED", "technical_approval": ["x"]}),
                   ("approvals-no-status", {"plan_approval": {}, "technical_approval": None}),
                   ("revisions", {"plan_revision": 3, "implementation_revision": 2, "current_checkpoint_id": "C2",
                                  "work_item_type": "feature"}),
                   ("plan-review-rounds", {"plan_review_stages": {"review_content_id": "a" * 64}, "plan_revision": 2}),
                   ("round-counts", {"review_round_counts": {"plan": {"local": 2, "external": 1},
                                                             "implementation": {"local": 0, "external": 0}}}),
                   ("round-counts-bad", {"review_round_counts": {"plan": {"local": -1}}}),
                   ("round-counts-list", {"review_round_counts": []})):
    dec("snapshot-%s" % tag, state(wi=item("PLANNING", "2.2", **extra)))
    dec("snapshot-%s-row-4" % tag, state(wi=item("REVISING_PLAN", "1", **extra)))

# ================================================================== op_next_action
O = "op-next-action"


def ona(name, st_text, work_item=None, expect=None, inp=None, repo=BASE_REPO, **extra):
    files = dict(inp or {})
    if st_text is not None:
        files[STATE] = st_text if isinstance(st_text, str) else dumps(st_text)
    add(O, name, [".", work_item, expect], input=files or {"keep": ""}, repo=repo, **extra)


for phase, gv in (("PLANNING", "2.2"), ("AMENDING_PLAN", "2.1"), ("LEGACY_READY", "2.2"), ("SELF_REVIEWING_PLAN", "1"),
                  ("AWAITING_LOCAL_PLAN_REVIEW", "1"), ("IMPLEMENTING", "1")):
    ona("pair-%s-%s" % (slug(phase), slug(gv)), state(wi=item(phase, gv)))
ona("no-item-default-2-2", state(active=None), inp={CONFIG: config("2.2")})
ona("no-item-default-2-1", state(active=None), inp={CONFIG: config("2.1")})
ona("no-item-no-config", state(active=None))
ona("no-state-no-config", None)
ona("no-state-no-repo-git-fails", None, repo=None)
ona("named", state(active=None, wi=item()), "wi")
ona("named-unknown", state(wi=item()), "other")
ona("expect-current", state(wi=item()), None, ident(state(wi=item())))
ona("expect-stale", state(wi=item()), "wi", "0" * 64)
ona("expect-no-item", state(active=None), None, "0" * 64, inp={CONFIG: config("2.2")})
ona("gv-not-applicable", state(wi=item(gv="9.9")))
ona("state-corrupt", "{bad")
ona("state-invalid-phase", state(wi=item(phase="bogus")))
ona("state-invalid-schema", {"schema_version": 99})
ona("state-list", "[]\n")
ona("rejected", state(wi=item("AWAITING_EXTERNAL_PLAN_REVIEW", "1")), inp=REJECTED_SCOPED)
ona("inconsistent", state(wi=item("AMENDING_PLAN", "2.2", plan_review_binding=BOUND)))
ona("active-terminal-state-invalid", state(wi=item("MILESTONE_COMPLETE", "2.2")))
ona("unported-row-p5f", state(active=None, wi=item("MILESTONE_COMPLETE", "2.2")), "wi")  # row 40 since slice P5f
ona("unported-row-p5e", state(wi=item("IMPLEMENTING", "2.2")))  # row 22 since slice P5e
ona("root-subdir", None, inp={"sub/" + STATE: dumps(state(wi=item())), "sub/keep": ""}, repo=None)

# ================================================================== evaluate_catalogue
E = "evaluate"
for tag, st, wid, inp in (
        ("no-item-1", state(active=None), None, {CONFIG: config("2.2")}),
        ("no-item-1b", state(active=None), None, {CONFIG: config("2.1")}),
        ("no-item-1a", state(active=None), None, {CONFIG: config("1")}),
        ("no-item-refused", state(active=None), None, {CONFIG: dumps({"schema_version": 2})}),
        ("planning-2-2", state(wi=item()), "wi", None),
        ("legacy-ready", state(wi=item("LEGACY_READY", "1")), "wi", None),
        ("illegal", state(wi=item("AWAITING_LOCAL_PLAN_REVIEW", "1")), "wi", None),
        ("v1-planning", state(wi=item("PLANNING", "1")), "wi", None),
        ("row-5", state(wi=item("PLANNING", "2.2", plan_review_binding=BOUND)), "wi", None),
        ("row-5-refused", state(wi=item("PLANNING", "2.2", plan_review_binding=[])), "wi", None),
        ("row-6", state(wi=item("AWAITING_EXTERNAL_PLAN_REVIEW", "1")), "wi", REJECTED_SCOPED),
        ("row-5-then-6", state(wi=item("REVISING_PLAN", "2.1")), "wi", REJECTED_SCOPED),
        ("row-6-refused", state(active="A", A=item("APPLYING_REVIEW_FEEDBACK", "1", work_item_id="A")), "A", None),
        ("vocabulary", state(wi=item("AWAITING_USER_ACCEPTANCE", "2.1")), "wi", None)):
    add(E, tag, [".", st, wid], input=inp, repo=BASE_REPO)

# ================================================================== _Context.call
C = "context-call"
CTX_STATE = state(wi=item())


def ok(row, fn, value, key=None):
    s = {"row": row, "function": fn, "answer": {"value": value}}
    if key is not None:
        s["key"] = key
    return s


def boom(row, fn, cls, msg="boom", key=None):
    s = {"row": row, "function": fn, "answer": {"raise": {"class": cls, "message": msg}}}
    if key is not None:
        s["key"] = key
    return s


def memo(fn, key=None):
    s = {"memo_value": fn}
    if key is not None:
        s["key"] = key
    return s


# one case per catalogue row: every declared function, every declared class, an undeclared Workflow
# class, a builtin and an undeclared function
for row in p.CATALOGUE:
    rid = row.row_id
    steps = []
    calls = p.CONDITION_CALLS[rid]
    fns = []
    for entry in calls:
        if entry["function"] not in fns:
            fns.append(entry["function"])
    for i, fn in enumerate(fns):
        steps.append(ok(rid, fn, {"n": i}))
        steps.append(ok(rid, fn, "again"))  # memoized: the thunk does not run
        classes = [c for entry in calls if entry["function"] == fn for c in entry["classes"]]
        for j, cls in enumerate(classes):
            steps.append(boom(rid, fn, cls, "declared %d" % j, key="k%d" % j))
        steps.append(boom(rid, fn, "CorruptJsonError", "undeclared", key="undeclared"))
        steps.append(boom(rid, fn, "ValueError", "builtin", key="builtin"))
        steps.append(memo(fn))
        steps.append(memo(fn, "undeclared"))
    undeclared = "load_config" if "load_config" not in fns else "evaluate_gate"
    steps.append(ok(rid, undeclared, 1))
    add(C, "row-" + slug(rid), [".", CTX_STATE, "wi", steps])
# the memo across rows: a value reused, an exception reclassified by the later row's declarations
P_ = p._P
add(C, "memo-value-reused-across-rows", [".", CTX_STATE, "wi",
                                         [ok("5", P_, {"status": "unpublished"}), ok("10", P_, "other"),
                                          ok("7a", P_, None), memo(P_)]])
add(C, "memo-error-guard-then-refused", [".", CTX_STATE, "wi",
                                         [boom("5", P_, "PlanReviewBindingInconsistentError", "inconsistent"),
                                          ok("10", P_, 1), memo(P_)]])
add(C, "memo-error-refused-then-declared", [".", CTX_STATE, "wi",
                                            [boom("10", P_, "PlanReviewBindingInconsistentError", "x"),
                                             ok("5", P_, 1)]])
add(C, "memo-builtin-not-memoized", [".", CTX_STATE, "wi",
                                     [boom("5", P_, "ValueError", "first"), ok("5", P_, "second"), memo(P_)]])
add(C, "memo-keys-distinct", [".", CTX_STATE, "wi",
                              [ok("11a", "assert_local_generation_matches", "plan", key="plan"),
                               ok("25a", "assert_local_generation_matches", "impl", key="implementation"),
                               ok("11a", "assert_local_generation_matches", "x", key="plan"),
                               memo("assert_local_generation_matches"), memo("assert_local_generation_matches", "plan"),
                               memo("assert_local_generation_matches", "implementation")]])
add(C, "memo-key-none-vs-empty", [".", CTX_STATE, "wi",
                                  [ok("1", "load_config", "none"), ok("1", "load_config", "empty", key=""),
                                   memo("load_config"), memo("load_config", "")]])
add(C, "memo-null-value", [".", CTX_STATE, "wi", [ok("1", "load_config", None), ok("1b", "load_config", 5),
                                                  memo("load_config")]])
add(C, "memo-never-called", [".", CTX_STATE, "wi", [memo("load_config"), memo(""), memo("load_config", "k")]])
add(C, "memo-assertion-does-not-call", [".", CTX_STATE, "wi", [ok("7", "load_config", 1), memo("load_config")]])
add(C, "kind-first-entry-wins", [".", CTX_STATE, "wi",
                                 [boom("7a", "assert_apply_review_feedback_binding", "MissingRequiredBundleFileError", "g"),
                                  boom("7a", "assert_apply_review_feedback_binding", "FeedbackBundleMismatchError", "a",
                                       key="2"),
                                  boom("8a", "assert_apply_review_feedback_binding", "FeedbackBundleMismatchError", "b",
                                       key="3"),
                                  boom("8a", "assert_apply_review_feedback_binding", "FeedbackContentMismatchError", "c",
                                       key="4")]])
add(C, "declared-elsewhere-refused", [".", CTX_STATE, "wi",
                                      [boom("6", "assert_bundle_not_rejected", "PlanReviewBindingInconsistentError")]])
for tag, row in (("null", None), ("unknown", "99"), ("upper", "7A"), ("space", "7 "), ("lead-space", " 7"),
                 ("newline", "7\n"), ("empty", ""), ("zero-padded", "07"), ("multibyte", "７")):
    add(C, "row-id-%s" % tag, [".", CTX_STATE, "wi", [ok(row, "load_config", 1), memo("load_config")]])
for tag, fn in (("capital", "Load_config"), ("space", "load_config "), ("empty", ""), ("other-row", "evaluate_gate")):
    add(C, "function-%s" % tag, [".", CTX_STATE, "wi", [ok("1", fn, 1)]])
for tag, value in (("list", [1, "a"]), ("nested", {"a": {"b": [None, True]}}), ("str", "v"), ("big", BIG),
                   ("false", False), ("empty-dict", {}), ("multibyte", "é ")):
    add(C, "value-%s" % tag, [".", CTX_STATE, "wi", [ok("1", "load_config", value), memo("load_config")]])
for tag, msg in (("empty", ""), ("multibyte", "é ünïcode"), ("newline", "a\nb")):
    add(C, "message-%s" % tag, [".", CTX_STATE, "wi", [boom("1", "load_config", "CorruptJsonError", msg),
                                                       boom("5", P_, "PlanReviewBindingInconsistentError", msg)]])
for tag, cls in (("assertion", "AssertionError"), ("type", "TypeError"), ("not-implemented", "NotImplementedError"),
                 ("os", "OSError")):
    add(C, "builtin-%s" % tag, [".", CTX_STATE, "wi", [boom("6", "assert_bundle_not_rejected", cls, "b"),
                                                       memo("assert_bundle_not_rejected")]])
# the context's construction
for tag, st, wid in (("no-item", NO_ITEM, None), ("no-item-state-list", [], None),
                     ("unknown-id", CTX_STATE, "other"), ("work-items-absent", {"schema_version": 1}, "wi"),
                     ("work-items-list", {"work_items": []}, "wi"), ("work-item-list", state(wi=[1]), "wi"),
                     ("work-item-empty-list", state(wi=[]), "wi"), ("work-item-empty-str", state(wi=""), "wi"),
                     ("work-item-str", state(wi="x"), "wi"), ("work-item-null", state(wi=None), "wi"),
                     ("work-item-empty", state(wi={}), "wi"), ("work-item-no-gv", state(wi={"phase": "X"}), "wi")):
    add(C, "init-%s" % tag, [".", st, wid, [ok("1", "load_config", 1)]])

# ================================================================== the _Context core accessors
M = "context-method"
for tag, wi_value, wid in (("str", item(), "wi"), ("missing", {"phase": "PLANNING"}, "wi"),
                           ("null", item(base_commit=None), "wi"), ("int", item(base_commit=7), "wi"),
                           ("list", item(base_commit=["a"]), "wi"), ("multibyte", item(base_commit="é"), "wi"),
                           ("no-item", None, None)):
    st = state(wi=wi_value) if wi_value is not None else NO_ITEM
    add(M, "base-commit-%s" % tag, [".", st, wid, "base_commit"])
REG = {"plan_revision": 1, "checkpoints": []}
for tag, rp, inp in (("none", None, None), ("absent", "ABSENT", None), ("ok", "reg.json", {"reg.json": dumps(REG)}),
                     ("nested", "d/r.json", {"d/r.json": dumps(REG)}), ("missing", "reg.json", None),
                     ("list", "reg.json", {"reg.json": "[]\n"}), ("null", "reg.json", {"reg.json": "null\n"}),
                     ("scalar", "reg.json", {"reg.json": "1\n"}), ("empty-dict", "reg.json", {"reg.json": "{}\n"}),
                     ("corrupt", "reg.json", {"reg.json": "{bad"}), ("empty-file", "reg.json", {"reg.json": ""}),
                     ("not-utf8", "reg.json", {"reg.json": {"base64": base64.b64encode(b"\xff").decode()}}),
                     ("directory", "d", {"d/x": ""}), ("empty-path", "", None), ("dot", ".", None),
                     ("absolute-missing", "/nonexistent-p5a/reg.json", None), ("trailing-slash", "reg.json/", {"reg.json": dumps(REG)}),
                     ("double-slash", "d//r.json", {"d/r.json": dumps(REG)}), ("unreadable", "reg.json", {"reg.json": dumps(REG)}),
                     ("big-digits", "reg.json", {"reg.json": '{"n": %s}' % ("1" * 4301)}),
                     ("int", 3, None), ("true", True, None), ("false", False, None), ("list-path", ["reg.json"], None),
                     ("dict-path", {}, None), ("multibyte", "régistry.json", {"régistry.json": dumps(REG)}),
                     ("nul", "a\u0000b", None), ("symlink", "link.json", {"real.json": dumps(REG), "link.json": ("symlink", "real.json")})):
    wi_value = item()
    if rp != "ABSENT":
        wi_value["registry_path"] = rp
    extra = {"chmod": {"reg.json": "0o000"}} if tag == "unreadable" else {}
    add(M, "registry-%s" % tag, [".", state(wi=wi_value), "wi", "registry"], input=inp, **extra)
add(M, "registry-no-item", [".", NO_ITEM, None, "registry"])
add(M, "registry-root-subdir", ["sub", state(wi=item(registry_path="reg.json")), "wi", "registry"],
    input={"sub/reg.json": dumps(REG)})
for tag, rev in (("absent", "ABSENT"), ("null", None), ("1", 1), ("2", 2), ("0", 0), ("negative", -3), ("true", True),
                 ("false", False), ("big", BIG), ("str-2", "2"), ("list", [2]), ("dict", {})):
    wi_value = item()
    if rev != "ABSENT":
        wi_value["implementation_revision"] = rev
    add(M, "regenerate-revision-%s" % tag, [".", state(wi=wi_value), "wi", "regenerate_implementation_command"])
for tag, base in (("missing", "ABSENT"), ("null", None), ("int", 5), ("multibyte", "é")):
    wi_value = item(implementation_revision=2)
    if base == "ABSENT":
        del wi_value["base_commit"]
    else:
        wi_value["base_commit"] = base
    add(M, "regenerate-base-%s" % tag, [".", state(wi=wi_value), "wi", "regenerate_implementation_command"])
add(M, "regenerate-id-multibyte", [".", state(**{"é": item(work_item_id="é")}), "é", "regenerate_implementation_command"])
add(M, "regenerate-no-item", [".", NO_ITEM, None, "regenerate_implementation_command"])
add(M, "regenerate-revision-list-work-item", [".", state(wi=["x"]), "wi", "regenerate_implementation_command"])

# ================================================================== the tables and _gate_blocked
add("modules", "table", [])
G = "gate-blocked"
add(G, "cause-str", [{"reachable": False, "cause": "plan_not_approved"}])
add(G, "cause-multibyte", [{"cause": "é"}])
add(G, "cause-empty", [{"cause": ""}])
add(G, "cause-null", [{"cause": None}])
add(G, "cause-int", [{"cause": 3}])
add(G, "cause-list", [{"cause": ["a"]}])
add(G, "cause-missing", [{"reachable": False}])
add(G, "gate-list", [["cause"]])
add(G, "gate-null", [None])
add(G, "gate-str", ["cause"])
add(G, "kwargs-all", [{"cause": "c"}], {"remedy": "r", "alternatives": [["plan.withdraw", {}], ["legacy.retire", {"satisfied_by": "x"}]],
                                         "arguments": {"a": 1}, "satisfied_by": "s", "action_id": "plan.author",
                                         "policy": {"gate": "plan"}})
add(G, "kwargs-arguments-empty", [{"cause": "c"}], {"arguments": {}})
add(G, "kwargs-arguments-null", [{"cause": "c"}], {"arguments": None, "remedy": None})

# _decision: the match's fields a later slice's rows pass (an action id, alternatives with extra
# keys, arguments, satisfied_by, a policy), over a row's own action and disposition
DN = "decision"
add(DN, "row-7-own-action", ["wi", "7", "plan_needs_authoring"], {"text": "t"})
add(DN, "row-1b-no-action", ["wi", "1b", "c"])
add(DN, "match-action-on-row-without", ["wi", "1b", "c"], {"action_id": "plan.author"})
add(DN, "match-action-over-row-action", ["wi", "7", "c"], {"action_id": "plan.withdraw"})
add(DN, "alternatives-two-ordered", ["wi", "3", "c"],
    {"alternatives": [["plan.withdraw", {}], ["legacy.retire", {"satisfied_by": "x"}]]})
add(DN, "alternatives-extra-overrides", ["wi", "6", "c"],
    {"alternatives": [["plan.withdraw", {"id": "other", "arguments": {"k": 1}, "invocation": None}]]})
add(DN, "alternative-unknown", ["wi", "6", "c"], {"alternatives": [["plan.bogus", {}]]})
add(DN, "action-unknown", ["wi", "6", "c"], {"action_id": "plan.bogus"})
add(DN, "arguments", ["wi", "7", "c"], {"arguments": {"a": 1, "work_item_id": "x"}})
add(DN, "arguments-empty", ["wi", "7", "c"], {"arguments": {}})
add(DN, "policy", ["wi", "15", "c"], {"policy": {"gate": "plan", "mode": "automatic"}})
add(DN, "policy-null", ["wi", "15", "c"], {"policy": None})
add(DN, "satisfied-by", ["wi", "38h", "c"], {"satisfied_by": "trailer"})
add(DN, "remedy", ["wi", "3", "c"], {"remedy": "do it"})
add(DN, "code-multibyte", ["é", "40", "é"], {"text": "\u2028"})
add(DN, "code-empty", ["wi", "2", ""])

# ================================================================== CLI end to end
CLI = []


def e2e(name, argv, inp, repo=BASE_REPO, rust=True, internal=False):
    CLI.append(("protocol-p5a-e2e-" + name, argv, inp, repo, rust, internal))


e2e("planning-2-2", ["next-action"], {STATE: dumps(state(wi=item()))})
e2e("named", ["next-action", "--work-item", "wi"], {STATE: dumps(state(active=None, wi=item("LEGACY_READY", "2.1")))})
e2e("abbreviated", ["next-action", "--work", "wi", "--expect", ident(state(wi=item()))], {STATE: dumps(state(wi=item()))})
e2e("stale", ["next-action", "--expect-state-identity", "0" * 64], {STATE: dumps(state(wi=item()))})
e2e("no-item-default-2-2", ["next-action"], {STATE: dumps(state(active=None)), CONFIG: config("2.2")})
e2e("no-item-refused", ["next-action"], {STATE: dumps(state(active=None)), CONFIG: dumps({"schema_version": 2})})
e2e("no-item-no-repo", ["next-action"], {STATE: dumps(state(active=None))}, repo=None, internal=True)
e2e("not-applicable", ["next-action"], {STATE: dumps(state(wi=item(gv="9.9")))})
e2e("rejected", ["next-action"], dict(REJECTED_SCOPED, **{STATE: dumps(state(wi=item("APPLYING_REVIEW_FEEDBACK", "1")))}))
e2e("inconsistent", ["next-action"], {STATE: dumps(state(wi=item("AWAITING_PLAN_APPROVAL", "2.2", plan_review_binding=PUBLISHED)))})
e2e("state-invalid", ["next-action"], {STATE: dumps(state(wi=item(phase="bogus")))})
e2e("unported", ["next-action"], {STATE: dumps(state(wi=item("AWAITING_FUNCTIONAL_REVIEW", "2.2")))}, rust=False,
    internal=True)


def put(base, rel, content):
    path = base / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, tuple) and content[0] == "symlink":
        os.symlink(content[1], path)
    elif isinstance(content, dict):
        path.write_bytes(base64.b64decode(content["base64"]))
    else:
        path.write_text(content, encoding="utf-8")


def write(out):
    for cid, fn, args, kwargs, desc, extra in cases:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        py, rs = FUNCS[fn]
        inp = extra.get("input")
        case = {
            "id": cid, "kind": "function", "description": desc,
            "function": {"python": py, "rust_op": rs,
                         "rust_shim": None if extra.get("skip_rust") else ["{RUST_TARGET}/workflow-core-parity-shim"]},
            "args": args, "kwargs": kwargs, "env": {}, "normalize": [], "cwd_tree": bool(inp),
        }
        if extra.get("skip_rust"):
            case["description"] = "%s (a row of slice %s: rust-missing until it lands)" % (desc, extra["skip_rust"])
        if extra.get("repo"):
            case["repo"] = copy.deepcopy(extra["repo"])
        if extra.get("chmod"):
            case["chmod"] = extra["chmod"]
        for rel, content in (inp or {}).items():
            put(d / "input", rel, content)
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    script = "{WF}/scripts/workflow_protocol.py"
    for cid, argv, inp, repo, rust, internal in CLI:
        d = out / cid
        d.mkdir(parents=True, exist_ok=False)
        python = ["{PYTHON}", "-c", P8.RUNNER, script] if internal else ["{PYTHON}", script]
        case = {
            "id": cid, "kind": "cli", "description": cid[len("protocol-p5a-e2e-"):],
            "argv": {"python": python + argv,
                     "rust": ["{RUST_TARGET}/workflow-core-protocol-cli"] + argv if rust else None},
            "cwd_tree": True, "env": {},
            "normalize": [{"name": "workflow-release", "where": "stdout:$.workflow_release"}],
        }
        if internal:
            # an internal_error: the traceback's frames name machine paths (P8's runner and note)
            case["normalize"].append({"name": "py-runtime-exception", "where": "stderr"})
            case["runtime_exception_note"] = P8.NOTE
        if repo:
            case["repo"] = copy.deepcopy(repo)
        for rel, content in inp.items():
            put(d / "input", rel, content)
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    write(OUT)
    by = {}
    for c in cases:
        by[c[1]] = by.get(c[1], 0) + 1
    by["e2e"] = len(CLI)
    print(len(cases) + len(CLI), by, "full pairs", len(full_pairs), "row-6 pairs", len(row6_pairs))
