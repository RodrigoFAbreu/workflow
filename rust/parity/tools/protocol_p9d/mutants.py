"""Single-edit Rust mutants of existing code slice P9d's histories reach, value-level included.
Slice P9c's twenty (`protocol_p9c/mutants.py`: `reconcile`'s classifier, the allowed-results check,
the same-phase proof and the checkpoint delta, `next-action`'s identity check, the
`record-external-result` applicability, the 38d trigger compare) are checked against this corpus
too, under the same names. P9d adds:
- the requirement checks behind the satisfy writers' gates (`review_gate_requirements` and
  `evaluate_gate` for rows 14a/14b and 28a/28b; `evaluate_acceptance` and `acceptance_pr` for
  38f/38h/38i);
- the 38d trigger's fact signature (`fact_signature`: the review decision, the reviewed head,
  the checks state, the failing checks and the review id), and the actionable-key read
  (`actionable_pr_keys`, the reader of what `mark_pr_key_applied` writes);
- `mark_pr_key_applied` itself, with an unreachability probe (`mk-probe-panics`, a panic at its
  entry): no protocol operation calls it, the histories run that writer in Python;
- the remedy routes of rows 14b and 16 (`plan_gate_unmet_remedy`, `row_16`).
`EQUIVALENT` holds the mutants no input can kill (slice P9c's). `PROBES` and `KILLED_ELSEWHERE`
survive slice P9d's protocol-op cases by construction: no protocol operation reaches their sites.
The rest of the corpus reaches them through the shim's function-level ops, and
`run_mutants.py corpus` checks that it kills each of them there (docs/protocol/p9d.md, slice P9d,
"Mutants")."""
import importlib.util
import pathlib

_spec = importlib.util.spec_from_file_location(
    "p9c_mutants", pathlib.Path(__file__).resolve().parent.parent / "protocol_p9c" / "mutants.py")
_p9c = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_p9c)
Mutant, mutate = _p9c.Mutant, _p9c.mutate

GEV = "crates/workflow-core/src/gate_policy_evidence.rs"
GEG = "crates/workflow-core/src/gate_policy_evidence_git.rs"
P5C = "crates/workflow-core/src/protocol_rows_p5c.rs"
PR = "crates/workflow-core/src/pure_state/policy_records.rs"

