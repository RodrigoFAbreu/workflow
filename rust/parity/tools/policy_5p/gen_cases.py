#!/usr/bin/env python3
"""Writes the `ps5p-*` function cases of slice 5p (the policy evidence and approval records of
`workflow_state.py`) into CASESDIR: `case.json`; `parity.py record` writes `expected/`.
Deterministic: the same inputs give byte-identical cases. Reads `fixture_repo.json` (slice GP-3's
six-commit repository) and `fixture_repo_adopted.json` (its seven-commit variant with the adoption commit) next to this file and nothing else.

Every label names the class of the value it feeds to one decision: `member` / `nonmember` of a
set or an equality, `near-<how>` (case, a leading or trailing space or newline, a NUL, a prefix, a
suffix, the tail, a leading character, a separator lookalike, an inner space, `""`, a one-element
list), `falsy-<value>`, `standin-<value>` (`True` for `1`, an int for a
str), `wrong-<type>`, `order-<what>` (which of two faults is raised first), `absent-<what>`,
`short` / `not-hex`, `deep-<n>`, and `revision-<value>`.
Usage: gen_cases.py CASESDIR [PINS_FILE]   (PINS_FILE: `<case id> <register id>` per line)"""
import copy, json, pathlib, shutil, sys

HERE = pathlib.Path(__file__).resolve().parent
SHIM = ["{RUST_TARGET}/workflow-core-parity-shim"]
CASES = {}
DEFECTS = {}  # case id -> register id
SLUG = {"local_review_audit": "local-review-audit", "policy_ledger_inputs": "policy-ledger-inputs",
        "build_policy_evidence": "build-policy-evidence",
        "build_policy_approval_record": "build-policy-approval-record",
        "assert_policy_still_satisfied": "assert-policy-still-satisfied",
        "gate_satisfied_by_trailer": "gate-satisfied-by-trailer",
        "create_remediation_child_work_item": "create-remediation-child-work-item",
        "mark_pr_key_applied": "mark-pr-key-applied"}
REPO_SPEC = json.loads((HERE / "fixture_repo.json").read_text())


def add(fn, label, args=(), kwargs=None, defect=None, repo=False):
    cid = "ps5p-" + SLUG[fn] + "-" + label
    assert cid not in CASES, cid
    case = {
        "id": cid, "kind": "function", "description": label,
        "function": {"python": "parity_wrappers.ps14_" + fn, "rust_op": "pure_state." + fn, "rust_shim": SHIM},
        "args": list(args), "kwargs": kwargs or {}, "env": {}, "normalize": [], "cwd_tree": False,
    }
    if repo:
        case["repo"] = copy.deepcopy(REPO_SPEC)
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
FALSY = [("none", None), ("zero", 0), ("empty-str", ""), ("empty-list", []), ("empty-dict", {}), ("false", False)]
REVISIONS = [("absent", None), ("one", 1), ("seven", 7), ("zero", 0), ("negative", -1),
             ("true", True), ("false", False), ("big", 10 ** 30), ("int64-max", 2 ** 63 - 1),
             ("uint64-max", 2 ** 64 - 1), ("wrong-null", "@null"), ("wrong-str", "3"),
             ("wrong-list", [1]), ("wrong-dict", {"a": 1})]


SEPARATORS = {"-": "dash", "_": "underscore", ":": "colon", ".": "dot", "/": "slash"}


