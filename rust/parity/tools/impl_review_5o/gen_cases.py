#!/usr/bin/env python3
"""Writes the `ps5o-*` function cases of slice 5o (the implementation-review recording and the
provenance recovery of `workflow_state.py`) into CASESDIR: `case.json`; `parity.py record` writes
`expected/`. Deterministic: the same inputs give byte-identical cases. Reads nothing from the
repository.

Labels carry the trim's keep rule (`trim.py`): a label with a `member`, `nonmember`, `near`,
`falsy`, `standin`, `wrong`, `order` or `edge` token is a value-level case kept whatever its
output (every member of each tested set each way, the near misses of each member, the falsy
values and the int/str/bool stand-ins, the stored values padded, upper-case or negative); a `grid` or plain label is kept only as the first case of
its (function, Python arc set, output template) group.
Usage: gen_cases.py CASESDIR [PINS_FILE]   (PINS_FILE: `<case id> <register id>` per line)"""
import json, pathlib, shutil, sys

SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CASES = {}
DEFECTS = {}  # case id -> register id
SLUG = {"record_bundle_generation": "bundle", "enter_applying_review_feedback": "enter",
        "validate_implementation_provenance_recovery_confirmation": "confirm",
        "apply_implementation_provenance_recovery": "recover",
        "validate_local_implementation_review_preconditions": "precond",
        "record_local_implementation_review": "local"}


def add(fn, label, args=(), kwargs=None, defect=None):
    cid = "ps5o-" + SLUG[fn] + "-" + label
    assert cid not in CASES, cid
    assert all(c.isalnum() and c.isascii() and (c.islower() or c.isdigit()) or c == "-" for c in label), cid
    case = {
        "id": cid, "kind": "function", "description": label,
        "function": {"python": "parity_wrappers.ps13_" + fn, "rust_op": "pure_state." + fn, "rust_shim": SHIM},
        "args": list(args), "kwargs": kwargs or {}, "env": {}, "normalize": [], "cwd_tree": False,
    }
    if defect:
        case["defect"] = defect
        DEFECTS[cid] = defect
    CASES[cid] = case
    return cid


def nested(depth):
    v = "leaf"
    for _ in range(depth):
        v = [v]
    return v


def slug(s):
    return s.lower().replace("_", "-")


KNOWN_PHASES = sorted([
    "AMENDING_PLAN", "APPLYING_REVIEW_FEEDBACK", "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW",
    "AWAITING_EXTERNAL_PLAN_REVIEW", "AWAITING_FUNCTIONAL_REVIEW", "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
    "AWAITING_LOCAL_PLAN_REVIEW", "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
    "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW", "AWAITING_PLAN_APPROVAL", "AWAITING_TECHNICAL_APPROVAL",
    "AWAITING_USER_ACCEPTANCE", "FIXING_FUNCTIONAL_FINDINGS", "IMPLEMENTING", "LEGACY_READY",
    "MILESTONE_COMPLETE", "PLANNING", "REVISING_PLAN", "SELF_REVIEWING_IMPLEMENTATION", "SELF_REVIEWING_PLAN"])


def near(s):
    """Near misses of the member `s`: one case change, a space before or after, a leading
    newline, a trailing newline, tab and CRLF, a trailing NUL, a trailing no-break space, a prefix,
    a suffix and an extension."""
    out = []
    for label, v in [("case", s.lower() if s != s.lower() else s.upper()), ("lead-space", " " + s),
                     ("trail-space", s + " "), ("lead-nl", "\n" + s), ("trail-nl", s + "\n"),
                     ("trail-tab", s + "\t"), ("trail-crlf", s + "\r\n"), ("nul", s + "\x00"),
                     ("nbsp", s + "\xa0"), ("prefix", s[:-1]), ("suffix", s[1:]), ("extended", s + "X")]:
        if v != s and v not in [x for _, x in out]:
            out.append((label, v))
    return out


# Falsy values and stand-ins: the values Python's truthiness, `==` and hashing tell apart.
FALSY = [("none", None), ("zero", 0), ("false", False), ("empty-str", ""), ("empty-list", []), ("empty-dict", {})]
STANDIN = [("true", True), ("one", 1), ("int", 5), ("negative", -1), ("str-one", "1"), ("list", ["a"]),
           ("dict", {"a": 1})]
WRONG = [("none", None), ("int", 5), ("true", True), ("false", False), ("zero", 0), ("str", "abc"),
         ("empty-str", ""), ("list", ["a"]), ("empty-list", []), ("dict", {"a": 1}), ("empty-dict", {})]
REVISIONS = [("absent", None), ("one", 1), ("seven", 7), ("falsy-zero", 0), ("edge-negative", -1),
             ("standin-true", True), ("falsy-false", False), ("edge-big", 10 ** 30), ("edge-int64-max", 2 ** 63 - 1),
             ("edge-uint64-max", 2 ** 64 - 1), ("wrong-null", "@null"), ("wrong-str", "3"),
             ("wrong-empty-str", ""), ("wrong-list", [1]), ("wrong-empty-list", []), ("wrong-dict", {"a": 1}),
             ("wrong-empty-dict", {})]
# Padded and invisible-suffixed spellings of a version, by the member's label stem.
def version_near(stem, member):
    return [("near-space-" + stem, " " + member), ("near-%s-nul" % stem, member + "\x00"),
            ("near-%s-nbsp" % stem, member + "\xa0"), ("near-%s-lead-nl" % stem, "\n" + member),
            ("near-%s-trail-tab" % stem, member + "\t"), ("near-%s-trail-crlf" % stem, member + "\r\n")]


def merged(labelled, extra):
    """`labelled` followed by the pairs of `extra` whose label is not in it."""
    have = {label for label, _ in labelled}
    return list(labelled) + [(label, v) for label, v in extra if label not in have]


NOW = "2026-12-07T00:00:00Z"
SHA = "0123456789abcdef0123456789abcdef01234567"
# The time a writer stores in `last_transition` (and `completed_at`): as it came.
STORED_NOW = [("falsy-empty", ""), ("edge-padded", " " + NOW + "\n")]
CID = "c" * 64


def with_revision(item, rev, key="state_revision"):
    item = dict(item)
    if rev == "@null":
        item[key] = None
    elif rev is not None:
        item[key] = rev
    return item


def st(item, wid="w", extra=None):
    state = {"schema_version": 2, "work_items": {wid: item}}
    if extra:
        state["work_items"].update(extra)
    return state


def without(d, *keys):
    return {k: v for k, v in d.items() if k not in keys}


# ======================================================================== record_bundle_generation
B = "record_bundle_generation"
LEGAL = {"implementation": ["SELF_REVIEWING_IMPLEMENTATION"],
         "post-fix": ["APPLYING_REVIEW_FEEDBACK", "AWAITING_FUNCTIONAL_REVIEW"]}
