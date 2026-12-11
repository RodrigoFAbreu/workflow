"""Single-site mutations of the Rust paths the P9a cases exercise, kept out of production code.

An entry is (name, old, new) for `protocol_reconcile.rs`, or (name, old, new, file) for another
source file of the crate (relative to `src/`). The `val-*` mutants are value-level: a version, a
comparison or a set member off by one value. Slice P6's own mutants of the same code are
`protocol_p6/mutants.py`; those listed here are the ones a P9a scenario decides (P6's
`checkpoint-proof-any`, say, needs a proven completion of another checkpoint than the last
completed one, which P6's `checkpoint-row-23-*` cases build and no P9a writer state does).
"""

CAT = "protocol_catalogue.rs"
ROWS = "protocol_rows_p5f.rs"
VERSIONS = '&["1", "2.1", "2.2"]'

MUTANTS = [
    # the classifier's wiring inside reconcile
    ("edge-bypass", "if !edge_is_legal(id, source_phase, target_phase, version)? {", "if false {"),
    ("gate-only-human", 'Some("human_gate" | "external_gate")', 'Some("human_gate")'),
    ("gate-only-external", 'Some("human_gate" | "external_gate")', 'Some("external_gate")'),
    ("gate-after-progress",
     'let class = if matches!(disposition.as_str(), Some("human_gate" | "external_gate")) {\n'
     '        "gate_reached"\n    } else if made_progress()? {\n        "progress"',
     'let class = if made_progress()? {\n        "progress"\n'
     '    } else if matches!(disposition.as_str(), Some("human_gate" | "external_gate")) {\n        "gate_reached"'),
    ("classifier-ignores-invalid", "if !invalid_reasons.is_empty() {", "if false {"),
    ("wiring-no-phase-change", "Ok(phase_changed\n                || same_phase_proof(", "Ok(same_phase_proof("),
    ("wiring-disposition-of-decision", 'py_subscript(&next, "disposition")?,', 'py_subscript(decision, "disposition")?,'),
    ("checkpoint-skip-proof", "if py_truthy(&completed) {", "if false {"),
    ("next-of-source-item", "let next = decide(env, repo_root, &state, &item_value, &Value::Null)?;",
     "let next = decide(env, repo_root, &state, &Value::Null, &Value::Null)?;"),
    # the same-phase proofs, value-level
    ("val-plan-proof-equal-advances", "&& py_gt(after, before)?,", "&& (py_gt(after, before)? || py_eq(after, before)),"),
    ("val-plan-proof-version-2-1", 'get(work_item, "governing_workflow_version")?.as_str() == Some("1")',
     'get(work_item, "governing_workflow_version")?.as_str() == Some("2.1")'),
    ("val-implementation-proof-equal-advances", "            py_gt(after, before)\n",
     "            Ok(py_gt(after, before)? || py_eq(after, before))\n"),
    # the reviewer's (cross-review of #394): the implementation proof's default of a falsy
    # snapshot revision taken as 1; and, of the plan proof, a bool before no longer an int
    ("rc-impl-proof-default-1", "            let zero = Value::from(0);\n            let before",
     "            let zero = Value::from(1);\n            let before"),
    ("val-plan-proof-before-bool-rejected", "&& (before.is_number() || before.is_boolean())",
     "&& before.is_number()"),
    # the reviewer's: acceptance.satisfy given an edge to FIXING_FUNCTIONAL_FINDINGS, and
    # implementation.apply_review's entry edge given "2.2"
    ("e-acceptance-to-fixing",
     'Edge { from: Some("AWAITING_FUNCTIONAL_REVIEW"), to: Some("MILESTONE_COMPLETE"), versions: ' + VERSIONS + ' },\n'
     '            Edge { from: Some("AWAITING_FUNCTIONAL_REVIEW"), to: Some("AWAITING_FUNCTIONAL_REVIEW"), versions: '
     + VERSIONS + ' },\n        ],\n        proof: None,\n        allowed_results: &["progress", "gate_reached", "no_progress"],\n    },\n'
     '    EdgeSet {\n        action_id: "pr.apply_review",',
     'Edge { from: Some("AWAITING_FUNCTIONAL_REVIEW"), to: Some("MILESTONE_COMPLETE"), versions: ' + VERSIONS + ' },\n'
     '            Edge { from: Some("AWAITING_FUNCTIONAL_REVIEW"), to: Some("FIXING_FUNCTIONAL_FINDINGS"), versions: '
     + VERSIONS + ' },\n'
     '            Edge { from: Some("AWAITING_FUNCTIONAL_REVIEW"), to: Some("AWAITING_FUNCTIONAL_REVIEW"), versions: '
     + VERSIONS + ' },\n        ],\n        proof: None,\n        allowed_results: &["progress", "gate_reached", "no_progress"],\n    },\n'
     '    EdgeSet {\n        action_id: "pr.apply_review",', CAT),
    ("e-impl-apply-21-entry-v22",
     'Edge { from: Some("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"), to: Some("APPLYING_REVIEW_FEEDBACK"), versions: &["1", "2.1"] },',
     'Edge { from: Some("AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW"), to: Some("APPLYING_REVIEW_FEEDBACK"), versions: &["1", "2.1", "2.2"] },',
     CAT),
    # the edge table of the actions P9a reconciles, value-level
    ("val-edge-acceptance-complete-dropped",
     'Edge { from: Some("AWAITING_FUNCTIONAL_REVIEW"), to: Some("MILESTONE_COMPLETE"), versions: ' + VERSIONS + ' },\n'
     '            Edge { from: Some("AWAITING_FUNCTIONAL_REVIEW"), to: Some("AWAITING_FUNCTIONAL_REVIEW"), versions: '
     + VERSIONS + ' },\n        ],\n        proof: None,\n        allowed_results: &["progress", "gate_reached", "no_progress"],\n    },\n'
     '    EdgeSet {\n        action_id: "pr.apply_review",',
     'Edge { from: Some("AWAITING_FUNCTIONAL_REVIEW"), to: Some("AWAITING_FUNCTIONAL_REVIEW"), versions: '
     + VERSIONS + ' },\n        ],\n        proof: None,\n        allowed_results: &["progress", "gate_reached", "no_progress"],\n    },\n'
     '    EdgeSet {\n        action_id: "pr.apply_review",', CAT),
    ("val-edge-reopen-dropped",
     '            Edge { from: Some("MILESTONE_COMPLETE"), to: Some("AWAITING_FUNCTIONAL_REVIEW"), versions: ' + VERSIONS + ' },\n',
     "", CAT),
    ("val-edge-complete-unchanged-version-1-dropped",
     'Edge { from: Some("MILESTONE_COMPLETE"), to: Some("MILESTONE_COMPLETE"), versions: ' + VERSIONS + ' },',
     'Edge { from: Some("MILESTONE_COMPLETE"), to: Some("MILESTONE_COMPLETE"), versions: &["2.1", "2.2"] },', CAT),
    ("val-edge-functional-prepare-version-spaced",
     '        action_id: "functional.prepare",\n        edges: &[\n'
     '            Edge { from: Some("AWAITING_FUNCTIONAL_REVIEW"), to: Some("AWAITING_FUNCTIONAL_REVIEW"), versions: '
     + VERSIONS + ' },',
     '        action_id: "functional.prepare",\n        edges: &[\n'
     '            Edge { from: Some("AWAITING_FUNCTIONAL_REVIEW"), to: Some("AWAITING_FUNCTIONAL_REVIEW"), versions: '
     '&["1 ", "2.1", "2.2"] },', CAT),
    ("val-edge-functional-prepare-to-complete",
     '        action_id: "functional.prepare",\n        edges: &[\n',
     '        action_id: "functional.prepare",\n        edges: &[\n'
     '            Edge { from: Some("AWAITING_FUNCTIONAL_REVIEW"), to: Some("MILESTONE_COMPLETE"), versions: '
     + VERSIONS + ' },\n', CAT),
    ("val-allowed-functional-prepare-no-gate",
     '        proof: None,\n        allowed_results: &["gate_reached", "no_progress"],\n    },\n    EdgeSet {\n'
     '        action_id: "functional.apply_findings",',
     '        proof: None,\n        allowed_results: &["no_progress"],\n    },\n    EdgeSet {\n'
     '        action_id: "functional.apply_findings",', CAT),
    # the action's allowed results are rendered into the decision too (`action.allowed_results`),
    # so a table edit is told apart by the decision itself
    ("val-allowed-functional-prepare-progress",
     '        proof: None,\n        allowed_results: &["gate_reached", "no_progress"],\n    },\n    EdgeSet {\n'
     '        action_id: "functional.apply_findings",',
     '        proof: None,\n        allowed_results: &["progress", "gate_reached", "no_progress"],\n    },\n'
     '    EdgeSet {\n        action_id: "functional.apply_findings",', CAT),
    # the rows the after states reach (slice P5f)
    ("row-38d-needs-both-facts", 'if evidence["pr"].is_null() && evidence["pr_reported"].is_null() {',
     'if evidence["pr"].is_null() || evidence["pr_reported"].is_null() {', ROWS),
]

# Mutants argued equivalent at reconcile's output for the P9a scenarios.
EQUIVALENT = {
    # slice P6's, on the classifier's argument (not the rendered table)
    "wiring-allowed-all": (
        "        edges.allowed_results,\n        &mut invalid_reasons,",
        '        &["progress", "no_progress", "gate_reached"],\n        &mut invalid_reasons,',
        "functional.prepare's one edge stays at AWAITING_FUNCTIONAL_REVIEW and its proof is None, so "
        "progress needs a phase change, which is an illegal edge; the illegal edge's invalid reason "
        "comes first and the allowed-results check is not reached. implementation.checkpoint's edges "
        "end at IMPLEMENTING and SELF_REVIEWING_IMPLEMENTATION, where no row is a gate. Every other "
        "action allows all three classes"),
}