def near(word, stand=True):
    """Near misses of `word`: case, spaces, a newline, a NUL, a prefix and a suffix, the tail (`word[1:]`), a
    leading character, a leading newline, an inner space, the separators of `word` swapped for lookalikes,
    `""`, and (`stand`: where any decoded value may stand in for a `str`) a one-element list and the list
    of its characters."""
    out = [("upper", word.upper()), ("title", word[:1].upper() + word[1:]), ("lead-space", " " + word),
           ("trail-space", word + " "), ("trail-nl", word + "\n"), ("nul", word + "\x00"),
           ("prefix", word[:-1]), ("suffix", word + "s"),
           ("tail", word[1:]), ("lead-char", "0" + word), ("lead-nl", "\n" + word),
           ("inner-space", word[:len(word) // 2] + " " + word[len(word) // 2:])]
    sep = next((c for c in word if c in SEPARATORS), None)
    if sep is not None:
        out += [("sep-" + name, word.replace(sep, other)) for other, name in SEPARATORS.items() if other != sep]
    out.append(("empty", ""))
    if stand:
        out += [("list-of-one", [word]), ("list-of-chars", list(word))]
    return [(k, v) for k, v in out if v != word]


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


# ====================================================================== the repository fixture
C0 = "741aa7cbe1057a6f5d4b151c28d8d1c0816f11dc"
C2 = "07dd1658d679697350556109775d849350f0677b"
C3 = "89df866f9e8411e61079faafb287d75906bc2846"
# The review content ids of the fixture (recomputed by `check_ids.py`): the implementation stage
# of `wi` with base c0 at HEAD, and its plan stage with base c3 and the plan-stage exclusions of
# PLAN_ARTIFACTS.
IMPL_ID = "41753dc18c3ac6a06bca005d73401611769e56d8553ec519746566c0a2eb32a1"
PLAN_ID = "a8a1f1e163991235f90b5b8cd554c9fb0c411adfa24be205fe6b67748887a455"
BUNDLE = "1" * 64
DEFAULT_DIGEST = "bae758b4f4ce132042f656ca8ff42d47634c2abae3b005efbb3aa2c9513e56a3"
_ARTS = json.loads(REPO_SPEC["commits"][1]["files"]["docs/ai-workflow/registry/wi-artifacts.json"])
_ARTS["plan_stage"]["excluded_prefixes"][".ai-review/"] = "bundles"
PLAN_ARTIFACTS = json.dumps(_ARTS, indent=2) + "\n"
SHA0 = "0" * 64


def ledger_entry(model, **kw):
    e = {"verdict": "APPROVE", "bundle_id": BUNDLE, "round": 1, "reviewer_model": model,
         "verdict_sha256": SHA0, "run_ref": "session:local x"}
    e.update(kw)
    return e


def git_item(stage, **over):
    item = {"work_item_id": "wi", "work_item_type": "process", "work_item_kind": "process",
            "base_commit": C3 if stage == "plan" else C0, "phase": "AWAITING_TECHNICAL_APPROVAL",
            "governing_workflow_version": "2.2", "plan_path": "docs/plan.md",
            "registry_path": "docs/registry.json", "mapping_path": "docs/mapping.json", "plan_revision": 3,
            "reviewed_implementation_head": C2,
            "plan_review_stages": {"LOCAL_MODEL_PLAN_REVIEW": ledger_entry("anthropic/x"),
                                   "MANUAL_EXTERNAL_PLAN_REVIEW": ledger_entry("openai/z", round=2)},
            "implementation_review_stages": {
                "LOCAL_MODEL_IMPLEMENTATION_REVIEW": ledger_entry("anthropic/x"),
                "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW": ledger_entry("openai/y", run_ref=None)}}
    for k, v in over.items():
        if v == "@absent":
            item.pop(k, None)
        else:
            item[k] = v
    return item


def git_state(stage, **over):
    return {"schema_version": 1, "work_items": {"wi": git_item(stage, **over)}}


def status(rcid, bundle=BUNDLE, reachable=True, cause=None):
    inputs = {"current_review_content_id": rcid}
    if bundle != "@absent":
        inputs["bundle_id"] = bundle
    return {"reachable": reachable, "cause": cause, "inputs": inputs}


def gate_status(stage, rcid="@default", **kw):
    rcid = (PLAN_ID if stage == "plan" else IMPL_ID) if rcid == "@default" else rcid
    name = "plan_approval_gate_status" if stage == "plan" else "technical_approval_gate_status"
    return {name: status(rcid, **kw)}


def setup(state, feedback="Status: APPROVE\nReviewed bundle ID: %s\n\n## Findings\n" % BUNDLE, policy=None,
          extra=()):
    steps = [{"write": "docs/ai-workflow/registry/wi-artifacts.json", "text": PLAN_ARTIFACTS}]
    if feedback is not None:
        steps.append({"write": ".ai-review/wi/feedback/REVIEW_FEEDBACK.md", "text": feedback})
    if isinstance(state, dict) and isinstance(state.get("work_items"), dict):
        steps.append({"write": "docs/ai-workflow/WORKFLOW_STATE.json", "text": json.dumps(state, indent=2) + "\n"})
    if policy is not None:
        steps.append({"write": "docs/ai-workflow/GATE_POLICY.json", "text": policy})
    steps.extend(extra)
    return steps


def policy_text(human=False, plan_require=("distinct_reviewer_models",),
                tech_require=("distinct_reviewer_models",), gates_human=None):
    p = {"schema_version": 1, "human_approval": human,
         "gates": {"plan_approval": {"require": list(plan_require)},
                   "technical_approval": {"require": list(tech_require)},
                   "acceptance": {"require_ci": True, "requires_pr_approved": False, "required_flows": []}},
         "pr_review": {"enabled": True, "reopen_on": ["changes_requested", "checks_failed"]}}
    for g in gates_human or ():
        p["gates"][g]["human"] = True
    return json.dumps(p, indent=2) + "\n"


# ====================================================================== local_review_audit
A = "local_review_audit"
EFFECTIVE = {"policy": {"plan_approval": {"human": False, "require": ["distinct_reviewer_models"]},
                        "technical_approval": {"human": False, "require": ["distinct_reviewer_models"]}}}
VERDICT = "Status: APPROVE\nReviewer model: anthropic/claude-x\n"


def audit(label, state=None, wid="w", stage="plan", text=VERDICT, path=".ai-review/w/feedback/REVIEW_FEEDBACK.md",
          seam="@default", setup_steps=None, repo=False, **kw):
    if state is None:
        state = st({"work_item_id": wid, "governing_workflow_version": "2.2"}, wid=wid)
    if seam == "@default":
        seam = {"effective": copy.deepcopy(EFFECTIVE)}
    kwargs = {"feedback_text": text, "feedback_path": path, "seam": seam}
    if setup_steps is not None:
        kwargs["setup"] = setup_steps
    add(A, label, [".", state, wid, stage], kwargs, repo=repo, **kw)


audit("member-plan")
audit("member-implementation", stage="implementation")
audit("nonmember-acceptance", stage="acceptance")
for which in ("plan", "implementation"):
    for how, v in near(which, stand=False):
        audit("near-stage-%s-%s" % (which, how), stage=v)
audit("nonmember-stage-empty", stage="")
audit("member-mode-automatic-canned", seam={"effective": copy.deepcopy(EFFECTIVE), "mode": "automatic"})
audit("nonmember-mode-human-canned", seam={"effective": copy.deepcopy(EFFECTIVE), "mode": "human"})
# `gate_mode`: `_ALWAYS_HUMAN` per gate, then the gate's `human`
for gv, label in [("1", "always-human-1"), ("2.1", "always-human-2-1"), ("2.2", "automatic-2-2"),
                  ("2.10", "near-2-10"), ("2.1 ", "near-2-1-trail-space"), (None, "absent-version"),
                  (22, "standin-int")]:
    for stage in ("plan", "implementation"):
        audit("member-gv-%s-%s" % (label, stage) if label.startswith(("always", "automatic"))
              else "gv-%s-%s" % (label, stage), stage=stage,
              state=st({"work_item_id": "w", "governing_workflow_version": gv}))
audit("member-gate-human-true", seam={"effective": {"policy": {"plan_approval": {"human": True, "require": []}}}})
for label, v in FALSY:
    audit("falsy-gate-human-" + label,
          seam={"effective": {"policy": {"plan_approval": {"human": v, "require": ["distinct_reviewer_models"]}}}})
audit("standin-gate-human-one", seam={"effective": {"policy": {"plan_approval": {"human": 1, "require": []}}}})
audit("standin-gate-human-str", seam={"effective": {"policy": {"plan_approval": {"human": "no", "require": []}}}})
# `"distinct_reviewer_models" in require`
REQ = "distinct_reviewer_models"
for label, req in [("member", [REQ]), ("member-with-other", ["x", REQ]), ("nonmember-empty", []),
                   ("nonmember-other", ["x"])] + [("near-" + h, [v]) for h, v in near(REQ, stand=False)] + [
                   ("member-str-substring", "a distinct_reviewer_models b"), ("member-str-exact", REQ),
                   ("nonmember-str", "distinct"), ("member-dict-key", {REQ: 1}), ("nonmember-dict", {"x": 1}),
                   ("wrong-int", 5), ("wrong-none", None), ("wrong-true", True), ("standin-list-int", [1])]:
    audit("require-" + label, seam={"effective": {"policy": {"plan_approval": {"human": False, "require": req}}}})
# the verdict's `Reviewer model:` header, read only when distinct models are required
for label, text in [("model-declared", VERDICT), ("model-absent", "Status: APPROVE\n"),
                    ("model-empty", "Status: APPROVE\nReviewer model:\n"),
                    ("model-crlf", "Status: APPROVE\r\nReviewer model: openai/gpt\r\n"),
                    ("text-empty", ""), ("text-unicode", "Status: APPROVE\nReviewer model: é/ü\n\U0001f600"),
                    ("text-nul", "Status: APPROVE\x00\nReviewer model: a/b\n")]:
    audit("text-" + label, text=text)
    audit("text-" + label + "-not-required",
          text=text, seam={"effective": {"policy": {"plan_approval": {"human": False, "require": []}}}})
# the run reference: `session:local <path>` exactly
for label, path in [("path-plain", "x"), ("path-empty", ""), ("path-space", "a b"), ("path-unicode", "é/\U0001f600"),
                    ("path-newline", "a\nb"), ("near-path-lead-space", " x"), ("near-path-trail-space", "x "),
                    ("near-path-trail-nl", "x\n"), ("path-nul", "a\x00b"), ("path-absolute", "/abs/p"),
                    ("path-backslash", "a\\b")]:
    audit("run-ref-" + label, path=path)
    audit("run-ref-" + label + "-human", path=path, seam={"effective": copy.deepcopy(EFFECTIVE), "mode": "human"})
# the state and the seam's values
for label, v in WRONG:
    audit("wrong-state-" + label, state=v)
    audit("wrong-work-items-" + label, state={"work_items": v})
    audit("wrong-item-" + label, state=st(v))
    audit("wrong-effective-" + label, seam={"effective": v})
    audit("wrong-policy-" + label, seam={"effective": {"policy": v}})
    audit("wrong-gate-" + label, seam={"effective": {"policy": {"plan_approval": v}}})
audit("absent-item", state=st({}, wid="other"))
audit("absent-work-items", state={"schema_version": 2})
audit("absent-gate", seam={"effective": {"policy": {"technical_approval": {"human": False, "require": []}}}})
audit("absent-require", seam={"effective": {"policy": {"plan_approval": {"human": False}}}})
audit("absent-human", seam={"effective": {"policy": {"plan_approval": {"require": []}}}})
audit("absent-effective-canned", seam={})
audit("raises-effective", seam={"effective": {"raise": ["GatePolicyError", "the policy file is broken"]}})
audit("order-stage-before-state", stage="acceptance", state=5)
audit("unicode-id", state=st({"work_item_id": "é", "governing_workflow_version": "2.2"}, wid="é"), wid="é")
audit("deep-state-allowed", state=st({"governing_workflow_version": "2.2", "deep": nested(120)}))
audit("deep-state-600", state=st({"governing_workflow_version": "2.2", "deep": nested(600)}))
# the native policy read of the repository fixture
NATIVE_STATE = {"schema_version": 1, "work_items": {"wi": {"work_item_id": "wi", "governing_workflow_version": "2.2"}}}
for stage in ("plan", "implementation"):
    audit("native-default-" + stage, state=NATIVE_STATE, wid="wi", stage=stage, seam="@native",
          setup_steps=[], repo=True)
    audit("native-human-" + stage, state=NATIVE_STATE, wid="wi", stage=stage, seam="@native",
          setup_steps=[{"write": "docs/ai-workflow/GATE_POLICY.json", "text": policy_text(human=True)}], repo=True)
    audit("native-no-require-" + stage, state=NATIVE_STATE, wid="wi", stage=stage, seam="@native",
          setup_steps=[{"write": "docs/ai-workflow/GATE_POLICY.json",
                        "text": policy_text(plan_require=(), tech_require=())}], repo=True)
audit("native-corrupt-policy", state=NATIVE_STATE, wid="wi", seam="@native",
      setup_steps=[{"write": "docs/ai-workflow/GATE_POLICY.json", "text": "{"}], repo=True)
audit("native-always-human-1", state={"schema_version": 1, "work_items": {"wi": {"governing_workflow_version": "1"}}},
      wid="wi", seam="@native", setup_steps=[], repo=True)

# ====================================================================== _policy_ledger_inputs
L = "policy_ledger_inputs"


def ledger(label, entry, **kw):
    add(L, label, [entry], **kw)


FULL = {"bundle_id": "b", "verdict": "APPROVE", "round": 2, "verdict_sha256": SHA0, "run_ref": "r",
        "reviewer_model": "anthropic/x"}
ledger("member-null", None)
ledger("member-full", FULL)
ledger("order-keys-reversed", dict(reversed(list(FULL.items()))))
ledger("absent-all", {})
for k in FULL:
    e = dict(FULL)
    del e[k]
    ledger("absent-" + k.replace("_", "-"), e)
ledger("extra-keys-hashed", dict(FULL, extra=[1, {"z": None}], other="é"))
ledger("unicode-values", {"verdict": "é", "run_ref": "\U0001f600", "round": -1})
ledger("values-wrong-types", {"bundle_id": 1, "verdict": None, "round": "2", "verdict_sha256": [],
                              "run_ref": {"a": 1}, "reviewer_model": True})
ledger("big-int", {"round": 10 ** 30})
for label, v in WRONG:
    if v is not None:
        ledger(("falsy-" if not v else "wrong-") + label, v)
ledger("wrong-list-of-pairs", [["verdict", "APPROVE"]])
ledger("deep-allowed", {"verdict": "APPROVE", "deep": nested(120)})
ledger("deep-200", {"verdict": "APPROVE", "deep": nested(200)}, defect="DIV-NESTING")
ledger("deep-600", {"verdict": "APPROVE", "deep": nested(600)}, defect="DIV-NESTING")

# ====================================================================== build_policy_evidence
E = "build_policy_evidence"
REQS = [{"id": "gate_reachable", "met": True, "detail": "the approval gate is reachable"},
        {"id": "distinct_reviewer_models", "met": True, "detail": "families 'a' and 'b' differ"}]


def ev(**over):
    e = {"gate": "plan_approval", "mode": "automatic", "source": "default", "policy_digest": DEFAULT_DIGEST,
         "satisfiable": True, "obtainable": [], "digests": {"file": None, "adopted": None, "floor": None},
         "requirements": copy.deepcopy(REQS), "bundle_id": BUNDLE,
         "evidence": {"review_content_id": PLAN_ID, "bundle_id": BUNDLE, "gate_status_digest": "d" * 64,
                      "ledger": {"local": dict(FULL), "manual": None}}}
    for k, v in over.items():
        if v == "@absent":
            e.pop(k, None)
        else:
            e[k] = v
    return e


ADOPTION = {"adopted_at": "2026-01-02T00:00:00Z", "sha256": "a" * 64, "by": "x"}


def evid(label, state=None, evaluation=None, now="2026-12-07T00:00:00Z", **kw):
    if state is None:
        state = {"schema_version": 1, "work_items": {}, "gate_policy_adoption": dict(ADOPTION)}
    add(E, label, [".", state, ev() if evaluation is None else evaluation], {"now": now}, **kw)


evid("member-default")
evid("member-adopted", evaluation=ev(digests={"file": "f" * 64, "adopted": "a" * 64, "floor": "c" * 64}))
for label, v in FALSY:
    evid("falsy-adopted-" + label, evaluation=ev(digests={"file": None, "adopted": v, "floor": None}))
for label, v in [("true", True), ("one", 1), ("str", "x"), ("list", [0]), ("dict", {"a": None})]:
    evid("truthy-adopted-" + label, evaluation=ev(digests={"file": None, "adopted": v, "floor": None}))
# `state.get("gate_policy_adoption") or {}`, read only when the adopted digest is truthy
ADOPTED = {"file": None, "adopted": "a" * 64, "floor": None}
for label, v in FALSY:
    evid("falsy-adoption-" + label, state={"gate_policy_adoption": v}, evaluation=ev(digests=dict(ADOPTED)))
    evid("falsy-adoption-" + label + "-not-adopted", state={"gate_policy_adoption": v})
evid("absent-adoption", state={}, evaluation=ev(digests=dict(ADOPTED)))
evid("absent-adopted-at", state={"gate_policy_adoption": {"x": 1}}, evaluation=ev(digests=dict(ADOPTED)))
for label, v in [("int", 5), ("true", True), ("str", "abc"), ("list", ["a"])]:
    evid("wrong-adoption-" + label, state={"gate_policy_adoption": v}, evaluation=ev(digests=dict(ADOPTED)))
    evid("wrong-adoption-" + label + "-not-adopted", state={"gate_policy_adoption": v})
for label, v in WRONG:
    evid("wrong-state-" + label, state=v)
    evid("wrong-evaluation-" + label, evaluation=v)
    evid("wrong-digests-" + label, evaluation=ev(digests=v))
    evid("wrong-evidence-" + label, evaluation=ev(evidence=v))
    evid("wrong-requirements-" + label, evaluation=ev(requirements=v))
    evid("wrong-requirement-" + label, evaluation=ev(requirements=[v]))
    evid("wrong-ledger-" + label, evaluation=ev(evidence={"review_content_id": "c", "gate_status_digest": "g",
                                                          "ledger": v}))
    if v is not None:
        evid("wrong-ledger-entry-" + label, evaluation=ev(evidence={"review_content_id": "c", "gate_status_digest": "g",
                                                                    "ledger": {"local": v}}))
for k in ("evidence", "digests", "policy_digest", "source", "requirements"):
    evid("absent-evaluation-" + k.replace("_", "-"), evaluation=ev(**{k: "@absent"}))
for k in ("file", "adopted", "floor"):
    d = {"file": None, "adopted": None, "floor": None}
    del d[k]
    evid("absent-digest-" + k, evaluation=ev(digests=d))
for k in ("review_content_id", "ledger", "gate_status_digest"):
    e = ev()
    del e["evidence"][k]
    evid("absent-evidence-" + k.replace("_", "-"), evaluation=e)
# the read order of two faults
evid("order-evidence-before-digests", evaluation=ev(evidence="@absent", digests="@absent"))
evid("order-adoption-before-evaluation", state=5, evaluation=5)
evid("order-source-before-file", evaluation=ev(source="@absent", digests={}))
evid("order-requirements-before-ledger", evaluation=ev(requirements=5, evidence={"ledger": 5}))
evid("order-ledger-before-floor", evaluation=ev(evidence={"review_content_id": 1, "ledger": 5},
                                                 digests={"file": 1, "adopted": None}))
evid("order-gate-status-before-floor", evaluation=ev(evidence={"review_content_id": 1, "ledger": {}},
                                                      digests={"file": 1, "adopted": None}))
evid("order-requirement-before-later", evaluation=ev(requirements=[5, "x"]))
# `dict(r)` of a requirement
for label, r in [("pairs", [["id", "x"], ["met", True]]), ("two-char-strings", ["ab", "cd"]),
                 ("pair-of-dicts", [{"a": 1, "b": 2}]), ("empty-list", []), ("empty-str", ""),
                 ("str-long", "abc"), ("pair-too-long", [[1, 2, 3]]), ("pair-element-null", [None]),
                 ("pair-element-int", [5]), ("dup-keys", [["a", 1], ["a", 2]]), ("key-order", {"z": 1, "a": 2}),
                 ("nested-values", {"id": {"x": [1]}, "met": None})]:
    evid("requirement-" + label, evaluation=ev(requirements=[r]))
evid("requirement-int-key", evaluation=ev(requirements=[[[1, "x"]]]))
evid("requirement-bool-key", evaluation=ev(requirements=[[[True, "x"], [None, "y"]]]))
evid("requirement-int-and-str-key", evaluation=ev(requirements=[[[1, "x"], ["1", "y"]]]), defect="DIV-NONSTR-KEYS")
evid("requirements-dict-keys", evaluation=ev(requirements={"ab": 1}))
evid("requirements-str", evaluation=ev(requirements="ab"))
evid("requirements-many", evaluation=ev(requirements=[{"id": str(i), "met": i % 2 == 0, "detail": "d"} for i in range(30)]))
# the ledger
evid("ledger-empty", evaluation=ev(evidence={"review_content_id": "c", "gate_status_digest": "g", "ledger": {}}))
evid("ledger-both-null", evaluation=ev(evidence={"review_content_id": "c", "gate_status_digest": "g",
                                                 "ledger": {"local": None, "manual": None}}))
evid("ledger-order", evaluation=ev(evidence={"review_content_id": "c", "gate_status_digest": "g",
                                             "ledger": {"manual": dict(FULL), "local": {}, "z": None}}))
evid("ledger-extra-names", evaluation=ev(evidence={"review_content_id": "c", "gate_status_digest": "g",
                                                   "ledger": {"é": {"verdict": 1}, "": None}}))
evid("evidence-extra-keys-dropped", evaluation=ev(evidence={"review_content_id": "c", "gate_status_digest": "g",
                                                            "ledger": {}, "bundle_id": "x", "more": 1}))
for label, v in [("null", None), ("int", 5), ("list", [1]), ("dict", {"a": 1}), ("unicode", "é")]:
    evid("passthrough-policy-digest-" + label, evaluation=ev(policy_digest=v))
    evid("passthrough-source-" + label, evaluation=ev(source=v))
    evid("passthrough-review-content-id-" + label,
         evaluation=ev(evidence={"review_content_id": v, "gate_status_digest": v, "ledger": {}}))
evid("now-unicode", now="\U0001f600é")
evid("now-empty", now="")
evid("evaluation-key-order-irrelevant", evaluation=dict(reversed(list(ev().items()))))
evid("deep-allowed", evaluation=ev(evidence={"review_content_id": nested(120), "gate_status_digest": "g", "ledger": {}}))
evid("deep-200", evaluation=ev(evidence={"review_content_id": nested(200), "gate_status_digest": "g", "ledger": {}}),
     defect="DIV-NESTING")
evid("deep-ledger-entry-600", evaluation=ev(evidence={"review_content_id": "c", "gate_status_digest": "g",
                                                      "ledger": {"local": {"deep": nested(600)}}}),
     defect="DIV-NESTING")
evid("deep-state-600", state={"gate_policy_adoption": {}, "deep": nested(600)})

# ====================================================================== gate_satisfied_by_trailer
T = "gate_satisfied_by_trailer"


def trailer(label, digest="@default", record=None, **kw):
    if record is None:
        record = {"status": "CURRENT", "policy_evidence": {"policy_digest": DEFAULT_DIGEST if digest == "@default"
                                                           else digest}}
    add(T, label, [record], **kw)


trailer("member")
for label, d in [("short-11", DEFAULT_DIGEST[:11]), ("short-12", DEFAULT_DIGEST[:12]), ("short-13", DEFAULT_DIGEST[:13]),
                 ("empty", ""), ("not-hex", "zz" * 32), ("unicode", "é" * 20), ("astral", "\U0001f600" * 14),
                 ("combining", "é" * 10), ("newline", "abc\ndef\nghijkl"), ("nul", "\x00" * 13),
                 ("upper", DEFAULT_DIGEST.upper())]:
    trailer("digest-" + label, d)
for label, d in [("list-short", [1, "a"]), ("list-13", list(range(13))), ("list-empty", []),
                 ("list-nested", [[1], {"a": None}, "é"]), ("dict", {"a": 1}), ("empty-dict", {}), ("none", None),
                 ("int", 5), ("zero", 0), ("true", True), ("false", False)]:
    trailer("wrong-digest-" + label, d)
for label, v in WRONG:
    trailer("wrong-record-" + label, record=v)
    trailer("wrong-evidence-" + label, record={"policy_evidence": v})
trailer("absent-evidence", record={"status": "CURRENT"})
trailer("absent-digest", record={"policy_evidence": {}})
trailer("deep-record-600", record={"policy_evidence": {"policy_digest": "abc"}, "deep": nested(600)})

# ====================================================================== create_remediation_child_work_item
R = "create_remediation_child_work_item"
CONFIG = {"default_workflow_version": "2.2", "supported_versions": ["1", "2.1", "2.2"]}
PARENT = {"work_item_id": "p", "work_item_type": "product", "work_item_kind": "product", "phase": "AWAITING_FUNCTIONAL_REVIEW"}


def child(label, state=None, config=None, parent="p", plan_path="docs/p-rem.md", registry_path="docs/p-rem.json",
          base_commit="abc123", now="2026-12-07T00:00:00Z", **kw):
    if state is None:
        state = {"schema_version": 1, "active_work_item_id": "p", "work_items": {"p": dict(PARENT)}}
    add(R, label, [state, copy.deepcopy(CONFIG) if config is None else config],
        {"parent_work_item_id": parent, "plan_path": plan_path, "registry_path": registry_path,
         "base_commit": base_commit, "now": now}, **kw)


def items(*pairs, base=None):
    out = {"p": dict(PARENT)} if base is None else base
    for wid, item in pairs:
        out[wid] = item
    return {"schema_version": 1, "work_items": out}


child("member-first")
child("member-second", state=items(("p-remediation-1", {"parent_work_item_id": "p"})))
child("member-third-other-ids", state=items(("x", {"parent_work_item_id": "p"}), ("y", {"parent_work_item_id": "p"})))
child("member-ninth", state=items(*[("c%d" % i, {"parent_work_item_id": "p"}) for i in range(8)]))
child("member-tenth", state=items(*[("c%d" % i, {"parent_work_item_id": "p"}) for i in range(9)]))
child("nonmember-other-parent", state=items(("q-remediation-1", {"parent_work_item_id": "q"})))
for how, v in near("p-x"):
    child("near-parent-field-" + how, parent="p-x",
          state=items(("c", {"parent_work_item_id": v}), base={"p-x": dict(PARENT)}))
for label, v in FALSY + [("standin-true", True), ("standin-one", 1), ("standin-list", ["p"]),
                         ("standin-dict", {"p": 1})]:
    child(("falsy-parent-field-" if not label.startswith("standin") else "parent-field-") + label,
          state=items(("c", {"parent_work_item_id": v})))
child("standin-parent-field-int-for-str", parent="1", state=items(("c", {"parent_work_item_id": 1}), base={"1": dict(PARENT)}))
child("standin-parent-field-true-for-str", parent="True", state=items(("c", {"parent_work_item_id": True}),
                                                                       base={"True": dict(PARENT)}))
child("parent-self-counted", state=items(base={"p": dict(PARENT, parent_work_item_id="p")}))
child("absent-parent-field", state=items(("c", {"phase": "X"})))
# the child id: collisions and the id rule
child("member-collision", state=items(("p-remediation-2", {"phase": "X"}), ("c", {"parent_work_item_id": "p"})))
child("nonmember-collision-near", state=items(("p-remediation-1 ", {"phase": "X"})))
child("member-id-length-64", parent="p" * 50, state=items(base={"p" * 50: dict(PARENT)}))
child("nonmember-id-length-65", parent="p" * 51, state=items(base={"p" * 51: dict(PARENT)}))
child("child-id-unicode", parent="é", state=items(base={"é": dict(PARENT)}))
child("child-id-upper", parent="P", state=items(base={"P": dict(PARENT)}))
child("child-id-space", parent="p q", state=items(base={"p q": dict(PARENT)}))
child("child-id-newline", parent="p\n", state=items(base={"p\n": dict(PARENT)}))
child("child-id-empty-parent", parent="", state=items(base={"": dict(PARENT)}))
child("child-id-dot", parent="p.x", state=items(base={"p.x": dict(PARENT)}))
child("order-id-before-collision", parent="p" * 51, state=items(("p" * 51 + "-remediation-1", {}),
                                                                base={"p" * 51: dict(PARENT)}))
child("order-collision-before-config", config={}, state=items(("p-remediation-1", {"phase": "X"})))
child("order-config-before-type", config={}, state=items(base={"p": {"phase": "X"}}))
child("order-type-before-kind", state=items(base={"p": {"work_item_kind": "x"}}))
child("order-kind-validated-after-type", state=items(base={"p": {"work_item_type": "x", "work_item_kind": "y"}}))
child("order-item-get-before-id", parent="p" * 51, state=items(("c", 5), base={"p" * 51: dict(PARENT)}))
# the parent's type and kind
for t in ("process", "product"):
    child("member-type-" + t, state=items(base={"p": dict(PARENT, work_item_type=t)}))
    for how, v in near(t):
        child("near-type-%s-%s" % (t, how), state=items(base={"p": dict(PARENT, work_item_type=v)}))
for k in ("process", "product", "synthetic"):
    child("member-kind-" + k, state=items(base={"p": dict(PARENT, work_item_kind=k)}))
    for how, v in near(k):
        child("near-kind-%s-%s" % (k, how), state=items(base={"p": dict(PARENT, work_item_kind=v)}))
for label, v in WRONG:
    child("wrong-type-" + label, state=items(base={"p": dict(PARENT, work_item_type=v)}))
    child("wrong-kind-" + label, state=items(base={"p": dict(PARENT, work_item_kind=v)}))
child("absent-type", state=items(base={"p": {"work_item_kind": "product"}}))
child("absent-kind", state=items(base={"p": {"work_item_type": "product"}}))
# the configuration
for gv in ("1", "2.1", "2.2"):
    child("member-default-" + gv.replace(".", "-"), config={"default_workflow_version": gv, "supported_versions": [gv]})
child("nonmember-default-unsupported", config={"default_workflow_version": "2.2", "supported_versions": ["2.1"]})
for how, v in near("2.1"):
    child("near-retired-" + how, config={"default_workflow_version": v, "supported_versions": [v]})
child("standin-default-int", config={"default_workflow_version": 2, "supported_versions": [2]})
child("standin-default-true", config={"default_workflow_version": True, "supported_versions": [1]})
child("absent-default", config={"supported_versions": ["2.2"]})
child("absent-supported", config={"default_workflow_version": "2.2"})
for label, v in WRONG:
    child("wrong-config-" + label, config=v)
    child("wrong-supported-" + label, config={"default_workflow_version": "2.2", "supported_versions": v})
    child("wrong-default-" + label, config={"default_workflow_version": v, "supported_versions": [v]})
child("supported-str-substring", config={"default_workflow_version": "2.2", "supported_versions": "2.2 2.1"})
child("supported-dict-key", config={"default_workflow_version": "2.2", "supported_versions": {"2.2": 1}})
child("default-unhashable-supported", config={"default_workflow_version": ["2.1"], "supported_versions": [["2.1"]]})
# the state
for label, v in WRONG:
    child("wrong-state-" + label, state=v)
    child("wrong-work-items-" + label, state={"work_items": v})
    if v is not None:
        child("wrong-other-item-" + label, state=items(("c", v)))
    child("wrong-parent-" + label, state=items(base={"p": v}))
child("absent-parent", state=items(base={"q": dict(PARENT)}))
child("absent-work-items", state={"schema_version": 1})
child("key-order-state", state={"work_items": {"p": dict(PARENT)}, "schema_version": 1, "z": 1})
child("active-item-untouched", state=dict(items(), active_work_item_id="other"))
child("falsy-paths-unicode", plan_path="é/\U0001f600.md", registry_path="", base_commit="", now="é")
child("revision-not-read", state=items(base={"p": dict(PARENT, state_revision=9)}))
child("deep-allowed", state=items(("c", {"deep": nested(120)})))
child("deep-200", state=items(("c", {"deep": nested(200)})), defect="DIV-NESTING")
child("deep-deepcopy-600", state=items(("c", {"deep": nested(600)})), defect="DIV-NESTING")
child("deep-600-refused-before-copy", parent="p" * 51, state=items(("c", {"deep": nested(600)}),
                                                                   base={"p" * 51: dict(PARENT)}))

# ====================================================================== mark_pr_key_applied
M = "mark_pr_key_applied"
KEY = "changes_requested:R1"


def gev(applied=None, **over):
    e = {"functional": {}, "pr": None, "pr_reported": None,
         "pr_keys": {"reopened_for": [KEY], "applied": [] if applied is None else applied, "ingest_seq": 1}}
    e.update(over)
    return e


def applied(label, item=None, state=None, wid="w", key=KEY, now="2026-12-07T00:00:00Z", **kw):
    if state is None:
        state = st({"phase": "AWAITING_FUNCTIONAL_REVIEW", "state_revision": 4, "gate_evidence": gev()}
                   if item is None else item, wid=wid)
    add(M, label, [state, wid, key, now], **kw)


applied("nonmember-first")
applied("member-already", item={"gate_evidence": gev([KEY]), "state_revision": 4})
applied("member-among-others", item={"gate_evidence": gev(["a", KEY, "b"])})
applied("nonmember-others", item={"gate_evidence": gev(["a", "b"])})
for how, v in near(KEY):
    applied("near-" + how, item={"gate_evidence": gev([v])})
    if isinstance(v, str):
        applied("near-key-" + how, key=v, item={"gate_evidence": gev([KEY])})
applied("standin-int-for-str", key="1", item={"gate_evidence": gev([1])})
applied("standin-true-for-str", key="True", item={"gate_evidence": gev([True])})
applied("standin-nested-list", item={"gate_evidence": gev([[KEY]])})
applied("member-str-substring", item={"gate_evidence": gev("x " + KEY + " y")})
applied("member-str-exact", item={"gate_evidence": gev(KEY)})
applied("nonmember-str", item={"gate_evidence": gev("other")})
applied("member-dict-key", item={"gate_evidence": gev({KEY: 1})})
applied("nonmember-dict", item={"gate_evidence": gev({"x": 1})})
applied("key-empty", key="", item={"gate_evidence": gev(["a"])})
applied("key-empty-str-applied", key="", item={"gate_evidence": gev("abc")})
applied("key-unicode", key="é\U0001f600")
for label, v in [("int", 5), ("none", None), ("true", True), ("zero", 0), ("false", False)]:
    applied("wrong-applied-" + label, item={"gate_evidence": gev(v)})
for label, v in WRONG:
    applied("wrong-pr-keys-" + label, item={"gate_evidence": gev(pr_keys=v)})
    applied("wrong-state-" + label, state=v)
    applied("wrong-work-items-" + label, state={"work_items": v})
    applied("wrong-item-" + label, state=st(v))
    if v is not None:
        applied("wrong-evidence-" + label, item={"gate_evidence": v})
applied("absent-applied", item={"gate_evidence": gev(pr_keys={"reopened_for": []})})
applied("absent-pr-keys", item={"gate_evidence": {"functional": {}, "pr": None}})
applied("absent-evidence", item={"phase": "X"})
for label, v in FALSY:
    applied("falsy-evidence-" + label, item={"gate_evidence": v, "phase": "X"})
applied("absent-item", state=st({}, wid="other"))
applied("absent-work-items", state={"schema_version": 2})
applied("evidence-unknown-keys-dropped", item={"gate_evidence": dict(gev(), extra=1, more={"a": 1})})
applied("evidence-key-order", item={"z": 1, "gate_evidence": dict(reversed(list(gev().items()))), "a": 2})
applied("evidence-list-of-keys", item={"gate_evidence": ["pr_keys"]})
# `GATE_EVIDENCE_KEYS & set(stored)`: each member alone, and near misses of `pr_keys` and `applied`
for k in ("functional", "pr", "pr_reported", "pr_keys"):
    applied("member-evidence-key-only-" + k.replace("_", "-"), item={"gate_evidence": {k: gev()[k]}})
for how, v in near("pr_keys", stand=False):
    applied("near-evidence-key-pr-keys-" + how, item={"gate_evidence": {v: {"applied": [KEY]}}})
for how, v in near("applied", stand=False):
    applied("near-applied-key-" + how, item={"gate_evidence": gev(pr_keys={v: [KEY], "applied": []})})
    applied("near-applied-key-only-" + how, item={"gate_evidence": gev(pr_keys={v: []})})
applied("evidence-str", item={"gate_evidence": "pr_keys"})
applied("evidence-appended-last", item={"phase": "X", "state_revision": 1})
applied("evidence-in-place", item={"gate_evidence": gev(), "phase": "X", "last_transition": "old", "z": 1})
applied("reopened-for-untouched", item={"gate_evidence": gev(pr_keys={"reopened_for": ["a"], "applied": ["b"]})})
for label, rev in REVISIONS:
    applied("revision-" + label, item=with_revision({"gate_evidence": gev()}, rev))
    applied("revision-" + label + "-already", item=with_revision({"gate_evidence": gev([KEY])}, rev))
applied("unicode-id", state=st({"gate_evidence": gev()}, wid="é"), wid="é", now="é")
applied("other-items-untouched", state=st({"gate_evidence": gev()}, extra={"v": {"gate_evidence": gev()}}))
applied("deep-allowed", item={"gate_evidence": gev(), "deep": nested(120)})
applied("deep-evidence-allowed", item={"gate_evidence": gev(functional={"f": nested(120)})})
applied("deep-200", item={"gate_evidence": gev(), "deep": nested(200)}, defect="DIV-NESTING")
applied("deep-deepcopy-600", item={"gate_evidence": gev(), "deep": nested(600)}, defect="DIV-NESTING")
applied("deep-already-600", item={"gate_evidence": gev([KEY]), "deep": nested(600)}, defect="DIV-NESTING")
applied("deep-evidence-deepcopy-600", item={"gate_evidence": gev(functional={"f": nested(600)})}, defect="DIV-NESTING")

# ====================================================================== build_policy_approval_record
B = "build_policy_approval_record"


def record(label, stage="plan", state=None, wid="wi", now="2026-12-07T00:00:00Z", gstatus="@default",
           steps="@default", **kw):
    if state is None:
        state = git_state(stage)
    if gstatus == "@default":
        gstatus = gate_status(stage if stage in ("plan", "implementation") else "plan")
    if steps == "@default":
        steps = setup(state)
    kwargs = {"now": now, "setup": steps}
    if gstatus is not None:
        kwargs["gate_status"] = gstatus
    add(B, label, [".", state, wid, stage], kwargs, repo=True, **kw)


for stage in ("plan", "implementation"):
    record("member-" + stage, stage=stage)
    for how, v in near(stage, stand=False):
        record("near-stage-%s-%s" % (stage, how), stage=v, gstatus=gate_status(stage))
    record("native-status-%s" % stage, stage=stage, gstatus="@native")
    # the recomputed id against the one the evaluation names
    rid = PLAN_ID if stage == "plan" else IMPL_ID
    record("member-content-id-%s" % stage, stage=stage, gstatus=gate_status(stage, rcid=rid))
    record("nonmember-content-id-other-stage-%s" % stage, stage=stage,
           gstatus=gate_status(stage, rcid=IMPL_ID if stage == "plan" else PLAN_ID))
    for how, v in near(rid) + [("short", rid[:12]), ("not-hex", "z" * 64)]:
        record("near-content-id-%s-%s" % (stage, how), stage=stage, gstatus=gate_status(stage, rcid=v))
    for label, v in [("none", None), ("int", 5), ("list", [rid]), ("dict", {rid: 1}), ("true", True)]:
        record("wrong-content-id-%s-%s" % (stage, label), stage=stage, gstatus=gate_status(stage, rcid=v))
    # the gate: unreachable, unbound verdict, same family, unaudited, human
    record("unmet-unreachable-" + stage, stage=stage, gstatus=gate_status(stage, reachable=False, cause="blocked"))
    record("unmet-feedback-revise-" + stage, stage=stage,
           steps=setup(git_state(stage), feedback="Status: REVISE\nReviewed bundle ID: %s\n" % BUNDLE))
    record("unmet-feedback-absent-" + stage, stage=stage, steps=setup(git_state(stage), feedback=None))
    record("unmet-feedback-other-bundle-" + stage, stage=stage,
           steps=setup(git_state(stage), feedback="Status: APPROVE\nReviewed bundle ID: %s\n" % ("2" * 64)))
    key = "plan_review_stages" if stage == "plan" else "implementation_review_stages"
    loc = "LOCAL_MODEL_PLAN_REVIEW" if stage == "plan" else "LOCAL_MODEL_IMPLEMENTATION_REVIEW"
    man = "MANUAL_EXTERNAL_PLAN_REVIEW" if stage == "plan" else "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW"
    same = git_state(stage, **{key: {loc: ledger_entry("openai/a"), man: ledger_entry("openai/b")}})
    record("unmet-same-family-" + stage, stage=stage, state=same, steps=setup(same))
    unaud = git_state(stage, **{key: {loc: ledger_entry("anthropic/a", verdict_sha256=None),
                                      man: ledger_entry("openai/b")}})
    record("unmet-unaudited-" + stage, stage=stage, state=unaud, steps=setup(unaud))
    nol = git_state(stage, **{key: {}})
    record("unmet-no-ledger-" + stage, stage=stage, state=nol, steps=setup(nol))
    record("nonmember-mode-human-policy-" + stage, stage=stage, steps=setup(git_state(stage), policy=policy_text(human=True)))
    record("nonmember-mode-human-gate-" + stage, stage=stage, steps=setup(git_state(stage), policy=policy_text(
        gates_human=["plan_approval" if stage == "plan" else "technical_approval"])))
    record("member-mode-human-other-gate-" + stage, stage=stage, steps=setup(git_state(stage), policy=policy_text(
        gates_human=["technical_approval" if stage == "plan" else "plan_approval"])))
    record("nonmember-require-empty-policy-" + stage, stage=stage,
           steps=setup(git_state(stage), policy=policy_text(plan_require=(), tech_require=())))
    for gv in ("1", "2.1"):
        s = git_state(stage, governing_workflow_version=gv)
        record("member-always-human-%s-%s" % (gv.replace(".", "-"), stage), stage=stage, state=s, steps=setup(s))
    # the bundle id the evaluation answers
    record("bundle-absent-status-" + stage, stage=stage, gstatus=gate_status(stage, bundle="@absent"))
    record("bundle-null-status-" + stage, stage=stage, gstatus=gate_status(stage, bundle=None))
    record("bundle-int-status-" + stage, stage=stage, gstatus=gate_status(stage, bundle=5),
           steps=setup(git_state(stage), feedback="Status: APPROVE\nReviewed bundle ID: 5\n"))
    # the gate-status seam not canned
    record("status-not-canned-" + stage, stage=stage, gstatus={})
    record("now-unicode-" + stage, stage=stage, now="é\U0001f600")
    # the ledger the evidence lists
    full = git_state(stage, **{key: {man: ledger_entry("openai/b", round=7, run_ref="r", extra=[1]),
                                     loc: ledger_entry("anthropic/a", bundle_id=None)}})
    record("ledger-order-" + stage, stage=stage, state=full, steps=setup(full))
legacy = git_state("plan", plan_review_stages={"local_model_plan_review": ledger_entry("anthropic/a"),
                                               "manual_external_plan_review": ledger_entry("openai/b")})
record("ledger-legacy-lowercase-plan", stage="plan", state=legacy, steps=setup(legacy))
# the implementation stage's own reads
for label, over in [("absent-base", {"base_commit": "@absent"}), ("absent-type", {"work_item_type": "@absent"}),
                    ("wrong-base-int", {"base_commit": 5}), ("wrong-base-null", {"base_commit": None}),
                    ("wrong-base-unknown", {"base_commit": "f" * 40}), ("wrong-base-short", {"base_commit": C0[:7]}),
                    ("wrong-type-int", {"work_item_type": 5}), ("wrong-type-null", {"work_item_type": None}),
                    ("near-type-upper", {"work_item_type": "PROCESS"}), ("member-type-product", {"work_item_type": "product"}),
                    ("order-base-before-type", {"base_commit": "@absent", "work_item_type": "@absent"}),
                    ("absent-head", {"reviewed_implementation_head": "@absent"}),
                    ("head-null", {"reviewed_implementation_head": None}),
                    ("head-int", {"reviewed_implementation_head": 5}),
                    ("head-unknown", {"reviewed_implementation_head": "f" * 40})]:
    s = git_state("implementation", **over)
    record("impl-" + label, stage="implementation", state=s, steps=setup(s))
s = git_state("implementation", base_commit="@absent")
record("impl-order-classification-before-base", stage="implementation", state=s,
       steps=setup(s, extra=[{"remove": "docs/ai-workflow/registry/wi-artifacts.json"}]))
record("impl-head-moved-protected", stage="implementation",
       steps=setup(git_state("implementation"), extra=[{"write": "src/a.py", "text": "a2\n"},
                                                        {"git": ["commit", "-q", "-m", "moved", "--", "src/a.py"]}]))
record("impl-artifacts-absent", stage="implementation",
       steps=setup(git_state("implementation"), extra=[{"remove": "docs/ai-workflow/registry/wi-artifacts.json"}]))
record("plan-state-file-absent", stage="plan",
       steps=setup(git_state("plan"), extra=[{"remove": "docs/ai-workflow/WORKFLOW_STATE.json"}]))
s = git_state("plan", base_commit=C0)
record("plan-unclassified-change", stage="plan", state=s, steps=setup(s))
s = git_state("plan", plan_revision=4)
record("plan-revision-mismatch", stage="plan", state=s, steps=setup(s))
# the stage and the state
record("nonmember-stage-acceptance", stage="acceptance")
record("nonmember-stage-empty", stage="")
record("order-item-before-stage", stage="acceptance", wid="nope")
record("order-stage-before-evaluation", stage="acceptance", gstatus={})
for label, v in WRONG:
    record("wrong-state-" + label, state=v, steps=setup(None))
    record("wrong-work-items-" + label, state={"work_items": v}, steps=setup(None))
    record("wrong-item-" + label, state={"schema_version": 1, "work_items": {"wi": v}}, steps=setup(None))
record("absent-item", wid="nope")
record("absent-item-id-invalid", wid="bad id", state={"schema_version": 1, "work_items": {"bad id": git_item("plan")}})
# the pins of the implementation stage
for label, pins in [("member", [{"bundle_id": BUNDLE}]), ("nonmember", [{"bundle_id": "2" * 64}]),
                    ("near-upper", [{"bundle_id": "A" + BUNDLE[1:]}]), ("falsy-empty", [])]:
    s = git_state("implementation", technical_review_block_pins=pins)
    record("pin-" + label, stage="implementation", state=s, steps=setup(s))
record("deep-state-allowed", state=git_state("plan", deep=nested(100)), steps=setup(git_state("plan")))

# ====================================================================== assert_policy_still_satisfied
S = "assert_policy_still_satisfied"


def still(label, stage="plan", state=None, wid="wi", rec="@default", gstatus="@default", steps="@default", **kw):
    if state is None:
        state = git_state(stage if stage in ("plan", "implementation") else "plan")
    if gstatus == "@default":
        gstatus = gate_status(stage if stage in ("plan", "implementation") else "plan")
    if steps == "@default":
        steps = setup(state)
    if rec == "@default":
        rec = {"status": "CURRENT", "policy_evidence": {"policy_digest": DEFAULT_DIGEST}}
    kwargs = {"setup": steps}
    if gstatus is not None:
        kwargs["gate_status"] = gstatus
    add(S, label, [".", state, wid, stage, rec], kwargs, repo=True, **kw)


for stage in ("plan", "implementation"):
    still("member-" + stage, stage=stage)
    still("native-status-" + stage, stage=stage, gstatus="@native")
    for how, v in near(stage, stand=False):
        still("near-stage-%s-%s" % (stage, how), stage=v)
    for how, v in near(DEFAULT_DIGEST) + [("short", DEFAULT_DIGEST[:12]), ("not-hex", "z" * 64)]:
        still("near-digest-%s-%s" % (stage, how), stage=stage,
              rec={"policy_evidence": {"policy_digest": v}})
    still("unmet-unreachable-" + stage, stage=stage, gstatus=gate_status(stage, reachable=False, cause="c'x"))
    still("unmet-feedback-absent-" + stage, stage=stage, steps=setup(git_state(stage), feedback=None))
    still("nonmember-mode-human-policy-" + stage, stage=stage, steps=setup(git_state(stage), policy=policy_text(human=True)))
    still("nonmember-mode-human-gate-" + stage, stage=stage, steps=setup(git_state(stage), policy=policy_text(
        gates_human=["plan_approval" if stage == "plan" else "technical_approval"])))
    still("policy-file-unadopted-" + stage, stage=stage,
          steps=setup(git_state(stage), policy=policy_text(plan_require=(), tech_require=())))
    still("status-not-canned-" + stage, stage=stage, gstatus={})
    for gv in ("1", "2.1"):
        s = git_state(stage, governing_workflow_version=gv)
        still("member-always-human-%s-%s" % (gv.replace(".", "-"), stage), stage=stage, state=s, steps=setup(s))
still("unmet-and-digest-changed", rec={"policy_evidence": {"policy_digest": "x"}},
      gstatus=gate_status("plan", reachable=False, cause="c"))
still("order-record-read-after-unmet", rec=5, gstatus=gate_status("plan", reachable=False, cause="c"))
still("unmet-many", gstatus=gate_status("plan", reachable=False, cause="c"), steps=setup(git_state("plan"), feedback=None))
still("nonmember-stage-acceptance", stage="acceptance")
still("nonmember-stage-empty", stage="")
still("order-stage-before-evaluation", stage="acceptance", gstatus={})
still("order-stage-before-state", stage="x", state=5, steps=setup(None))
for label, d in [("list-short", [1, "a"]), ("list-13", list(range(13))), ("list-empty", []), ("dict", {"a": 1}),
                 ("empty-dict", {}), ("none", None), ("int", 5), ("zero", 0), ("true", True), ("false", False),
                 ("unicode", "é" * 20), ("empty", "")]:
    still("wrong-digest-" + label, rec={"policy_evidence": {"policy_digest": d}})
for label, v in WRONG:
    still("wrong-record-" + label, rec=v)
    still("wrong-evidence-" + label, rec={"policy_evidence": v})
    still("wrong-state-" + label, state=v, steps=setup(None))
    still("wrong-item-" + label, state={"schema_version": 1, "work_items": {"wi": v}}, steps=setup(None))
still("absent-evidence", rec={"status": "CURRENT"})
still("absent-digest", rec={"policy_evidence": {}})
still("absent-item", wid="nope")
still("record-extra-keys-ignored", rec={"policy_evidence": {"policy_digest": DEFAULT_DIGEST, "x": 1}, "y": [1]})
still("deep-record-600", rec={"policy_evidence": {"policy_digest": DEFAULT_DIGEST}, "deep": nested(600)})


# ====================================================================== value-level cases derived from the cases above
# A case is the copy of one made above with one value changed; `derive` writes it under a label naming that value.
# What each group pins: a falsy value that must stay what it is (`""` is not `None`), a pass-through value that must
# reach the record unchanged (case, padding, a one-element list), a name or a key compared exactly, and the
# repository functions run under an ADOPTED policy (the seven-commit fixture of `fixture_repo_adopted.json`).
ADOPTED_SPEC = json.loads((HERE / "fixture_repo_adopted.json").read_text())
ADOPTION_RECORD = {"adopted_at": "2026-01-02T00:00:00Z",
                   "sha256": "fa35a0f4deb04971dda0f5d4c8c065cea38118d792fa673895e411f3f97c6703", "by": "x"}
D = DEFAULT_DIGEST


def derive(fn, label, base_label, edit, repo=None):
    case = copy.deepcopy(CASES["ps5p-" + SLUG[fn] + "-" + base_label])
    assert "defect" not in case, base_label
    edit(case)
    cid = add(fn, label, case["args"], case["kwargs"])
    if repo is not None:
        CASES[cid]["repo"] = copy.deepcopy(repo)
    elif "repo" in case:
        CASES[cid]["repo"] = case["repo"]
    return cid


def arg(i, v):
    def edit(c):
        c["args"][i] = v
    return edit


# --- _policy_ledger_inputs: a falsy VALUE of an entry key stays what it is
for label, v in [("empty-str", ""), ("false", False), ("zero", 0), ("empty-dict", {}), ("empty-list", [])]:
    derive(L, "falsy-values-" + label, "member-full", arg(0, {k: v for k in FULL}))

# --- build_policy_evidence
def evaluation(edit_fn):
    def edit(c):
        c["kwargs"]["now"] = "2026-12-07T00:00:00Z"
        edit_fn(c["args"][2])
    return edit


def ledger_names(e):
    led = e["evidence"]["ledger"]["local"]
    e["evidence"]["ledger"] = {"Local": led, " manual ": None, "LOCAL": None, "local\n": led}


def passthrough_spaces(e):
    e["policy_digest"] = " " + D.upper() + "\n"
    e["source"] = " Default "
    e["digests"] = {"file": " AA ", "adopted": " BB\n", "floor": "\tCC"}
    e["evidence"]["review_content_id"] = " A8A1 "
    e["evidence"]["gate_status_digest"] = "DDDD\n"


def passthrough(v):
    def edit(e):
        e["policy_digest"] = v
        e["source"] = v
        e["digests"] = {"file": v, "adopted": v, "floor": v}
        e["evidence"]["review_content_id"] = v
        e["evidence"]["gate_status_digest"] = v
    return edit


def met_stand_in(e):
    e["requirements"] = [{"id": "x", "met": 1, "detail": "d"}, {"id": "y", "met": 0, "detail": ""},
                         {"id": "z", "met": None, "detail": None}, {"id": "", "met": "", "detail": 0}]


derive(E, "near-ledger-names", "now-empty", evaluation(ledger_names))
derive(E, "near-now-spaces", "now-empty", lambda c: c["kwargs"].update(now=" 2026-12-07T00:00:00Z\n"))
derive(E, "near-passthrough-upper-spaces", "now-empty", evaluation(passthrough_spaces))
for label, v in [("empty-str", ""), ("false", False), ("zero", 0), ("empty-list", [])]:
    derive(E, "falsy-passthrough-" + label, "now-empty", evaluation(passthrough(v)))
derive(E, "standin-requirement-met-int", "now-empty", evaluation(met_stand_in))

# --- gate_satisfied_by_trailer: the digest's value as a prefix of 12 characters
def digest(v):
    def edit(c):
        c["args"][0]["policy_evidence"]["policy_digest"] = v
    return edit


for label, v in [("lead-space-full", " " + D), ("short-trail-space", "abc "), ("short-lead-tab", "\tabc"),
                 ("dashes", "bae7-58b4-f4ce-1320"), ("inner-space", "bae7 58b4 f4ce 1320"), ("lead-newline", "\n" + D),
                 ("tail", D[1:]), ("lead-char", "0" + D), ("list-of-one-str", [D])]:
    derive(T, ("near-digest-" if not label.startswith("list") else "wrong-digest-") + label, "member", digest(v))

# --- create_remediation_child_work_item
CHILD_KW = dict(plan_path="docs/p.md", registry_path="docs/r.json", base_commit="0123456789abcdef0123456789abcdef01234567",
                now="2026-12-07T00:00:00Z")


def child_from(label, items=None, parent="p", parent_extra=None, kw=None):
    def edit(c):
        c["kwargs"].update(CHILD_KW)
        wi = {parent: dict(PARENT, work_item_id=parent, **(parent_extra or {}))}
        wi.update(items or {})
        c["args"][0] = {"schema_version": 1, "active_work_item_id": parent, "work_items": wi}
        c["kwargs"]["parent_work_item_id"] = parent
        c["kwargs"].update(kw or {})
    derive(R, label, "member-first", edit)


def other(field, **x):
    return dict(PARENT, parent_work_item_id=field, **x)


child_from("near-parent-id-tail", {"o1": other("b-c"), "o2": other("xab-c"), "o3": other("-c")}, parent="ab-c")
child_from("near-parent-id-underscore", {"o1": other("a_b"), "o2": other("a.b"), "o3": other("a b"), "o4": other("ab")},
           parent="a-b")
child_from("member-gap-collision", {"p-remediation-2": other("p")})
child_from("member-child-keyed-otherwise", {"zzz-9": other("p")})
child_from("member-complete-child-counted", {"p-remediation-1": other("p", phase="MILESTONE_COMPLETE")})
child_from("near-collision-key-upper", {"P-REMEDIATION-1": dict(PARENT), "p-Remediation-1": dict(PARENT)})
child_from("near-collision-key-trail-nl", {"p-remediation-1\n": dict(PARENT), " p-remediation-1": dict(PARENT),
                                           "p-remediation-1 ": dict(PARENT)})
child_from("near-args-spaces", kw=dict(plan_path=" docs/p.md ", registry_path=" docs/r.json\n", base_commit=" 0123ABCDEF ",
                                       now=" 2026-12-07T00:00:00Z\n"))
child_from("falsy-args-empty", kw=dict(plan_path="", registry_path="", base_commit="", now=""))
for k in ("plan_path", "registry_path", "base_commit", "now"):
    child_from("falsy-%s-empty" % k.replace("_", "-"), kw={k: ""})
child_from("member-parent-governing-not-inherited", parent_extra={"governing_workflow_version": "2.1"})
child_from("member-parent-layout-not-inherited", parent_extra={"feedback_layout": "flat"})
child_from("member-parent-mapping-not-inherited",
           parent_extra={"mapping_path": "docs/m.json", "base_commit": "ffff", "plan_revision": 7})

# --- mark_pr_key_applied
def applied_from(label, lst=None, key=None, rev="@absent", now=None):
    def edit(c):
        w = c["args"][0]["work_items"]["w"]
        w.pop("state_revision", None)
        if lst is not None:
            w["gate_evidence"]["pr_keys"]["applied"] = lst
        if rev != "@absent":
            w["state_revision"] = rev
        if key is not None:
            c["args"][2] = key
        if now is not None:
            c["args"][3] = now
    derive(M, label, "revision-zero", edit)


applied_from("near-applied-separators", ["changes_requested/R1", "changes_requested-R1", "changes_requested;R1",
                                         "changes_requested: R1", "changes_requested::R1"])
applied_from("member-applied-duplicates-kept", ["b", "a", "a", "b", "a"], key="c")
applied_from("wrong-revision-empty-str", rev="")
applied_from("wrong-revision-digit-str", rev="3")
applied_from("near-now-spaces", now=" 2026-12-07T00:00:00Z\n")
applied_from("falsy-now-empty", now="")

# --- build_policy_approval_record: the passed-through fields
for stage in ("implementation", "plan"):
    for label, v in [("near-now-spaces-%s", " 2026-12-07T00:00:00Z\n"), ("falsy-now-empty-%s", "")]:
        derive(B, label % stage, "member-" + stage, lambda c, v=v: c["kwargs"].update(now=v))
IMPL_FIELDS = [("falsy-head-empty-str", "reviewed_implementation_head", ""),
               ("falsy-head-false", "reviewed_implementation_head", False),
               ("falsy-head-zero", "reviewed_implementation_head", 0),
               ("near-head-spaces", "reviewed_implementation_head", " " + C2 + " \n"),
               ("near-head-upper", "reviewed_implementation_head", C2.upper()),
               ("near-head-long", "reviewed_implementation_head", C2 + "0"),
               ("wrong-head-list", "reviewed_implementation_head", [C2]),
               ("near-base-trail-nl", "base_commit", C0 + "\n"), ("near-base-lead-space", "base_commit", " " + C0),
               ("near-base-trail-space", "base_commit", C0 + " "), ("near-base-upper", "base_commit", C0.upper()),
               ("near-base-nul", "base_commit", C0 + "\x00"), ("near-base-abbrev", "base_commit", C0[:12]),
               ("falsy-base-empty-str", "base_commit", ""),
               ("near-type-trail-space", "work_item_type", "process "), ("near-type-lead-space", "work_item_type", " process"),
               ("near-type-trail-nl", "work_item_type", "process\n"), ("near-type-nul", "work_item_type", "process\x00"),
               ("near-type-prefix", "work_item_type", "proces"), ("falsy-type-empty-str", "work_item_type", "")]
for label, field, v in IMPL_FIELDS:
    derive(B, "impl-" + label, "member-implementation",
           lambda c, field=field, v=v: c["args"][1]["work_items"]["wi"].__setitem__(field, v))

# --- the repository functions when the effective policy moved while the gate stays automatic, and under an ADOPTED policy
for stage in ("implementation", "plan"):
    pol = [x for x in CASES["ps5p-%s-member-mode-human-other-gate-%s" % (SLUG[B], stage)]["kwargs"]["setup"]
           if "GATE_POLICY" in json.dumps(x)]
    derive(S, "nonmember-digest-other-gate-toggled-" + stage, "member-" + stage,
           lambda c, pol=pol: c["kwargs"].__setitem__("setup", c["kwargs"].get("setup", []) + pol))


def adopt(**over):
    def edit(c):
        c["args"][1]["gate_policy_adoption"] = dict(ADOPTION_RECORD, **over)
    return edit


for stage in ("implementation", "plan"):
    derive(B, "member-adopted-policy-" + stage, "member-" + stage, adopt(), repo=ADOPTED_SPEC)

    def empty_at(c):
        adopt(adopted_at="")(c)
        c["args"][1]["work_items"]["wi"]["gate_policy_adoption"] = dict(ADOPTION_RECORD, adopted_at="item")
    derive(B, "falsy-adopted-at-empty-str-" + stage, "member-" + stage, empty_at, repo=ADOPTED_SPEC)
    derive(S, "nonmember-digest-policy-adopted-" + stage, "member-" + stage, adopt(), repo=ADOPTED_SPEC)

# --- local_review_audit: the run reference and the verdict text
for label, v in [("dotslash", "./.ai-review/w/feedback/REVIEW_FEEDBACK.md"),
                 ("double-slash", ".ai-review//w/feedback/REVIEW_FEEDBACK.md"),
                 ("trail-nul", ".ai-review/w/feedback/REVIEW_FEEDBACK.md\x00"),
                 ("upper", ".AI-REVIEW/W/Feedback/REVIEW_FEEDBACK.MD"), ("trail-crlf", "p.md\r\n"),
                 ("lead-tab", "\tp.md"), ("nbsp", " p.md ")]:
    derive(A, "run-ref-near-path-" + label, "run-ref-path-nul", lambda c, v=v: c["kwargs"].update(feedback_path=v))
for label, v in [("bom", "﻿Status: APPROVE\nReviewer model: anthropic/claude-x\n"),
                 ("decomposed", "Status: APPROVE\nReviewer model: anthropic/claude-é\n"),
                 ("composed", "Status: APPROVE\nReviewer model: anthropic/claude-é\n"),
                 ("no-final-newline", "Status: APPROVE\nReviewer model: anthropic/claude-x"),
                 ("cr-only", "Status: APPROVE\rReviewer model: anthropic/claude-x\r")]:
    derive(A, "near-text-" + label, "run-ref-path-nul",
           lambda c, v=v: c["kwargs"].update(feedback_path="p.md", feedback_text=v))
for label, v in [("lead-space", " w"), ("trail-space", "w "), ("upper", "W"), ("trail-nl", "w\n")]:
    derive(A, "near-id-" + label, "run-ref-path-nul",
           lambda c, v=v: (c["kwargs"].update(feedback_path="p.md"), c["args"].__setitem__(2, v)))


def main():
    out = pathlib.Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("ps5p-*"):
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