STALE_TA = {"status": "STALE", "basis": "EXTERNAL_APPROVE"}


def phase_item(base, **extra):
    item = {"work_item_id": "w", "governing_workflow_version": "2.1", "phase": base, "state_revision": 3}
    if base == "AWAITING_FUNCTIONAL_REVIEW":
        item["technical_approval"] = dict(STALE_TA)
    item.update(extra)
    return {k: v for k, v in item.items() if v != "@absent"}


def bundle(label, item=None, state=None, wid="w", stage="implementation", head="h1", now=NOW, outcome="@absent",
           **kw):
    if state is None:
        state = st(phase_item(LEGAL[stage][0] if isinstance(stage, str) and stage in LEGAL
                              else "SELF_REVIEWING_IMPLEMENTATION")
                   if item is None else item)
    kwargs = {"stage": stage, "head": head, "now": now}
    if outcome != "@absent":
        kwargs["outcome"] = outcome
    add(B, label, [state, wid], kwargs, **kw)


bundle("implementation-ordinary-default")
bundle("implementation-ordinary-explicit", outcome="ordinary")
bundle("implementation-same-content", outcome="same_content")
bundle("post-fix-ordinary", stage="post-fix")
bundle("post-fix-same-content", stage="post-fix", outcome="same_content")
# every member of each stage's legal set, each way (legal for its stage, refused for the other),
# and every other known phase for both stages
for stage in LEGAL:
    for phase in KNOWN_PHASES:
        kind = "member" if phase in LEGAL[stage] else "nonmember"
        bundle("%s-%s-%s" % (kind, slug(stage), slug(phase)), item=phase_item(phase), stage=stage)
        bundle("grid-%s-%s-same-content" % (slug(stage), slug(phase)), item=phase_item(phase), stage=stage,
               outcome="same_content")
        bundle("grid-%s-%s-v22" % (slug(stage), slug(phase)),
               item=phase_item(phase, governing_workflow_version="2.2"), stage=stage)
        bundle("grid-%s-%s-v1" % (slug(stage), slug(phase)),
               item=phase_item(phase, governing_workflow_version="1"), stage=stage)
# near misses of the legal phases and of IMPLEMENTING
for phase in ["SELF_REVIEWING_IMPLEMENTATION", "APPLYING_REVIEW_FEEDBACK", "AWAITING_FUNCTIONAL_REVIEW",
              "IMPLEMENTING"]:
    stage = {"SELF_REVIEWING_IMPLEMENTATION": "implementation", "IMPLEMENTING": "implementation"}.get(phase, "post-fix")
    for label, v in near(phase):
        bundle("near-phase-%s-%s" % (slug(phase), label),
               item=phase_item(phase, phase=v, governing_workflow_version="1"), stage=stage)
for label, v in FALSY + STANDIN + [("absent", "@absent"), ("list-member", ["SELF_REVIEWING_IMPLEMENTATION"]),
                                   ("dict-member", {"SELF_REVIEWING_IMPLEMENTATION": 1})]:
    bundle("wrong-phase-" + label, item=phase_item("X", phase=v), stage="implementation")
    bundle("wrong-phase-post-fix-" + label, item=phase_item("X", phase=v), stage="post-fix")
# the IMPLEMENTING exception: the stage, the phase and the version must all match
for label, ver in merged([("member-1", "1"), ("near-1-space", "1 "), ("near-space-1", " 1"), ("near-1-nl", "1\n"),
                   ("near-1-0", "1.0"), ("near-01", "01"), ("near-11", "11"), ("nonmember-2-1", "2.1"),
                   ("nonmember-2-2", "2.2"), ("standin-int-1", 1), ("standin-true", True), ("falsy-none", None),
                   ("falsy-absent", "@absent"), ("falsy-empty", ""), ("falsy-zero", 0), ("falsy-false", False),
                   ("wrong-list", ["1"]), ("wrong-dict", {"1": 1})],
                         version_near("1", "1")):
    bundle("implementing-version-" + label,
           item=phase_item("IMPLEMENTING", governing_workflow_version=ver), stage="implementation")
    bundle("implementing-post-fix-version-" + label,
           item=phase_item("IMPLEMENTING", governing_workflow_version=ver), stage="post-fix")
bundle("implementing-v1-same-content", item=phase_item("IMPLEMENTING", governing_workflow_version="1"),
       outcome="same_content")
bundle("implementing-v1-self-reviewing", item=phase_item("SELF_REVIEWING_IMPLEMENTATION",
                                                         governing_workflow_version="1"))
# the stage: each member, its near misses, falsy values, stand-ins, other words
for label, v in near("implementation") + [("impl", "impl"), ("technical", "technical")]:
    bundle("near-stage-implementation-" + label, stage=v)
for label, v in near("post-fix") + [("postfix", "postfix"), ("post-fix-implementation", "post-fix implementation")]:
    bundle("near-stage-post-fix-" + label, stage=v)
for label, v in FALSY + STANDIN + [("list-member", ["implementation"]), ("dict-member", {"post-fix": 1})]:
    bundle("wrong-stage-" + label, stage=v)
bundle("wrong-stage-quote", stage="it's")
# the outcome: each member, near misses, falsy values, stand-ins
for member in ("ordinary", "same_content"):
    for label, v in near(member):
        bundle("near-outcome-%s-%s" % (slug(member), label), outcome=v)
for label, v in FALSY + STANDIN + [("list-member", ["ordinary"]), ("dict-member", {"ordinary": 1}),
                                   ("same-content-hyphen", "same-content"), ("quote", "it's")]:
    bundle("wrong-outcome-" + label, outcome=v)
# order: the stage before the outcome, both before the state is read; the phase before the
# technical approval; the copy after both argument checks
bundle("order-stage-before-outcome", stage="x", outcome="y")
bundle("order-stage-before-state", stage="x", state=5)
bundle("order-outcome-before-state", outcome="y", state=5)
bundle("order-outcome-before-missing-item", outcome="y", state=st({}, wid="other"))
bundle("order-phase-before-technical-approval", stage="implementation",
       item=phase_item("AWAITING_FUNCTIONAL_REVIEW", technical_approval=5))
bundle("order-phase-before-version", stage="post-fix", item=phase_item("PLANNING", governing_workflow_version=[1]))
bundle("order-unhashable-phase-before-technical-approval", stage="post-fix",
       item={"phase": ["AWAITING_FUNCTIONAL_REVIEW"], "technical_approval": 5})
bundle("order-revision-after-head", item=phase_item("SELF_REVIEWING_IMPLEMENTATION", implementation_revision="x"))
bundle("order-implementation-revision-before-state-revision",
       item=phase_item("SELF_REVIEWING_IMPLEMENTATION", implementation_revision="x", state_revision="y"))
