#!/usr/bin/env python3
"""Writes the `ps5m-*` function cases of slice 5m (the approval basis and the technical-approval
transitions of `workflow_state.py`) into CASESDIR: `case.json`; `parity.py record` writes
`expected/`. Deterministic: the same inputs give byte-identical cases. Reads nothing from the
repository. The confirmation cases are an adversarial set: near misses, other ids and stages,
whitespace, case, Unicode lookalikes and normal forms, and id and stage variants for `work_item_id in text`
and `stage in text`.
Usage: gen_cases.py CASESDIR [PINS_FILE]   (PINS_FILE: `<case id> <register id>` per line)"""
import json, pathlib, shutil, sys

SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CASES = {}
DEFECTS = {}  # case id -> register id
SLUG = {"validate_user_confirmation": "confirm", "resolve_approval_basis": "basis",
        "resolve_policy_approval_basis": "policy", "record_technical_review_block_pin": "pin",
        "apply_technical_approval": "apply", "mark_technical_approval_stale": "stale"}


def add(fn, label, args=(), kwargs=None, defect=None):
    cid = "ps5m-" + SLUG[fn] + "-" + label
    assert cid not in CASES, cid
    case = {
        "id": cid, "kind": "function", "description": label,
        "function": {"python": "parity_wrappers.ps11_" + fn, "rust_op": "pure_state." + fn, "rust_shim": SHIM},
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


# Values a hand edit can put where a dict, a list or a str is expected.
WRONG = [("none", None), ("int", 5), ("true", True), ("false", False), ("zero", 0), ("str", "abc"),
         ("empty-str", ""), ("list", ["a"]), ("empty-list", []), ("dict", {"a": 1}), ("empty-dict", {})]
REVISIONS = [("absent", None), ("one", 1), ("seven", 7), ("zero", 0), ("negative", -1),
             ("true", True), ("false", False), ("big", 10 ** 30), ("int64-max", 2 ** 63 - 1),
             ("uint64-max", 2 ** 64 - 1), ("wrong-null", "@null"), ("wrong-str", "3"),
             ("wrong-list", [1]), ("wrong-dict", {"a": 1})]
STAGES = ["plan", "implementation", "acceptance"]
BAD_STAGES = [("plan-title", "Plan"), ("plan-upper", "PLAN"), ("plan-lead-space", " plan"),
              ("plan-trail-space", "plan "), ("plans", "plans"), ("impl", "impl"),
              ("technical", "technical"), ("functional", "functional"), ("retirement", "retirement"),
              ("approval", "approval"), ("empty", ""), ("cyrillic-a", "plаn"),
              ("fullwidth", "ｐlan"), ("nul", "plan\x00"), ("wrong-null", None), ("wrong-int", 1),
              ("wrong-true", True), ("wrong-false", False), ("wrong-list", ["plan"]),
              ("wrong-empty-list", []), ("wrong-dict", {"plan": 1}), ("wrong-empty-dict", {})]


def with_revision(item, rev):
    item = dict(item)
    if rev == "@null":
        item["state_revision"] = None
    elif rev is not None:
        item["state_revision"] = rev
    return item


def st(item, wid="w", extra=None):
    state = {"schema_version": 2, "work_items": {wid: item}}
    if extra:
        state["work_items"].update(extra)
    return state


# ====================================================================== validate_user_confirmation
V = "validate_user_confirmation"


def conf(label, text, wid="milestone-8", stage="implementation", **kw):
    add(V, label, [text], {"work_item_id": wid, "stage": stage}, **kw)


ID, STG = "milestone-8", "implementation"
# texts for which `work_item_id in text` and `stage in text` both hold
conf("exact", "approve milestone-8 implementation")
conf("bare-pair", "milestone-8 implementation")
conf("reversed-order", "implementation milestone-8")
conf("no-separator", "milestone-8implementation")
conf("stage-first-no-separator", "implementationmilestone-8")
conf("repeated", "milestone-8 milestone-8 implementation implementation")
conf("id-in-longer-id", "approve milestone-80 implementation")
conf("id-prefix-of-longer-id", "approve milestone-8a implementation")
conf("id-inside-word", "xmilestone-8x implementation")
conf("stage-plural", "milestone-8 implementations")
conf("stage-compound", "milestone-8 implementation-review")
conf("stage-inside-word", "milestone-8 reimplementationed")
conf("lead-trail-space", "   milestone-8   implementation   ")
conf("tab-newline", "\tmilestone-8\nimplementation\r\n")
conf("nbsp-separator", "milestone-8 implementation")
conf("ideographic-space-separator", "milestone-8　implementation")
conf("nul-separator", "milestone-8\x00implementation")
conf("zwsp-after-id", "milestone-8​ implementation")
conf("combining-after-id", "milestone-8́ implementation")
conf("combining-after-stage", "milestone-8 implementatioń")
conf("sentence", "I, the user, approve the implementation of milestone-8 now.")
conf("long-text", "x" * 5000 + " milestone-8 " + "y" * 5000 + " implementation")
conf("emoji-around", "\U0001f600milestone-8\U0001f600implementation\U0001f600")
conf("rtl-mark-around", "‏milestone-8‏ implementation")
# rejected: near misses of the id
conf("id-upper", "MILESTONE-8 implementation")
conf("id-title", "Milestone-8 implementation")
conf("id-other-number", "milestone-9 implementation")
conf("id-truncated", "milestone- implementation")
conf("id-spaced", "milestone - 8 implementation")
conf("id-underscore", "milestone_8 implementation")
conf("id-no-hyphen", "milestone8 implementation")
conf("id-hyphen-u2010", "milestone‐8 implementation")
conf("id-nb-hyphen-u2011", "milestone‑8 implementation")
conf("id-en-dash", "milestone–8 implementation")
conf("id-minus-sign", "milestone−8 implementation")
conf("id-cyrillic-i", "mіlestone-8 implementation")
conf("id-cyrillic-o", "milestоne-8 implementation")
conf("id-fullwidth-m", "ｍilestone-8 implementation")
conf("id-fullwidth-digit", "milestone-８ implementation")
conf("id-arabic-digit", "milestone-٨ implementation")
conf("id-superscript-digit", "milestone-⁸ implementation")
conf("id-zwsp-inside", "mile​stone-8 implementation")
conf("id-zwj-inside", "milestone‍-8 implementation")
conf("id-soft-hyphen-inside", "mile­stone-8 implementation")
conf("id-bidi-override", "‮8-enotselim‬ implementation")
conf("id-reversed", "8-enotselim implementation")
conf("id-newline-inside", "milestone-\n8 implementation")
# rejected: near misses of the stage
conf("stage-title", "milestone-8 Implementation")
conf("stage-upper", "milestone-8 IMPLEMENTATION")
conf("stage-truncated", "milestone-8 implement")
conf("stage-typo", "milestone-8 implemenation")
conf("stage-spaced", "milestone-8 imple mentation")
conf("stage-cyrillic-a", "milestone-8 implementаtion")
conf("stage-cyrillic-i", "milestone-8 іmplementation")
conf("stage-dotted-capital-i", "milestone-8 İMPLEMENTATION")
conf("stage-fullwidth", "milestone-8 ｉmplementation")
conf("stage-zwsp-inside", "milestone-8 implemen​tation")
conf("stage-soft-hyphen-inside", "milestone-8 implemen­tation")
conf("stage-other-plan", "milestone-8 plan")
conf("stage-other-acceptance", "milestone-8 acceptance")
conf("stage-technical", "milestone-8 technical approval")
conf("stage-only", "implementation")
conf("id-only", "milestone-8")
conf("neither", "approve")
conf("generic-yes", "yes")
conf("generic-approve", "approved, go ahead")
# empty and whitespace-only
for label, text in [("empty", ""), ("space", " "), ("spaces", "    "), ("tab", "\t"), ("newline", "\n"),
                    ("crlf", "\r\n"), ("vt-ff", "\x0b\x0c"), ("fs-gs-rs-us", "\x1c\x1d\x1e\x1f"),
                    ("nel", "\x85"), ("nbsp", " "), ("ogham", " "), ("en-quad", " "),
                    ("hair", " "), ("line-sep", " "), ("para-sep", " "),
                    ("narrow-nbsp", " "), ("math-space", " "), ("ideographic", "　"),
                    ("mixed-ws", " \t\n　 \x1c")]:
    conf("empty-" + label, text)
# not whitespace to str.strip(): the text is not empty, and it fails the id test
for label, text in [("zwsp", "​"), ("zwnj", "‌"), ("bom", "﻿"), ("mongolian-vs", "᠎"),
                    ("nul", "\x00"), ("del", "\x7f"), ("braille-blank", "⠀"), ("hangul-filler", "ㅤ")]:
    conf("not-ws-" + label, text)
# the id or the stage only surrounded by whitespace
conf("ws-around-id-only", "　milestone-8 ")
# Unicode normal forms: a composed id against a decomposed text and the reverse
conf("nfc-id-nfd-text", "café plan", wid="café", stage="plan")
conf("nfd-id-nfc-text", "café plan", wid="café", stage="plan")
conf("nfc-id-nfc-text", "café plan", wid="café", stage="plan")
conf("ligature-fi", "ﬁx plan", wid="fix", stage="plan")
conf("sharp-s", "STRASSE plan", wid="straße", stage="plan")
conf("kelvin-sign", "K-1 plan", wid="K-1", stage="plan")
conf("astral-id", "\U0001f600 acceptance", wid="\U0001f600", stage="acceptance")
conf("astral-id-missing", "\U0001f601 acceptance", wid="\U0001f600", stage="acceptance")
# other work item ids and stages
for stage in STAGES:
    conf("stage-%s-ok" % stage, "w %s" % stage, wid="w", stage=stage)
    for other in STAGES:
        if other != stage:
            conf("stage-%s-named-%s" % (stage, other), "w %s" % other, wid="w", stage=stage)
conf("id-empty-matches-any", "plan", wid="", stage="plan")
conf("id-empty-and-empty-text", "", wid="", stage="plan")
conf("id-is-stage", "plan", wid="plan", stage="plan")
conf("id-holds-stage", "legacy-plan", wid="legacy-plan", stage="plan")
conf("id-holds-other-stage", "legacy-plan implementation", wid="legacy-plan", stage="implementation")
conf("id-holds-stage-text-lacks-it", "x implementation", wid="implementation-x", stage="implementation")
conf("id-space", "a b plan", wid="a b", stage="plan")
conf("id-space-only", " plan ", wid=" ", stage="plan")
conf("id-lead-space-missing", "w plan", wid=" w", stage="plan")
conf("id-trail-space-missing", "xw\tplan", wid="w ", stage="plan")
conf("id-newline", "a\nb plan", wid="a\nb", stage="plan")
conf("id-quotes", "it's \"x\" plan", wid="it's \"x\"", stage="plan")
conf("id-quote-missing", "its plan", wid="it's", stage="plan")
conf("id-backslash-missing", "a\\\\b plan", wid="a\\b\\c", stage="plan")
conf("id-regex-chars", "a.*b plan", wid="a.*b", stage="plan")
conf("id-regex-chars-missing", "axxb plan", wid="a.*b", stage="plan")
conf("repr-nonprint", "x\x7f\x85 ​ ퟿\U000e0001 plan", wid="w", stage="plan")
conf("repr-quotes", "it's \"w\" plan", wid="z", stage="plan")
conf("repr-only-single", "it's", wid="w", stage="plan")
conf("repr-only-double", 'say "hi"', wid="w", stage="plan")
conf("repr-stage-missing", "it's \"w\"", wid="w", stage="plan")
# the stage first: a bad stage refuses before the text is read
for label, stage in BAD_STAGES:
    conf("bad-stage-" + label, "milestone-8 implementation plan", stage=stage)
conf("bad-stage-with-empty-text", "", stage="approval")
conf("bad-stage-with-wrong-text", 5, stage="approval")
conf("bad-stage-wrong-list-with-empty-text", "", stage=["plan"])
# wrong types of the text and the id
for label, v in WRONG + [("one", 1), ("list-of-text", ["milestone-8 implementation"]),
                         ("dict-of-text", {"milestone-8 implementation": 1})]:
    conf("wrong-text-" + label, v)
for label, v in [("none", None), ("int", 5), ("true", True), ("false", False), ("zero", 0),
                 ("list", ["milestone-8"]), ("empty-list", []), ("dict", {"a": 1}), ("empty-dict", {})]:
    conf("wrong-id-" + label, "milestone-8 implementation", wid=v)
    conf("wrong-id-empty-text-" + label, "", wid=v)
conf("wrong-id-whitespace-text", " ", wid=5)
conf("wrong-id-text-int", 3, wid=None)

# ========================================================================== resolve_approval_basis
B = "resolve_approval_basis"
GOOD = "approve w implementation"


def basis(label, status="APPROVE", fb="b1", cur="b1", uc=GOOD, wid="w", stage="implementation",
          pinned="@absent", **kw):
    kwargs = {"latest_round_status": status, "feedback_bundle_id": fb, "current_bundle_id": cur,
              "user_confirmation": uc, "work_item_id": wid, "stage": stage}
    if pinned != "@absent":
        kwargs["pinned_block"] = pinned
    add(B, label, [], kwargs, **kw)


basis("external-approve")
basis("external-approve-plan", stage="plan", uc="w plan")
basis("external-approve-acceptance", stage="acceptance", uc="w acceptance")
basis("external-approve-pinned-false", pinned=False)
basis("external-approve-pinned-none", pinned=None)
basis("external-approve-pinned-zero", pinned=0)
basis("external-approve-pinned-empty-str", pinned="")
basis("external-approve-pinned-empty-list", pinned=[])
basis("external-approve-pinned-empty-dict", pinned={})
basis("override-bundle-differs", fb="b0")
basis("override-feedback-none", fb=None)
basis("override-feedback-none-current-none", fb=None, cur=None)
basis("external-approve-empty-ids", fb="", cur="")
basis("override-feedback-empty", fb="", cur="b1")
basis("override-bundle-case", fb="B1")
basis("override-bundle-trailing-space", fb="b1 ")
basis("override-bundle-nfd", fb="café", cur="café")
basis("external-approve-int-true", fb=1, cur=True)
basis("external-approve-int-int", fb=7, cur=7)
basis("external-approve-false-zero", fb=False, cur=0)
basis("override-int-str", fb=1, cur="1")
basis("external-approve-list-equal", fb=["a", 1], cur=["a", True])
basis("external-approve-dict-equal", fb={"a": 1, "b": 2}, cur={"b": 2, "a": 1})
basis("override-dict-differs", fb={"a": 1}, cur={"a": 2})
basis("override-current-none-feedback-set", fb="b1", cur=None)
for label, status in [("revise", "REVISE"), ("approve-lower", "approve"), ("approve-title", "Approve"),
                      ("approve-space", "APPROVE "), ("approved", "APPROVED"), ("empty", ""),
                      ("approve-nl", "APPROVE\n"), ("block-nl", "BLOCK\n"),
                      ("block-lower", "block"), ("block-title", "Block"), ("block-space", " BLOCK"),
                      ("wrong-null", None), ("wrong-int", 1), ("wrong-true", True), ("wrong-list", ["APPROVE"]),
                      ("wrong-list-block", ["BLOCK"]), ("wrong-dict", {"APPROVE": 1})]:
    basis("status-" + label, status=status)
basis("block", status="BLOCK")
basis("block-before-empty-confirmation", status="BLOCK", uc=None)
basis("block-before-bad-stage", status="BLOCK", stage="approval", uc="")
basis("block-before-wrong-confirmation", status="BLOCK", uc=5)
basis("block-pinned-false", status="BLOCK", pinned=False)
for label, pinned in [("true", True), ("one", 1), ("negative", -1), ("str", "x"), ("str-false", "False"),
                      ("list", [0]), ("dict", {"a": None}), ("big", 10 ** 30)]:
    basis("pinned-" + label, pinned=pinned)
basis("pinned-wins-over-block", status="BLOCK", pinned=True)
basis("pinned-wins-over-bad-stage", stage=["plan"], uc=None, pinned=True)
basis("pinned-wins-over-empty-confirmation", uc="", pinned=True)
basis("pinned-current-none", cur=None, pinned=True)
basis("pinned-current-int", cur=5, pinned=True)
basis("pinned-current-list", cur=["a", "b'c"], pinned=True)
basis("pinned-current-quote", cur="it's", pinned=True)
for label, v in [("none", None), ("int", 5), ("true", True), ("list", ["w", 1]), ("dict", {"w": None}),
                 ("quote", "it's"), ("empty", "")]:
    basis("pinned-message-id-" + label, wid=v, pinned=True)
    basis("block-message-id-" + label, wid=v, status="BLOCK")
    basis("block-message-stage-" + label, stage=v, status="BLOCK")
basis("pinned-message-stage-dict", stage={"a": [1, None]}, pinned=True)
for label, uc in [("none", None), ("empty", ""), ("space", "   "), ("false", False), ("zero", 0),
                  ("empty-list", []), ("empty-dict", {}), ("int", 5), ("true", True), ("list", [GOOD]),
                  ("dict", {GOOD: 1}), ("other-id", "approve x implementation"),
                  ("other-stage", "approve w plan"), ("id-upper", "W implementation"),
                  ("stage-upper", "w IMPLEMENTATION"), ("id-only", "w"), ("stage-only", "implementation"),
                  ("longer-id", "w2 implementation"), ("nbsp", " ")]:
    basis("confirmation-" + label, uc=uc)
    basis("confirmation-%s-override" % label, uc=uc, fb=None)
basis("confirmation-checked-for-external", uc="nope")
basis("bad-stage", stage="approval")
basis("bad-stage-empty-confirmation", stage="approval", uc=None)
basis("bad-stage-unhashable", stage=["implementation"])
basis("bad-stage-dict", stage={"implementation": 1})
basis("wrong-id-int", wid=5, uc="5 implementation")
basis("wrong-id-none", wid=None)
basis("wrong-id-list", wid=["w"])
basis("empty-id", wid="", uc="implementation")
basis("unicode", wid="été", uc="été implementation", fb="\U0001f600", cur="\U0001f600")

# =================================================================== resolve_policy_approval_basis
P = "resolve_policy_approval_basis"
REQS = [{"id": "R1", "detail": "first", "met": True}, {"id": "R2", "detail": "second", "met": False}]


def ev(gate="technical_approval", mode="automatic", satisfiable=True, bundle="b1", reqs="@absent", **extra):
    e = {"gate": gate, "mode": mode, "satisfiable": satisfiable, "bundle_id": bundle}
    for k in list(e):
        if e[k] == "@absent":
            del e[k]
    if reqs != "@absent":
        e["requirements"] = reqs
    e.update(extra)
    return e


def policy(label, item=None, stage="implementation", evaluation=None, state=None, wid="w", **kw):
    if state is None:
        state = st({"phase": "AWAITING_TECHNICAL_APPROVAL"} if item is None else item)
    if evaluation is None:
        evaluation = ev(gate="plan_approval" if stage == "plan" else "technical_approval")
    add(P, label, [state, wid, stage, evaluation], **kw)


policy("implementation-satisfied")
policy("plan-satisfied", stage="plan")
policy("plan-ignores-pins", stage="plan", item={"technical_review_block_pins": [{"bundle_id": "b1"}]},
       evaluation=ev(gate="plan_approval"))
policy("plan-item-not-dict", stage="plan", item=["x"])
policy("plan-item-str", stage="plan", item="abc")
policy("plan-item-none", stage="plan", item=None, state=st(None))
policy("plan-wrong-item-missing", stage="plan", state=st({}, wid="other"))
policy("plan-wrong-state-list", stage="plan", state=["w"])
policy("plan-wrong-work-items-str", stage="plan", state={"work_items": "w"})
for label, stage in BAD_STAGES + [("acceptance", "acceptance")]:
    policy("bad-stage-" + label, stage=stage)
policy("bad-stage-before-state", stage="acceptance", state=5)
policy("bad-stage-unhashable-before-state", stage=["plan"], state=5)
for label, v in WRONG:
    policy("wrong-state-" + label, state=v)
    policy("wrong-work-items-" + label, state={"work_items": v})
    policy("wrong-item-" + label, state=st(v))
    policy("wrong-pins-" + label, item={"technical_review_block_pins": v})
    policy("wrong-evaluation-" + label, evaluation=v)
    policy("wrong-evaluation-pinned-" + label, item={"technical_review_block_pins": [{"bundle_id": "b1"}]},
           evaluation=v)
    policy("wrong-pin-entry-" + label, item={"technical_review_block_pins": [v]})
    policy("wrong-requirements-" + label, evaluation=ev(mode="manual", reqs=v))
    policy("wrong-requirement-entry-" + label, evaluation=ev(mode="manual", reqs=[v]))
    policy("wrong-requirement-id-" + label,
           evaluation=ev(mode="manual", reqs=[{"id": v, "detail": "d", "met": False}]))
    policy("wrong-requirement-detail-" + label,
           evaluation=ev(mode="manual", reqs=[{"id": "R", "detail": v, "met": False}]))
policy("wrong-state-missing-work-items", state={"schema_version": 2})
policy("wrong-item-missing", state=st({}, wid="other"))
policy("wrong-pins-str-iterated", item={"technical_review_block_pins": "ab"})
policy("wrong-pins-dict-iterated", item={"technical_review_block_pins": {"b1": 1}})
policy("wrong-pins-seven", item={"technical_review_block_pins": 7})
policy("pins-absent", item={})
policy("pins-null", item={"technical_review_block_pins": None})
policy("pins-other-bundle", item={"technical_review_block_pins": [{"bundle_id": "b0"}]})
policy("pins-match", item={"technical_review_block_pins": [{"bundle_id": "b1"}]})
policy("pins-match-second", item={"technical_review_block_pins": [{"bundle_id": "b0"}, {"bundle_id": "b1"}]})
policy("pins-match-then-malformed", item={"technical_review_block_pins": [{"bundle_id": "b1"}, 5]})
policy("pins-malformed-then-match", item={"technical_review_block_pins": [5, {"bundle_id": "b1"}]})
policy("pins-both-missing-bundle", item={"technical_review_block_pins": [{}]}, evaluation=ev(bundle="@absent"))
policy("pins-null-bundle-evaluation-missing", item={"technical_review_block_pins": [{"bundle_id": None}]},
       evaluation=ev(bundle="@absent"))
policy("pins-missing-bundle-evaluation-set", item={"technical_review_block_pins": [{}]})
policy("pins-int-true", item={"technical_review_block_pins": [{"bundle_id": 1}]}, evaluation=ev(bundle=True))
policy("pins-list-bundle", item={"technical_review_block_pins": [{"bundle_id": ["b", 1]}]},
       evaluation=ev(bundle=["b", 1]))
policy("pins-quote-bundle", item={"technical_review_block_pins": [{"bundle_id": "it's"}]},
       evaluation=ev(bundle="it's"))
policy("pin-entry-read-before-evaluation", item={"technical_review_block_pins": [5]}, evaluation="x")
policy("pin-entry-read-before-evaluation-list", item={"technical_review_block_pins": [[]]}, evaluation=None)
policy("pins-match-with-other-gate", item={"technical_review_block_pins": [{"bundle_id": "b1"}]},
       evaluation=ev(gate="plan_approval"))
policy("pins-match-not-satisfiable", item={"technical_review_block_pins": [{"bundle_id": "b1"}]},
       evaluation=ev(satisfiable=False))
for label, gate in [("other", "plan_approval"), ("none", None), ("absent", "@absent"), ("int", 1),
                    ("list", ["technical_approval"]), ("upper", "TECHNICAL_APPROVAL"), ("quote", "it's")]:
    policy("gate-" + label, evaluation=ev(gate=gate))
policy("gate-plan-given-technical", stage="plan", evaluation=ev(gate="technical_approval"))
policy("gate-checked-before-mode", evaluation=ev(gate="x", mode="manual", reqs=None))
for label, mode in [("manual", "manual"), ("upper", "AUTOMATIC"), ("none", None), ("absent", "@absent"),
                    ("int", 1), ("list", ["automatic"]), ("quote", "it's")]:
    policy("mode-" + label, evaluation=ev(mode=mode, reqs=REQS))
# Near misses of the pin's bundle id, `mode` and `gate`: case and a trailing space.
policy("pin-case", item={"technical_review_block_pins": [{"bundle_id": "B1"}]})
policy("pin-trail", item={"technical_review_block_pins": [{"bundle_id": "b1 "}]})
policy("mode-trail", evaluation=ev(mode="automatic ", reqs=REQS))
policy("gate-trail", evaluation=ev(gate="technical_approval "))
for label, sat in [("false", False), ("zero", 0), ("empty", ""), ("none", None), ("absent", "@absent"),
                   ("empty-list", [])]:
    policy("unsatisfiable-" + label, evaluation=ev(satisfiable=sat, reqs=REQS))
for label, sat in [("one", 1), ("str", "no"), ("list", [0]), ("dict", {"a": 0})]:
    policy("satisfiable-truthy-" + label, evaluation=ev(satisfiable=sat))
policy("unmet-none-listed", evaluation=ev(satisfiable=False))
policy("unmet-empty", evaluation=ev(satisfiable=False, reqs=[]))
policy("unmet-all-met", evaluation=ev(satisfiable=False, reqs=[{"id": "R1", "detail": "d", "met": True}]))
policy("unmet-several", evaluation=ev(satisfiable=False, reqs=[
    {"id": "R1", "detail": "first", "met": False}, {"id": "R2", "detail": "second", "met": True},
    {"id": "R3", "detail": "third"}, {"id": "R4", "detail": "fourth", "met": 0}]))
for label, met in [("none", None), ("zero", 0), ("empty", ""), ("empty-list", []), ("one", 1), ("str", "x"),
                   ("list", [0]), ("true", True)]:
    policy("unmet-met-" + label, evaluation=ev(satisfiable=False, reqs=[{"id": "R", "detail": "d", "met": met}]))
policy("unmet-met-skips-missing-id", evaluation=ev(satisfiable=False, reqs=[{"met": True}]))
policy("unmet-missing-id", evaluation=ev(satisfiable=False, reqs=[{"detail": "d"}]))
policy("unmet-missing-detail", evaluation=ev(satisfiable=False, reqs=[{"id": "R"}]))
policy("unmet-missing-both", evaluation=ev(satisfiable=False, reqs=[{}]))
policy("unmet-eager-later-entry", evaluation=ev(satisfiable=False, reqs=[
    {"id": "R1", "detail": "first", "met": False}, {"detail": "no id"}]))
policy("unmet-eager-later-non-dict", evaluation=ev(satisfiable=False, reqs=[
    {"id": "R1", "detail": "first", "met": False}, "R2"]))
policy("unmet-requirements-null", evaluation=ev(satisfiable=False, reqs=None))
policy("unmet-requirements-str", evaluation=ev(satisfiable=False, reqs="ab"))
policy("unmet-requirements-empty-str", evaluation=ev(satisfiable=False, reqs=""))
policy("unmet-requirements-dict", evaluation=ev(satisfiable=False, reqs={"R1": 1}))
policy("unmet-requirements-empty-dict", evaluation=ev(satisfiable=False, reqs={}))
policy("unmet-requirements-int", evaluation=ev(satisfiable=False, reqs=3))
policy("unmet-requirements-true", evaluation=ev(satisfiable=False, reqs=True))
policy("unmet-text-quotes", evaluation=ev(satisfiable=False, reqs=[
    {"id": "it's", "detail": 'say "hi"', "met": False}, {"id": "a\nb", "detail": "é\x7f", "met": False}]))
policy("unmet-text-both-quotes", evaluation=ev(satisfiable=False, reqs=[
    {"id": "it's \"x\"", "detail": "\\", "met": False}]))
policy("unmet-text-values", evaluation=ev(satisfiable=False, reqs=[
    {"id": None, "detail": True, "met": False}, {"id": 5, "detail": ["a", {"b": None}], "met": False},
    {"id": {"k": "it's"}, "detail": "", "met": False}]))
policy("unmet-text-astral", evaluation=ev(satisfiable=False, reqs=[{"id": "\U0001f600", "detail": "​",
                                                                    "met": False}]))
policy("unicode-id", state=st({}, wid="été"), wid="été", evaluation=ev(satisfiable=False))
policy("quote-id", state=st({}, wid="it's"), wid="it's", evaluation=ev(gate="x"))
policy("evaluation-extra-keys", evaluation=ev(extra=1, requirements=REQS))
policy("deep-state-600", item={"deep": nested(600)})
policy("deep-evaluation", evaluation=ev(satisfiable=False, reqs=[{"id": nested(50), "detail": "d", "met": False}]))

# ===================================================================== record_technical_review_block_pin
N = "record_technical_review_block_pin"


def pin(label, item=None, state=None, wid="w", bundle="b1", rcid="r1", now="2026-12-07T00:00:00Z", **kw):
    if state is None:
        state = st({"phase": "AWAITING_TECHNICAL_APPROVAL"} if item is None else item)
    add(N, label, [state, wid], {"bundle_id": bundle, "review_content_id": rcid, "now": now}, **kw)


pin("first-pin")
pin("first-pin-other-keys", item={"phase": "X", "last_transition": "old", "state_revision": 3, "z": 1})
pin("pins-empty-list", item={"technical_review_block_pins": []})
pin("pins-other-bundle", item={"technical_review_block_pins": [{"bundle_id": "b0", "review_content_id": "r0",
                                                                  "recorded_at": "t0"}]})
pin("pins-already", item={"technical_review_block_pins": [{"bundle_id": "b1"}], "state_revision": 4})
pin("pins-already-second", item={"technical_review_block_pins": [{"bundle_id": "b0"}, {"bundle_id": "b1"}]})
pin("pins-already-then-malformed", item={"technical_review_block_pins": [{"bundle_id": "b1"}, 5]})
pin("pins-malformed-then-already", item={"technical_review_block_pins": [5, {"bundle_id": "b1"}]})
pin("pins-bundle-case", item={"technical_review_block_pins": [{"bundle_id": "B1"}]})
pin("pins-bundle-missing", item={"technical_review_block_pins": [{}]})
pin("pins-bundle-null", item={"technical_review_block_pins": [{"bundle_id": None}]})
pin("pins-bundle-empty-matches", item={"technical_review_block_pins": [{"bundle_id": ""}]}, bundle="")
pin("pins-bundle-int", item={"technical_review_block_pins": [{"bundle_id": 1}]}, bundle="1")
pin("pins-same-bundle-other-content", item={"technical_review_block_pins": [{"bundle_id": "b1",
                                                                             "review_content_id": "rX"}]})
for label, v in WRONG:
    pin("wrong-state-" + label, state=v)
    pin("wrong-work-items-" + label, state={"work_items": v})
    pin("wrong-item-" + label, state=st(v))
    pin("wrong-pins-" + label, item={"technical_review_block_pins": v})
    pin("wrong-pin-entry-" + label, item={"technical_review_block_pins": [v]})
pin("wrong-state-missing-work-items", state={"schema_version": 2})
pin("wrong-item-missing", state=st({}, wid="other"))
pin("wrong-pins-seven", item={"technical_review_block_pins": 7})
pin("wrong-pins-dict-keys", item={"technical_review_block_pins": {"b1": 1}})
for label, rev in REVISIONS:
    pin("revision-" + label, item=with_revision({"phase": "X"}, rev))
pin("revision-error-after-append", item={"technical_review_block_pins": [], "state_revision": "x"})
pin("unicode", item={}, bundle="é\U0001f600", rcid="it's \"x\"", now="été")
pin("empty-strings", item={}, bundle="", rcid="", now="")
pin("other-items-untouched", state=st({"a": 1}, extra={"v": {"technical_review_block_pins": "x"}}))
pin("deep-allowed", item={"deep": nested(120)})
pin("pin-deep", item={"deep": nested(200)}, defect="DIV-NESTING")
pin("pin-deepcopy-600", item={"deep": nested(600)}, defect="DIV-NESTING")
pin("pin-already-pinned-deep-600", item={"technical_review_block_pins": [{"bundle_id": "b1"}], "deep": nested(600)},
    defect="DIV-NESTING")
pin("wrong-pins-deep-600", item={"technical_review_block_pins": 7, "deep": nested(600)})

# ========================================================================== apply_technical_approval
A = "apply_technical_approval"


def rec(basis="EXTERNAL_APPROVE", **over):
    r = {"status": "CURRENT", "basis": basis, "stage": "implementation", "reviewed_bundle_id": "b1",
         "approved_review_content_id": "c1", "review_content_manifest": [{"path": "a.py"}],
         "reviewed_content_commit": "abc", "user_confirmation": "approve w implementation",
         "recorded_at": "t", "waived_guarantees": []}
    if basis == "LEGACY_V1":
        r.update(reviewed_bundle_id=None, approved_review_content_id=None, review_content_manifest=None)
    if basis == "POLICY_SATISFIED":
        r["policy_evidence"] = {k: "x" for k in (
            "policy_digest", "policy_source", "file_digest", "adopted_digest", "adopted_at", "requirements",
            "inputs", "floor_digest", "trust", "evaluated_at", "workflow_release")}
        r["user_confirmation"] = "policy:x"
    r.update(over)
    return r


def apply(label, item=None, record=None, state=None, wid="w", now="2026-12-07T00:00:00Z", **kw):
    if state is None:
        state = st({"phase": "AWAITING_TECHNICAL_APPROVAL", "state_revision": 3} if item is None else item)
    add(A, label, [state, wid, rec() if record is None else record, now], **kw)


apply("external-approve")
apply("user-override", record=rec("USER_OVERRIDE"))
apply("legacy", record=rec("LEGACY_V1"))
apply("policy-satisfied", record=rec("POLICY_SATISFIED"))
apply("replaces-existing", item={"technical_approval": {"status": "STALE"}, "phase": "X", "z": 1})
apply("key-order-new-keys-last", item={"z": 1})
apply("phase-in-place", item={"phase": "AWAITING_TECHNICAL_APPROVAL", "a": 1, "technical_approval": None,
                              "last_transition": "old", "state_revision": 9})
apply("record-key-order", record=dict(reversed(list(rec().items()))))
apply("record-extra-keys", record=rec(extra={"x": [1, None]}))
apply("plan-only-rule-not-applied", record=rec(reviewed_content_commit="c"))
for label, r in [("bad-status", rec(status="current")), ("bad-basis", rec(basis="X")),
                 ("missing-bundle", rec(reviewed_bundle_id=None)), ("empty-confirmation", rec(user_confirmation="")),
                 ("bad-manifest", rec(review_content_manifest={"review_content_manifest": []})),
                 ("bad-waiver", rec(waived_guarantees=["x"])),
                 ("policy-evidence-on-external", rec(policy_evidence={"policy_digest": "x"})),
                 ("policy-confirmation", rec("POLICY_SATISFIED", user_confirmation="policy:y"))]:
    apply("invalid-record-" + label, record=r)
    apply("invalid-record-before-state-" + label, record=r, state=5)
for label, v in WRONG:
    apply("wrong-record-" + label, record=v)
    apply("wrong-state-" + label, state=v)
    apply("wrong-work-items-" + label, state={"work_items": v})
    apply("wrong-item-" + label, state=st(v))
apply("wrong-state-missing-work-items", state={"schema_version": 2})
apply("wrong-item-missing", state=st({}, wid="other"))
for label, rev in REVISIONS:
    apply("revision-" + label, item=with_revision({"phase": "X"}, rev))
apply("unicode", state=st({}, wid="é"), wid="é", now="\U0001f600",
      record=rec(user_confirmation="é implementation  "))
apply("other-items-untouched", state=st({"a": 1}, extra={"v": {"phase": "PLANNING"}}))
apply("deep-allowed", item={"deep": nested(120)})
apply("deep-record-allowed", record=rec(extra=nested(120)))
apply("pin-deep", item={"deep": nested(200)}, defect="DIV-NESTING")
apply("pin-deepcopy-600", item={"deep": nested(600)}, defect="DIV-NESTING")
apply("invalid-record-deep-600", item={"deep": nested(600)}, record=rec(status="x"))

# ===================================================================== mark_technical_approval_stale
S = "mark_technical_approval_stale"
TA = {"status": "CURRENT", "basis": "EXTERNAL_APPROVE", "reviewed_bundle_id": "b1"}


def stale(label, item=None, state=None, wid="w", now="2026-12-07T00:00:00Z", **kw):
    if state is None:
        state = st({"phase": "AWAITING_FUNCTIONAL_REVIEW", "technical_approval": dict(TA)} if item is None else item)
    add(S, label, [state, wid, now], **kw)


stale("current")
stale("status-in-place", item={"technical_approval": {"basis": "X", "status": "CURRENT", "z": 1}})
stale("status-appended", item={"technical_approval": {"basis": "X"}})
stale("already-stale", item={"technical_approval": {"status": "STALE"}})
stale("empty-record", item={"technical_approval": {}})
stale("no-record", item={"phase": "X"})
stale("null-record", item={"technical_approval": None})
for label, v in WRONG:
    stale("wrong-state-" + label, state=v)
    stale("wrong-work-items-" + label, state={"work_items": v})
    stale("wrong-item-" + label, state=st(v))
    if v is not None:
        stale("wrong-record-" + label, item={"technical_approval": v})
stale("wrong-record-list-int", item={"technical_approval": [1, 2]})
stale("wrong-record-negative", item={"technical_approval": -1})
stale("wrong-state-missing-work-items", state={"schema_version": 2})
stale("wrong-item-missing", state=st({}, wid="other"))
for label, rev in REVISIONS:
    stale("revision-" + label, item=with_revision({"technical_approval": {"status": "CURRENT"}}, rev))
stale("unicode", state=st({"technical_approval": {}}, wid="it's é"), wid="it's é", now="é")
stale("no-record-quote-id", state=st({}, wid="it's \"x\""), wid="it's \"x\"")
stale("no-record-newline-id", state=st({}, wid="a\nb"), wid="a\nb")
stale("other-items-untouched", state=st({"technical_approval": {}}, extra={"v": {"technical_approval": {}}}))
stale("deep-allowed", item={"technical_approval": {"status": "CURRENT"}, "deep": nested(120)})
stale("deep-record-allowed", item={"technical_approval": {"status": "CURRENT", "deep": nested(120)}})
stale("pin-deep", item={"technical_approval": {}, "deep": nested(200)}, defect="DIV-NESTING")
stale("pin-deepcopy-600", item={"technical_approval": {}, "deep": nested(600)}, defect="DIV-NESTING")
stale("deep-no-record-600", item={"deep": nested(600)})


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("ps5m-*"):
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