P9D = [
    # -- the review gates' requirements (rows 14a/14b, 28a/28b) --------------------------------
    Mutant("gr-reachable-always", GEV, "review_gate_requirements",
           'let reachable = py_truthy(py_subscript(status, "reachable")?);', "let reachable = true;", ()),
    Mutant("gr-verdict-case", GEV, "review_gate_requirements", 'let bound = if is_str(&verdict, "APPROVE") {',
           'let bound = if is_str(&verdict, "Approve") {', ()),
    Mutant("gr-bound-bundle-ignored", GEV, "review_gate_requirements",
           '!bundle_id.is_null() && py_eq(&get_or_null(fields, "reviewed_bundle_id")?, bundle_id)',
           "!bundle_id.is_null()", ()),
    Mutant("gr-audit-inverted", GEV, "review_gate_requirements",
           '|| !py_truthy(&get_or_null(entry, "verdict_sha256")?)', '|| py_truthy(&get_or_null(entry, "verdict_sha256")?)',
           ()),
    Mutant("gr-distinct-name-case", GEV, "review_gate_requirements", 'if is_str(&name, "distinct_reviewer_models") {',
           'if is_str(&name, "Distinct_reviewer_models") {', ()),
    Mutant("gr-satisfiable-any", GEG, "evaluate_gate",
           'let satisfiable = requirements.iter().all(|r| py_truthy(&r["met"]));',
           'let satisfiable = requirements.iter().any(|r| py_truthy(&r["met"]));', ()),
    Mutant("gr-human-mode-case", GEG, "evaluate_gate", 'if mode == "human" {', 'if mode == "Human" {', ()),
    # -- the acceptance gate's requirements (38f/38h/38i) -------------------------------------
    Mutant("ac-met-any", GEG, "evaluate_acceptance", 'let met = requirements.iter().all(|r| r["met"] == Value::Bool(true));',
           'let met = requirements.iter().any(|r| r["met"] == Value::Bool(true));', ()),
    Mutant("ac-approval-current-always", GEG, "evaluate_acceptance", '"technical_approval_current",\n        approval_current,',
           '"technical_approval_current",\n        true,', ()),
    Mutant("ac-non-pr-functional-dropped", GEG, "evaluate_acceptance", '                        | "functional_flows_passed"\n', "\n",
           ()),
    Mutant("ap-pending-order-swapped", GEG, "acceptance_pr",
           'py_subscript(reported, "ingest_seq")?,\n                py_subscript(fact, "ingest_seq")?,',
           'py_subscript(fact, "ingest_seq")?,\n                py_subscript(reported, "ingest_seq")?,', ()),
    Mutant("ap-state-none-case", GEG, "acceptance_pr", 'if py_eq(state, &s("none")) {', 'if py_eq(state, &s("None")) {', ()),
    Mutant("ap-ci-success-case", GEG, "acceptance_pr", 'py_eq(checks, &s("success")),', 'py_eq(checks, &s("Success")),', ()),
    Mutant("ap-objection-changes-case", GEG, "acceptance_pr", '&s("CHANGES_REQUESTED"),\n    ) || py_eq(',
           '&s("changes_requested"),\n    ) || py_eq(', ()),
    Mutant("ap-current-equal-case", GEG, "acceptance_pr", 'let current = is_open && pos == Some("equal") && descends;',
           'let current = is_open && pos == Some("Equal") && descends;', ()),
    Mutant("ap-obtainable-pending-case", GEG, "acceptance_pr", '            &s("pending"),\n        );',
           '            &s("Pending"),\n        );', ()),
    # -- the 38d trigger's signature, field by field, and the actionable keys -----------------
    Mutant("fs-decision-dropped", GEV, "fact_signature", "        decision,\n        reviewed,", "        reviewed,", ()),
    Mutant("fs-reviewed-dropped", GEV, "fact_signature", "        reviewed,\n        checks_state,", "        checks_state,",
           ()),
    Mutant("fs-checks-dropped", GEV, "fact_signature", "        checks_state,\n", "", ()),
    Mutant("fs-failing-dropped", GEV, "fact_signature", "        Value::Array(failing),\n        review_id,",
           "        review_id,", ()),
    Mutant("fs-review-id-dropped", GEV, "fact_signature", "        Value::Array(failing),\n        review_id,",
           "        Value::Array(failing),", ()),
    Mutant("ak-applied-ignored", GEG, "actionable_pr_keys", "if !py_in(&key, applied)? && ev::pr_key_actionable(",
           "if ev::pr_key_actionable(", ()),
    Mutant("ak-open-case", GEG, "actionable_pr_keys", 'get(fact, "state")?.as_str() != Some("open")',
           'get(fact, "state")?.as_str() != Some("OPEN")', ()),
    # -- unreachability probes: a panic where no protocol operation goes --------------------------
    Mutant("gr-probe-unreachable-panics", GEV, "review_gate_requirements",
           'let reachable = py_truthy(py_subscript(status, "reachable")?);',
           'let reachable = py_truthy(py_subscript(status, "reachable")?);\n'
           '    if !reachable {\n        panic!("p9d probe: an unreachable gate evaluated");\n    }', ()),
    Mutant("gr-probe-human-branch-panics", GEG, "evaluate_gate", '    if mode == "human" {\n',
           '    if mode == "human" {\n        panic!("p9d probe: evaluate_gate\'s human branch reached");\n', ()),
    # -- mark_pr_key_applied: an unreachability probe and two value-level edits ----------------
    Mutant("mk-probe-panics", PR, "mark_pr_key_applied",
           '    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;\n    let mut evidence',
           '    panic!("p9d probe: mark_pr_key_applied reached");\n    #[allow(unreachable_code)]\n'
           '    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;\n    let mut evidence', ()),
    Mutant("mk-applied-check-inverted", PR, "mark_pr_key_applied", "    if py_in(&key, applied)? {",
           "    if !py_in(&key, applied)? {", ()),
    Mutant("mk-append-dropped", PR, "mark_pr_key_applied", "    append(applied, key)?;\n", "    let _ = (applied, key);\n", ()),
    # -- the remedy routes of rows 14b and 16 ---------------------------------------------------
    Mutant("rm-at-ingest-inverted", P5C, "plan_gate_unmet_remedy", "    if !at_ingest {", "    if at_ingest {", ()),
    Mutant("rm-16-withdraw-dropped", P5C, "row_16", "    m.alternatives = vec![withdraw_alt()];",
           "    m.alternatives = vec![];", ()),
    Mutant("rm-16-cause-dropped", P5C, "row_16", "        py_str_value(&cause),\n", '        "",\n', ()),
]

MUTANTS = list(_p9c.MUTANTS) + P9D

#: No input can kill these (slice P9c's argument).
EQUIVALENT = set(_p9c.EQUIVALENT)
#: A panic where no protocol operation goes: they survive every protocol case of the corpus
#: (`protocol-*`, `p5b2-*`, `p5d-*`) and are killed by the function-level cases that reach the site.
PROBES = {"mk-probe-panics", "gr-probe-unreachable-panics", "gr-probe-human-branch-panics"}
#: Value-level edits at the probes' sites: slice P9d's protocol-op cases cannot kill them, the
#: corpus kills them at function level (the case families it is expected to kill them in).
KILLED_ELSEWHERE = {
    "mk-applied-check-inverted": ("ps5p-mark-pr-key-applied-",),
    "mk-append-dropped": ("ps5p-mark-pr-key-applied-",),
    "gr-reachable-always": ("git5f-native-eg-", "gp-review-gate-", "gp3-eg-"),
    "gr-human-mode-case": ("gp3-eg-human-",),
}
ACCEPTED: set = set()