bundle("order-same-content-skips-implementation-revision", outcome="same_content",
       item=phase_item("SELF_REVIEWING_IMPLEMENTATION", implementation_revision="x"))
# the functional-review marker: the technical approval's status
for label, ta in [("member-stale", {"status": "STALE"}), ("falsy-absent", "@absent"), ("falsy-none", None),
                  ("falsy-zero", 0), ("falsy-false", False), ("falsy-empty-str", ""), ("falsy-empty-list", []),
                  ("falsy-empty-dict", {}), ("wrong-true", True), ("wrong-one", 1), ("wrong-str", "STALE"),
                  ("wrong-list", ["STALE"]), ("wrong-list-dict", [{"status": "STALE"}]),
                  ("status-absent", {"basis": "x"}), ("status-none", {"status": None}),
                  ("nonmember-current", {"status": "CURRENT"}), ("standin-true", {"status": True}),
                  ("standin-one", {"status": 1}), ("falsy-status-empty", {"status": ""}),
                  ("falsy-status-zero", {"status": 0}), ("wrong-status-list", {"status": ["STALE"]}),
                  ("wrong-status-dict", {"status": {"STALE": 1}}), ("quote", {"status": "it's"})]:
    bundle("functional-ta-" + label, stage="post-fix", item=phase_item("AWAITING_FUNCTIONAL_REVIEW", technical_approval=ta))
for label, v in near("STALE"):
    bundle("near-functional-ta-stale-" + label, stage="post-fix",
           item=phase_item("AWAITING_FUNCTIONAL_REVIEW", technical_approval={"status": v}))
bundle("functional-ta-stale-same-content", stage="post-fix", outcome="same_content",
       item=phase_item("AWAITING_FUNCTIONAL_REVIEW", technical_approval={"status": "STALE"}))
bundle("functional-ta-not-checked-at-applying", stage="post-fix",
       item=phase_item("APPLYING_REVIEW_FEEDBACK", technical_approval={"status": "CURRENT"}))
# the target phase by version
for label, ver in merged([("member-2-2", "2.2"), ("near-2-2-space", "2.2 "), ("near-2-2-nl", "2.2\n"), ("near-2-20", "2.20"),
                   ("near-2", "2"), ("near-22", "22"), ("nonmember-2-1", "2.1"), ("nonmember-1", "1"),
                   ("nonmember-2-3", "2.3"), ("standin-int-22", 22), ("standin-true", True), ("falsy-none", None),
                   ("falsy-absent", "@absent"), ("falsy-empty", ""), ("falsy-zero", 0), ("wrong-list", ["2.2"]),
                   ("wrong-dict", {"2.2": 1})], version_near("2-2", "2.2")):
    bundle("target-version-" + label, item=phase_item("SELF_REVIEWING_IMPLEMENTATION", governing_workflow_version=ver))
    bundle("target-post-fix-version-" + label, stage="post-fix", outcome="same_content",
           item=phase_item("APPLYING_REVIEW_FEEDBACK", governing_workflow_version=ver))
# the head: stored as it came on an ordinary outcome, unused on a same-content one
for label, head in [("sha", SHA), ("falsy-empty-str", ""), ("falsy-none", None), ("falsy-zero", 0),
                    ("falsy-false", False), ("falsy-empty-list", []), ("falsy-empty-dict", {}),
                    ("wrong-int", 7), ("standin-true", True), ("wrong-list", [SHA]), ("wrong-dict", {"h": 1}),
                    ("edge-unicode", "é\U0001f600"), ("edge-quote", "it's \"x\""), ("edge-nl", "a\nb"),
                    ("edge-padded", "\t " + SHA + " \n"), ("edge-upper", SHA.upper())]:
    bundle("head-" + label, head=head)
    bundle("head-same-content-" + label, head=head, outcome="same_content")
# implementation_revision: `(get(...) or 0) + 1`
for label, rev in REVISIONS + [("falsy-empty-str", ""), ("falsy-none", "@null")]:
    if label in ("wrong-empty-str", "wrong-null"):
        continue
    bundle("implementation-revision-" + label,
           item=with_revision(phase_item("SELF_REVIEWING_IMPLEMENTATION"), rev, "implementation_revision"))
    bundle("implementation-revision-same-content-" + label, outcome="same_content",
           item=with_revision(phase_item("SELF_REVIEWING_IMPLEMENTATION"), rev, "implementation_revision"))
for label, rev in REVISIONS:
    bundle("revision-" + label, item=with_revision(without(phase_item("SELF_REVIEWING_IMPLEMENTATION"), "state_revision"), rev))
    bundle("revision-same-content-" + label, outcome="same_content",
           item=with_revision(without(phase_item("SELF_REVIEWING_IMPLEMENTATION"), "state_revision"), rev))
# key order: the existing keys keep their places, the new ones go last in the order written
bundle("key-order-existing", item={"last_transition": "old", "implementation_revision": 2, "state_revision": 5,
                                   "reviewed_implementation_head": "old", "z": 1, "phase": "SELF_REVIEWING_IMPLEMENTATION"})
bundle("key-order-new", item={"phase": "SELF_REVIEWING_IMPLEMENTATION", "z": 1})
bundle("key-order-new-same-content", outcome="same_content", item={"phase": "SELF_REVIEWING_IMPLEMENTATION", "z": 1})
bundle("key-order-no-phase-key", stage="post-fix", item={"phase": "APPLYING_REVIEW_FEEDBACK"})
# the state's shape
for label, v in WRONG:
    bundle("wrong-state-" + label, state=v)
    bundle("wrong-work-items-" + label, state={"work_items": v})
    bundle("wrong-item-" + label, state=st(v))
bundle("wrong-state-missing-work-items", state={"schema_version": 2})
bundle("wrong-item-missing", state=st({}, wid="other"))
bundle("wrong-work-items-str-holding-id", state={"work_items": "w"})
bundle("unicode-id", state=st(phase_item("SELF_REVIEWING_IMPLEMENTATION"), wid="été"), wid="été", now="é")
bundle("quote-id", state=st(phase_item("PLANNING"), wid="it's"), wid="it's")
bundle("other-items-untouched", state=st(phase_item("SELF_REVIEWING_IMPLEMENTATION"),
                                         extra={"v": {"phase": "SELF_REVIEWING_IMPLEMENTATION"}}))
for label, n in STORED_NOW:
    bundle("now-" + label, now=n)
bundle("deep-allowed", item=phase_item("SELF_REVIEWING_IMPLEMENTATION", deep=nested(120)))
bundle("deep-head-allowed", head=nested(120))
bundle("pin-deep", item=phase_item("SELF_REVIEWING_IMPLEMENTATION", deep=nested(200)), defect="DIV-NESTING")
bundle("pin-deep-head", head=nested(200), defect="DIV-NESTING")
bundle("pin-deepcopy-600", item=phase_item("SELF_REVIEWING_IMPLEMENTATION", deep=nested(600)), defect="DIV-NESTING")
bundle("pin-deepcopy-600-refused-phase", item=phase_item("PLANNING", deep=nested(600)), defect="DIV-NESTING")
bundle("pin-deepcopy-600-not-stale", stage="post-fix", defect="DIV-NESTING",
       item=phase_item("AWAITING_FUNCTIONAL_REVIEW", technical_approval={"status": "CURRENT"}, deep=nested(600)))
bundle("deepcopy-600-bad-stage-first", stage="x", item=phase_item("PLANNING", deep=nested(600)))
bundle("deepcopy-600-bad-outcome-first", outcome="x", item=phase_item("PLANNING", deep=nested(600)))

# ================================================================== enter_applying_review_feedback
E = "enter_applying_review_feedback"


def enter(label, item=None, state=None, wid="w", now=NOW, **kw):
    if state is None:
        state = st({"work_item_id": "w", "phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "state_revision": 3}
                   if item is None else item)
    add(E, label, [state, wid, now], **kw)


enter("external-review")
for label, n in STORED_NOW:
    enter("now-" + label, now=n)
for phase in KNOWN_PHASES:
    kind = "member" if phase == "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW" else "nonmember"
    enter("%s-%s" % (kind, slug(phase)), item={"phase": phase, "state_revision": 1})
for label, v in near("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"):
    enter("near-phase-" + label, item={"phase": v})
for label, v in FALSY + STANDIN + [("absent", "@absent"), ("list-member", ["AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"]),
                                   ("dict-member", {"AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW": 1})]:
    enter("wrong-phase-" + label, item={} if v == "@absent" else {"phase": v})
enter("phase-quote", item={"phase": "it's \"x\""})
enter("phase-unicode", item={"phase": "é\U0001f600"})
for label, rev in REVISIONS:
    enter("revision-" + label, item=with_revision({"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"}, rev))
enter("revision-error-after-phase", item={"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "state_revision": "x"})
enter("order-phase-before-revision", item={"phase": "PLANNING", "state_revision": "x"})
enter("key-order-existing", item={"last_transition": "old", "state_revision": 2, "z": 1,
                                  "phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"})
enter("key-order-new", item={"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "z": 1})
for label, v in WRONG:
    enter("wrong-state-" + label, state=v)
    enter("wrong-work-items-" + label, state={"work_items": v})
    enter("wrong-item-" + label, state=st(v))
enter("wrong-state-missing-work-items", state={"schema_version": 2})
enter("wrong-item-missing", state=st({}, wid="other"))
enter("unicode-id", state=st({"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"}, wid="été"), wid="été", now="é")
enter("other-items-untouched", state=st({"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"},
                                        extra={"v": {"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"}}))
enter("deep-allowed", item={"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "deep": nested(120)})
enter("pin-deep", item={"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "deep": nested(200)}, defect="DIV-NESTING")
enter("pin-deepcopy-600", item={"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "deep": nested(600)},
      defect="DIV-NESTING")
enter("pin-deepcopy-600-refused-phase", item={"phase": "PLANNING", "deep": nested(600)}, defect="DIV-NESTING")

# ====================================================== validate_implementation_provenance_recovery_confirmation
V = "validate_implementation_provenance_recovery_confirmation"
WID = "milestone-8"


INSIDE = [("zwsp", "\u200b"), ("nul", "\x00"), ("newline", "\n"), ("soft-hyphen", "\xad")]
ARG_PADS = [("lead-space", " ", True), ("lead-nl", "\n", True), ("trail-space", " ", False),
            ("trail-nl", "\n", False), ("trail-tab", "\t", False), ("trail-crlf", "\r\n", False),
            ("trail-nul", "\x00", False), ("trail-nbsp", "\xa0", False)]
# Every character `str.isspace()` accepts (CPython 3.14), and invisible characters it does not.
PY_SPACE = [0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0x85, 0xa0, 0x1680] \
    + list(range(0x2000, 0x200b)) + [0x2028, 0x2029, 0x202f, 0x205f, 0x3000]
NOT_SPACE = [0x08, 0x1b, 0x7f, 0xad, 0x34f, 0x61c, 0x115f, 0x200c, 0x200d, 0x200e, 0x2060, 0xe0020, 0xffa0]


def conf(label, text, wid=WID, commit=SHA, **kw):
    add(V, label, [text], {"work_item_id": wid, "superseded_commit": commit}, **kw)


conf("exact", "recover milestone-8 superseding " + SHA)
conf("bare-pair", WID + " " + SHA)
conf("reversed-order", SHA + " " + WID)
conf("no-separator", WID + SHA)
conf("commit-first-no-separator", SHA + WID)
conf("repeated", WID + " " + WID + " " + SHA + " " + SHA)
conf("id-in-longer-id", "milestone-80 " + SHA)
conf("id-inside-word", "xmilestone-8x " + SHA)
conf("commit-in-longer-text", WID + " " + SHA + "ff")
conf("commit-inside-word", WID + " x" + SHA + "x")
conf("lead-trail-space", "   " + WID + "   " + SHA + "   ")
conf("tab-newline", "\t" + WID + "\n" + SHA + "\r\n")
conf("nbsp-separator", WID + "\xa0" + SHA)
conf("nul-separator", WID + "\x00" + SHA)
conf("long-text", "x" * 5000 + " " + WID + " " + "y" * 5000 + " " + SHA)
conf("emoji-around", "\U0001f600" + WID + "\U0001f600" + SHA + "\U0001f600")
conf("sentence", "Yes: recover milestone-8; the superseded commit is %s." % SHA)
# near misses of the id
for label, v in near(WID) + [("other-number", "milestone-9"), ("en-dash", "milestone–8"),
                             ("cyrillic-i", "mіlestone-8"), ("fullwidth-digit", "milestone-８"),
                             ("zwsp-inside", "mile\u200bstone-8"), ("spaced", "milestone - 8"),
                             ("newline-inside", "milestone-\n8"), ("nul-inside", "mile\x00stone-8"),
                             ("soft-hyphen-inside", "mile\xadstone-8")]:
    conf("near-id-" + label, v + " " + SHA)
conf("near-id-unicode-case", "\xc9 " + SHA, wid="\xe9")
conf("near-id-unicode-case-mixed", "\xc9T\xc9 " + SHA, wid="\xe9t\xe9")
conf("near-id-arg-long-prefix", WID + "a " + SHA, wid=WID + "abc")
conf("near-commit-unicode-case", WID + " \xc9", commit="\xe9")
# near misses of the commit: abbreviated, case, one digit changed, spaces inside
for label, v in (near(SHA) + [("short-7", SHA[:7]), ("short-12", SHA[:12]), ("one-digit", SHA[:-1] + "8"),
                             ("spaced", SHA[:20] + " " + SHA[20:]), ("hyphenated", SHA[:20] + "-" + SHA[20:]),
                             ("cyrillic-a", SHA.replace("a", "\u0430")), ("cyrillic-c", SHA.replace("c", "\u0441")),
                             ("cyrillic-e", SHA.replace("e", "\u0435")),
                             ("fullwidth-digit", SHA.replace("0", "\uff10", 1))]
                + [(label + "-inside", SHA[:20] + ch + SHA[20:]) for label, ch in INSIDE]):
    conf("near-commit-" + label, WID + " " + v)
conf("near-commit-dash-lookalike", WID + " " + SHA[:20] + "\u2013" + SHA[20:], commit=SHA[:20] + "-" + SHA[20:])
# a padded id or commit argument: the text holds only the unpadded one (the first mutant survivors)
for label, pad, lead in ARG_PADS:
    conf("near-id-arg-" + label, (WID + " " + SHA) if lead else (SHA + " " + WID), wid=(pad + WID) if lead else (WID + pad))
    conf("near-commit-arg-" + label, (SHA + " " + WID) if lead else (WID + " " + SHA),
         commit=(pad + SHA) if lead else (SHA + pad))
conf("id-only", WID)
conf("commit-only", SHA)
conf("neither", "yes")
conf("generic-yes", "yes, go ahead")
# the empty refusal: falsy texts of every type, and texts `str.strip()` empties
for label, v in FALSY:
    conf("falsy-text-" + label, v)
BLANK_TEXTS = [("space", " "), ("tab", "\t"), ("newline", "\n"), ("crlf", "\r\n"), ("vt-ff", "\x0b\x0c"),
                 ("fs-us", "\x1c\x1d\x1e\x1f"), ("nel", "\x85"), ("nbsp", "\xa0"), ("ideographic", "　"),
                 ("em-space", " "), ("line-sep", " "), ("mixed", " \t\n\xa0　 ")]
for label, v in BLANK_TEXTS:
    conf("blank-text-" + label, v)
for cp in PY_SPACE:  # each of the 29 characters alone (those the named texts above are not)
    if chr(cp) not in [v for _, v in BLANK_TEXTS]:
        conf("blank-text-u%04x" % cp, chr(cp))
for label, v in [("zwsp", "​"), ("bom", "﻿"), ("mongolian-vs", "᠎"), ("nul", "\x00"),
                 ("braille-blank", "⠀"), ("hangul-filler", "ㅤ")]:
    conf("not-blank-text-" + label, v)
for cp in NOT_SPACE:
    conf("not-blank-text-u%04x" % cp, chr(cp))
for label, v in STANDIN + [("list-of-both", [WID, SHA]), ("dict-of-both", {WID: SHA})]:
    conf("wrong-text-" + label, v)
# the id and the commit of other types
for label, v in FALSY + STANDIN:
    conf("wrong-id-" + label, WID + " " + SHA, wid=v)
    conf("wrong-commit-" + label, WID + " " + SHA, commit=v)
    conf("wrong-id-empty-text-" + label, "", wid=v)
    conf("wrong-commit-empty-text-" + label, " ", commit=v)
conf("edge-empty-id-and-commit", "x", wid="", commit="")
conf("edge-empty-id", SHA, wid="")
conf("edge-empty-commit", WID, commit="")
conf("order-id-before-commit", "nothing")
conf("order-id-refusal-before-commit-type", "nothing", commit=5)
conf("order-commit-type-after-id", WID, commit=5)
conf("order-id-type-before-commit-type", WID, wid=5, commit=None)
conf("order-text-type-before-id-type", 5, wid=5)
conf("order-empty-before-id-type", "", wid=[1])
conf("id-refused-text-escapes", "it's \"x\"\n\t\\ é\x00\x7f " + SHA)
conf("commit-refused-text-escapes", WID + " it's \"x\"\n\t\\ é\x00\x7f")
conf("id-refused-quote-id", SHA, wid="it's \"x\"\n")
conf("commit-refused-quote-commit", WID, commit="it's \"x\"\n")
conf("quote-in-text", "it's " + WID + ' "' + SHA + '"')
conf("quote-id", "it's " + SHA, wid="it's")
conf("quote-commit", WID + ' say "x"', commit='say "x"')
conf("backslash-text", WID + "\\" + SHA)
conf("unicode-id", "été " + SHA, wid="été")
conf("astral-commit", WID + " \U0001f600", commit="\U0001f600")
conf("combining-after-id", WID + "́ " + SHA)
conf("nfd-id-nfc-text", "café " + SHA, wid="café")
conf("nfc-id-nfd-text", "café " + SHA, wid="café")

# ================================================================ apply_implementation_provenance_recovery
P = "apply_implementation_provenance_recovery"
RECOVERED = {"2.2": ["AWAITING_LOCAL_IMPLEMENTATION_REVIEW", "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
                     "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"],
             "2.1": ["AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"]}


def rec_item(phase="AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", ver="2.1", **extra):
    item = {"work_item_id": "w", "governing_workflow_version": ver, "phase": phase, "state_revision": 3,
            "reviewed_implementation_head": "h", "implementation_revision": 2}
    item.update(extra)
    return {k: v for k, v in item.items() if v != "@absent"}


def recover(label, item=None, state=None, wid="w", now=NOW, **kw):
    if state is None:
        state = st(rec_item() if item is None else item)
    add(P, label, [state, wid, now], **kw)


recover("external-review")
for label, n in STORED_NOW:
    recover("now-" + label, now=n)
for ver, legal in RECOVERED.items():
    for phase in KNOWN_PHASES:
        kind = "member" if phase in legal else "nonmember"
        recover("%s-v%s-%s" % (kind, ver.replace(".", ""), slug(phase)), item=rec_item(phase, ver))
for phase in RECOVERED["2.2"]:
    for label, v in near(phase):
        recover("near-phase-%s-%s" % (slug(phase), label), item=rec_item(v, "2.2"))
for label, ver in merged([("near-2-2-space", "2.2 "), ("near-2-2-nl", "2.2\n"), ("near-2-20", "2.20"), ("near-22", "22"),
                   ("nonmember-1", "1"), ("nonmember-2-3", "2.3"), ("standin-int-22", 22), ("standin-true", True),
                   ("falsy-none", None), ("falsy-absent", "@absent"), ("falsy-empty", ""), ("falsy-zero", 0),
                   ("wrong-list", ["2.2"]), ("wrong-dict", {"2.2": 1})], version_near("2-2", "2.2")):
    recover("version-local-" + label, item=rec_item("AWAITING_LOCAL_IMPLEMENTATION_REVIEW", ver))
    recover("version-external-" + label, item=rec_item("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", ver))
for label, v in FALSY + STANDIN + [("absent", "@absent"), ("list-member", ["AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"]),
                                   ("dict-member", {"AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW": 1})]:
    recover("wrong-phase-" + label, item=rec_item(v))
    recover("wrong-phase-v22-" + label, item=rec_item(v, "2.2"))
recover("phase-quote", item=rec_item("it's \"x\""))
for label, rev in REVISIONS:
    recover("revision-" + label, item=with_revision(without(rec_item(), "state_revision"), rev))
recover("order-phase-before-revision", item=rec_item("PLANNING", state_revision="x"))
recover("order-version-read-before-phase-test", item=rec_item(["x"], ["2.2"]))
recover("key-order-existing", item={"last_transition": "old", "state_revision": 2, "z": 1,
                                    "phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"})
recover("key-order-new", item={"phase": "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW", "z": 1})
recover("head-and-revision-untouched", item=rec_item(reviewed_implementation_head=[1], implementation_revision="x"))
for label, v in WRONG:
    recover("wrong-state-" + label, state=v)
    recover("wrong-work-items-" + label, state={"work_items": v})
    recover("wrong-item-" + label, state=st(v))
recover("wrong-state-missing-work-items", state={"schema_version": 2})
recover("wrong-item-missing", state=st({}, wid="other"))
recover("refused-quote-id", state=st(rec_item("PLANNING"), wid="it's \"x\""), wid="it's \"x\"")
recover("refused-unicode-id", state=st(rec_item("PLANNING"), wid="été\n"), wid="été\n")
recover("unicode-id", state=st(rec_item(), wid="été"), wid="été", now="é")
recover("other-items-untouched", state=st(rec_item(), extra={"v": rec_item()}))
recover("deep-allowed", item=rec_item(deep=nested(120)))
recover("pin-deep", item=rec_item(deep=nested(200)), defect="DIV-NESTING")
recover("pin-deepcopy-600", item=rec_item(deep=nested(600)), defect="DIV-NESTING")
recover("pin-deepcopy-600-refused-phase", item=rec_item("PLANNING", deep=nested(600)), defect="DIV-NESTING")

# ====================================================== validate_local_implementation_review_preconditions
Q = "validate_local_implementation_review_preconditions"


def loc_item(phase="AWAITING_LOCAL_IMPLEMENTATION_REVIEW", ver="2.2", wid="w", **extra):
    item = {"work_item_id": wid, "governing_workflow_version": ver, "phase": phase, "state_revision": 3,
            "review_round_counts": {"plan": {"local": 1, "external": 1}, "implementation": {"local": 0, "external": 0}}}
    item.update(extra)
    return {k: v for k, v in item.items() if v != "@absent"}


def precond(label, item, **kw):
    add(Q, label, [item], **kw)


precond("local-review", loc_item())
for phase in KNOWN_PHASES:
    kind = "member" if phase == "AWAITING_LOCAL_IMPLEMENTATION_REVIEW" else "nonmember"
    precond("%s-%s" % (kind, slug(phase)), loc_item(phase))
for label, v in near("AWAITING_LOCAL_IMPLEMENTATION_REVIEW"):
    precond("near-phase-" + label, loc_item(v))
for label, v in FALSY + STANDIN + [("absent", "@absent"), ("list-member", ["AWAITING_LOCAL_IMPLEMENTATION_REVIEW"]),
                                   ("dict-member", {"AWAITING_LOCAL_IMPLEMENTATION_REVIEW": 1})]:
    precond("wrong-phase-" + label, loc_item(v))
VERSIONS = merged([("member-2-2", "2.2"), ("near-2-2-space", "2.2 "), ("near-space-2-2", " 2.2"), ("near-2-2-nl", "2.2\n"),
            ("near-2-2-nul", "2.2\x00"), ("near-2-20", "2.20"), ("near-2", "2"), ("near-22", "22"),
            ("near-2-2-0", "2.2.0"), ("nonmember-1", "1"), ("nonmember-2-1", "2.1"), ("nonmember-2-3", "2.3"),
            ("standin-int-22", 22), ("standin-true", True), ("falsy-none", None), ("falsy-absent", "@absent"),
            ("falsy-empty", ""), ("falsy-zero", 0), ("falsy-false", False), ("wrong-list", ["2.2"]),
            ("wrong-dict", {"2.2": 1}), ("wrong-empty-list", []), ("wrong-empty-dict", {})],
                   version_near("2-2", "2.2"))
for label, ver in VERSIONS:
    precond("version-" + label, loc_item(ver=ver))
    precond("version-wrong-phase-" + label, loc_item("PLANNING", ver=ver))
for label, wid in [("absent", "@absent"), ("none", None), ("int", 5), ("true", True), ("list", ["w"]),
                   ("dict", {"w": "it's"}), ("empty", ""), ("quote", "it's \"x\""), ("unicode", "été\U0001f600"),
                   ("newline", "a\nb")]:
    precond("item-id-version-" + label, loc_item(ver="2.1", wid=wid))
    precond("item-id-phase-" + label, loc_item("PLANNING", wid=wid))
    precond("item-id-accepted-" + label, loc_item(wid=wid))
for label, v in WRONG:
    precond("wrong-item-" + label, v)
precond("wrong-item-list-of-pairs", [["governing_workflow_version", "2.2"]])
precond("order-version-before-phase", loc_item("PLANNING", ver="2.1"))
precond("phase-quote", loc_item("it's \"x\""))
precond("deep-600", loc_item(deep=nested(600)))
precond("deep-600-refused", loc_item("PLANNING", deep=nested(600)))

# ========================================================================= record_local_implementation_review
L = "record_local_implementation_review"
AUDIT = {"verdict_sha256": "a" * 64, "run_ref": "run-1", "reviewer_model": "model-x"}
FINDINGS = "## Optional findings\n\n- O1: rename the helper\n- O2: add a test\n"


def local(label, item=None, state=None, wid="w", verdict="APPROVE", bundle_id="b1", rcid=CID, rnd=1, now=NOW,
          audit="@absent", verdict_text="@absent", **kw):
    if state is None:
        state = st(loc_item() if item is None else item)
    kwargs = {"verdict": verdict, "bundle_id": bundle_id, "review_content_id": rcid, "round": rnd, "now": now}
    if audit != "@absent":
        kwargs["audit"] = audit
    if verdict_text != "@absent":
        kwargs["verdict_text"] = verdict_text
    add(L, label, [state, wid], kwargs, **kw)


for verdict in ("APPROVE", "REVISE", "BLOCK"):
    v = slug(verdict)
    local("member-" + v, verdict=verdict)
    local("member-%s-findings" % v, verdict=verdict, verdict_text=FINDINGS)
    local("member-%s-audit" % v, verdict=verdict, audit=dict(AUDIT))
    local("member-%s-wrong-version" % v, verdict=verdict, item=loc_item(ver="2.1"))
    local("member-%s-wrong-phase" % v, verdict=verdict, item=loc_item("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"))
    local("member-%s-missing-item" % v, verdict=verdict, state=st({}, wid="other"))
    local("member-%s-bad-ledger" % v, verdict=verdict, item=loc_item(implementation_review_stages={
        "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW": {"verdict": "APPROVE"}}))
    local("member-%s-counts-null-stage" % v, verdict=verdict,
          item=loc_item(review_round_counts={"plan": None, "implementation": None}))
    local("member-%s-unicode" % v, verdict=verdict, state=st(loc_item(wid="été"), wid="été"), wid="été",
          now="é", rcid="é" * 3, bundle_id="b\U0001f600")
    for label, x in near(verdict):
        local("near-verdict-%s-%s" % (v, label), verdict=x)
for label, x in FALSY + STANDIN + [("list-member", ["APPROVE"]), ("dict-member", {"APPROVE": 1}), ("quote", "it's"),
                                   ("approved", "APPROVED"), ("reject", "REJECT")]:
    local("wrong-verdict-" + label, verdict=x)
local("order-verdict-before-state", verdict="x", state=5)
local("order-unhashable-verdict-before-state", verdict=[], state=5)
local("order-verdict-before-preconditions", verdict="x", item=loc_item("PLANNING", ver="1"))
local("order-version-before-phase", item=loc_item("PLANNING", ver="1"))
local("order-preconditions-before-block", verdict="BLOCK", item=loc_item("PLANNING"))
local("order-block-skips-ledger-check", verdict="BLOCK", item=loc_item(implementation_review_stages=5))
local("order-ledger-entry-before-phase-write", audit={"run_ref": "x"})
local("order-count-before-findings", verdict_text=FINDINGS, item=loc_item(optional_findings=5))
local("order-findings-before-revision", verdict_text=FINDINGS, item=loc_item(optional_findings=5, state_revision="x"))
local("order-revision-before-ledger-check", verdict="REVISE",
      item=loc_item(implementation_review_stages=5, state_revision="x"))
# the precondition sets through the writer
for phase in KNOWN_PHASES:
    kind = "member" if phase == "AWAITING_LOCAL_IMPLEMENTATION_REVIEW" else "nonmember"
    local("%s-phase-%s" % (kind, slug(phase)), item=loc_item(phase))
for label, x in near("AWAITING_LOCAL_IMPLEMENTATION_REVIEW"):
    local("near-phase-" + label, item=loc_item(x))
    local("near-phase-revise-" + label, verdict="REVISE", item=loc_item(x))
for label, ver in VERSIONS:
    local("version-" + label, item=loc_item(ver=ver))
    local("version-block-" + label, verdict="BLOCK", item=loc_item(ver=ver))
for label, x in FALSY + STANDIN + [("absent", "@absent"), ("list-member", ["AWAITING_LOCAL_IMPLEMENTATION_REVIEW"])]:
    local("wrong-phase-" + label, item=loc_item(x))
for label, wid in [("absent", "@absent"), ("int", 5), ("list", ["w"]), ("quote", "it's \"x\"")]:
    local("item-id-version-" + label, item=loc_item(ver="2.1", wid=wid))
    local("item-id-phase-" + label, item=loc_item("PLANNING", wid=wid))
    local("item-id-accepted-" + label, item=loc_item(wid=wid))
# the APPROVE ledger: the entry's values and the audit
for label, b in [("falsy-none", None), ("falsy-empty-str", ""), ("falsy-zero", 0), ("falsy-false", False),
                 ("falsy-empty-list", []), ("falsy-empty-dict", {}), ("wrong-int", 7), ("wrong-list", ["b"]),
                 ("wrong-dict", {"b": 1}), ("edge-quote", "it's"), ("edge-padded", " b1 \n"), ("edge-upper", "B1")]:
    local("bundle-id-" + label, bundle_id=b)
for label, r in [("falsy-none", None), ("falsy-zero", 0), ("falsy-false", False), ("falsy-empty-str", ""),
                 ("falsy-empty-list", []), ("standin-true", True), ("edge-big", 10 ** 30), ("wrong-str", "1"),
                 ("wrong-list", [1]), ("edge-negative", -1)]:
    local("round-" + label, rnd=r)
    local("round-findings-" + label, rnd=r, verdict_text=FINDINGS)
    local("round-revise-findings-" + label, rnd=r, verdict="REVISE", verdict_text=FINDINGS)
for label, rc in [("falsy-empty", ""), ("edge-short", "c"), ("edge-quote", "it's"), ("edge-upper", "C" * 64),
                  ("edge-padded", " " + CID + " ")]:
    local("review-content-id-" + label, rcid=rc)
    local("review-content-id-findings-" + label, rcid=rc, verdict_text=FINDINGS)
    local("review-content-id-revise-findings-" + label, rcid=rc, verdict="REVISE", verdict_text=FINDINGS)
for label, n in STORED_NOW:
    local("now-" + label, now=n)
    local("now-findings-" + label, now=n, verdict_text=FINDINGS)
    local("now-revise-findings-" + label, now=n, verdict="REVISE", verdict_text=FINDINGS)
for label, a in [("null", None), ("full", dict(AUDIT)), ("no-model", without(AUDIT, "reviewer_model")),
                 ("model-null", dict(AUDIT, reviewer_model=None)), ("run-ref-null", dict(AUDIT, run_ref=None)),
                 ("run-ref-absent", without(AUDIT, "run_ref")), ("extra-key", dict(AUDIT, x=1)),
                 ("key-order", dict(reversed(list(AUDIT.items())))),
                 ("wrong-sha-absent", without(AUDIT, "verdict_sha256")), ("wrong-sha-upper", dict(AUDIT, verdict_sha256="A" * 64)),
                 ("wrong-sha-short", dict(AUDIT, verdict_sha256="a" * 63)), ("wrong-sha-nl", dict(AUDIT, verdict_sha256="a" * 64 + "\n")),
                 ("wrong-sha-null", dict(AUDIT, verdict_sha256=None)), ("wrong-sha-int", dict(AUDIT, verdict_sha256=1)),
                 ("wrong-run-ref-int", dict(AUDIT, run_ref=5)), ("wrong-run-ref-empty", dict(AUDIT, run_ref="")),
                 ("wrong-model-empty", dict(AUDIT, reviewer_model="")), ("wrong-model-blank", dict(AUDIT, reviewer_model=" \n")),
                 ("wrong-model-int", dict(AUDIT, reviewer_model=5)), ("wrong-model-false", dict(AUDIT, reviewer_model=False)),
                 ("wrong-empty-dict", {}), ("wrong-empty-str", ""), ("wrong-list", [1]), ("wrong-str", "x"), ("wrong-int", 5),
                 ("wrong-true", True), ("wrong-empty-list", []), ("wrong-false", False), ("wrong-zero", 0)]:
    local("audit-" + label, audit=a)
    if label in ("full", "wrong-str", "wrong-sha-absent", "wrong-empty-str"):
        local("audit-revise-" + label, verdict="REVISE", audit=a)
        local("audit-block-" + label, verdict="BLOCK", audit=a)
# the existing ledger: replaced on APPROVE (in place), kept and validated on REVISE, ignored on BLOCK
for label, led in [("null", None), ("prior-content", {"review_content_id": "d" * 64,
                                                    "LOCAL_MODEL_IMPLEMENTATION_REVIEW": {"bundle_id": "b0", "verdict": "APPROVE",
                                                                                          "round": 1, "completed_at": "t0"},
                                                    "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW": None}),
                   ("manual-without-local", {"MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW": {"verdict": "APPROVE"}}),
                   ("local-not-approve", {"LOCAL_MODEL_IMPLEMENTATION_REVIEW": {"verdict": "REVISE"}}),
                   ("local-bad-audit", {"LOCAL_MODEL_IMPLEMENTATION_REVIEW": {"verdict": "APPROVE", "run_ref": 1}}),
                   ("wrong-int", 5), ("wrong-str", "x"), ("wrong-list", [1]), ("falsy-zero", 0), ("falsy-empty-dict", {}),
                   ("falsy-false", False), ("wrong-local-list", {"LOCAL_MODEL_IMPLEMENTATION_REVIEW": [1]})]:
    for verdict in ("APPROVE", "REVISE", "BLOCK"):
        local("ledger-%s-%s" % (slug(verdict), label), verdict=verdict,
              item=loc_item(implementation_review_stages=led))
local("ledger-in-place", item={"implementation_review_stages": None, "work_item_id": "w", "z": 1,
                               "governing_workflow_version": "2.2", "phase": "AWAITING_LOCAL_IMPLEMENTATION_REVIEW"})
# the round counts: a well-formed pair is incremented, anything else is left alone
for label, counts in [("absent", "@absent"), ("null", None), ("zeroes", {"plan": None, "implementation": {"local": 0, "external": 0}}),
                      ("big", {"plan": None, "implementation": {"local": 2 ** 64 - 1, "external": 3}}),
                      ("bool-count", {"plan": None, "implementation": {"local": True, "external": 0}}),
                      ("edge-negative", {"plan": None, "implementation": {"local": -1, "external": 0}}),
                      ("extra-stage", {"plan": None, "implementation": {"local": 0, "external": 0}, "x": 1}),
                      ("missing-plan", {"implementation": {"local": 0, "external": 0}}),
                      ("extra-role", {"plan": None, "implementation": {"local": 0, "external": 0, "x": 0}}),
                      ("bad-plan", {"plan": 5, "implementation": {"local": 0, "external": 0}}),
                      ("wrong-list", [0]), ("wrong-str", "x"), ("key-order", {"implementation": {"external": 4, "local": 1}, "plan": None})]:
    local("counts-" + label, item=loc_item(review_round_counts=counts))
    local("counts-revise-" + label, verdict="REVISE", item=loc_item(review_round_counts=counts))
# the Optional findings of the verdict text
for label, text in [("none", None), ("empty", ""), ("no-section", "## Findings\n- B1: x\n"), ("findings", FINDINGS),
                    ("placeholder", "## Optional findings\n\n- None.\n"), ("duplicate", "## Optional findings\n- O1: a\n- O1: a\n"),
                    ("heading", "## Optional findings\n### O1 heading\nbody\n")]:
    local("findings-" + label, verdict_text=text)
    local("findings-revise-" + label, verdict="REVISE", verdict_text=text)
    local("findings-block-" + label, verdict="BLOCK", verdict_text=text)
local("findings-edge-indented-heading", verdict_text="  ## Optional findings\n- a\n")
local("findings-edge-trailing-blank", verdict_text="## Optional findings\n- a\n   more\n\n  ")
local("findings-existing-merge", verdict_text=FINDINGS, item=loc_item(optional_findings={}))
local("findings-wrong-existing-list", verdict_text=FINDINGS, item=loc_item(optional_findings=[1]))
for label, rev in REVISIONS:
    local("revision-" + label, item=with_revision(without(loc_item(), "state_revision"), rev))
    if label.startswith(("falsy", "standin", "wrong-null", "wrong-str")):
        local("revision-revise-" + label, verdict="REVISE", item=with_revision(without(loc_item(), "state_revision"), rev))
local("key-order-existing", item={"last_transition": "old", "state_revision": 2, "phase": "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
                                  "work_item_id": "w", "governing_workflow_version": "2.2", "z": 1})
local("key-order-new-revise", verdict="REVISE", item={"work_item_id": "w", "governing_workflow_version": "2.2",
                                                      "phase": "AWAITING_LOCAL_IMPLEMENTATION_REVIEW", "z": 1})
for label, v in WRONG:
    local("wrong-state-" + label, state=v)
    local("wrong-work-items-" + label, state={"work_items": v})
    local("wrong-item-" + label, state=st(v))
local("wrong-state-missing-work-items", state={"schema_version": 2})
local("wrong-item-missing", state=st({}, wid="other"))
local("other-items-untouched", state=st(loc_item(), extra={"v": loc_item()}))
local("deep-allowed", item=loc_item(deep=nested(120)))
local("deep-block-allowed", verdict="BLOCK", item=loc_item(deep=nested(120)))
local("pin-deep", item=loc_item(deep=nested(200)), defect="DIV-NESTING")
local("pin-deep-bundle-id", bundle_id=nested(200), defect="DIV-NESTING")
local("pin-deep-block", verdict="BLOCK", item=loc_item(deep=nested(200)), defect="DIV-NESTING")
local("pin-deepcopy-600", item=loc_item(deep=nested(600)), defect="DIV-NESTING")
local("pin-deepcopy-600-block", verdict="BLOCK", item=loc_item(deep=nested(600)), defect="DIV-NESTING")
local("pin-deepcopy-600-refused-phase", item=loc_item("PLANNING", deep=nested(600)), defect="DIV-NESTING")
local("deepcopy-600-bad-verdict-first", verdict="x", item=loc_item(deep=nested(600)))


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("ps5o-*"):
        if old.name not in CASES:
            shutil.rmtree(old)
    for cid, case in CASES.items():
        d = out / cid
        d.mkdir(exist_ok=True)
        (d / "case.json").write_text(json.dumps(case, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    pins = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else None
    if pins:
        pins.write_text("".join(f"{c} {d}\n" for c, d in sorted(DEFECTS.items())))
    print(len(CASES), "cases,", len(DEFECTS), "pins declared up front")


if __name__ == "__main__":
    main()
