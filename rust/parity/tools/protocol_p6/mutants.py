"""Single-site mutations of P6 Rust, kept separate from production code.

An entry is (name, old, new) for `protocol_reconcile.rs`, or (name, old, new, file) for another
source file of the crate.
"""

MUTANTS = [
    ("read-no-envelope", '== Some("next-action") {', '== Some("never") {'),
    ("read-envelope-no-result", 'if let Some(result) = decision.get_mut("result") {',
     'if let Some(result) = decision.as_object_mut().map(|map| map.entry("result").or_insert(Value::Null)) {'),
    ("read-non-object", "if !decision.is_object() {", "if false {"),
    ("val-envelope-operation-trim", 'decision.get("operation").and_then(Value::as_str)',
     'decision.get("operation").and_then(Value::as_str).map(str::trim)'),
    ("val-disposition-fold", 'if !matches!(disposition.as_str(), Some("automatic" | "validation")) {',
     'if !matches!(disposition.as_str().map(str::to_ascii_lowercase).as_deref(), Some("automatic" | "validation")) {'),
    ("val-action-id-trim", '    let id = action.get("id").unwrap_or(&Value::Null);',
     '    let folded = action.get("id").and_then(Value::as_str).map(str::trim).map(Value::from);\n'
     '    let id = folded.as_ref().or_else(|| action.get("id")).unwrap_or(&Value::Null);'),
    ("start-accept-unsorted", ".all(|pair| pair[0].as_str() < pair[1].as_str())", ".all(|_| true)"),
    ("start-accept-duplicate", "pair[0].as_str() < pair[1].as_str()", "pair[0].as_str() <= pair[1].as_str()"),
    ("val-start-row-int", 'row_id.as_str() != Some("1")', 'py_str_value(row_id) != "1"'),
    ("val-identity-case", '!is_hex(get(decision_basis, "state_identity")?, &Value::from(64))',
     '!is_hex(&Value::from(py_str_value(get(decision_basis, "state_identity")?).to_ascii_lowercase()), &Value::from(64))'),
    ("val-identity-newline", '!is_hex(get(decision_basis, "state_identity")?, &Value::from(64))',
     '!is_hex(&Value::from(py_str_value(get(decision_basis, "state_identity")?).trim_end_matches(\'\\n\')), &Value::from(64))'),
    ("val-basis-phase-fold", "let phase = get(decision_basis, \"phase\")?;",
     'let raw_phase = get(decision_basis, "phase")?;\n'
     '    let folded = raw_phase.as_str().map(str::to_ascii_uppercase).map(Value::from);\n'
     '    let phase = folded.as_ref().unwrap_or(raw_phase);'),
    ("val-snapshot-phase-trim", '!py_eq(get(snapshot, "phase")?, phase)',
     'get(snapshot, "phase")?.as_str().map(str::trim) != phase.as_str()'),
    ("val-version-trim", "AUTOMATIC_EMISSIONS.contains(&(action_id, phase_text, v))",
     "AUTOMATIC_EMISSIONS.contains(&(action_id, phase_text, v.trim()))"),
    ("val-version-unhashed", "if py_key(version, Hashing::SetElement).is_err() {", "if false {"),
    ("row-ignore-disposition", "&& Some(row.disposition) == disposition.as_str()", ""),
    ("row-ignore-pair", "&& row_covers(row, phase, version)?", ""),
    ("row-ignore-id", "if !row_id.is_null() {", "if false {"),
    ("val-render-strict-equality", "if !py_eq(action, &render_action(id, work_item, &extras)?) {",
     "if action != &render_action(id, work_item, &extras)? {"),
    ("val-render-ignore-worker", "if !py_eq(action, &render_action(id, work_item, &extras)?) {",
     'let mut edited = action.clone();\n    let rendered = render_action(id, work_item, &extras)?;\n'
     '    edited["worker"] = rendered["worker"].clone();\n    if !py_eq(&edited, &rendered) {'),
    ("plan-proof-no-version", 'get(work_item, "governing_workflow_version")?.as_str() == Some("1")',
     "true"),
    ("plan-proof-strict-int", "(after.is_number() || after.is_boolean())", "after.is_number()"),
    ("checkpoint-proof-any", 'py_in(get(work_item, "last_completed_checkpoint_id")?, completed)?',
     "true"),
    ("implementation-proof-no-default-before", 'let before = or(get(snapshot, "implementation_revision")?, &zero);',
     'let before = get(snapshot, "implementation_revision")?;'),
    ("val-work-item-trim", "work_item_id.as_str() != Some(decided)",
     "work_item_id.as_str().map(str::trim) != Some(decided)"),
    ("start-accept-inactive", "[new_id] if active.as_str() == Some(new_id)", "[new_id]"),
    ("start-omit-next", "let next = decide(env, repo_root, &state, &Value::Null, &Value::Null)?;",
     "let next = Value::Null;"),
    ("checkpoint-delta-count-old", "&& get(before, id)?.as_str() != Some(status)", ""),
    ("checkpoint-delta-unsorted", "    ids.sort_unstable();", ""),
    ("checkpoint-prove-all", "repo_root, &base, &completed)", "repo_root, &base, &Value::Null)"),
    ("checkpoint-skip-proof", "if py_truthy(&completed) {", "if false {"),
    ("bundle-skip-rejection", "if member(target_phase, k::REVIEW_PHASES)? {", "if false {"),
    ("publication-skip-bound-check", "if status != c::PLAN_REVIEW_STATUS_BOUND {", "if false {"),
    ("edge-bypass", "if !edge_is_legal(id, source_phase, target_phase, version)? {", "if false {"),
    ("recorded-stage-on-same-phase", "let recorded_stage = if phase_changed {", "let recorded_stage = if true {"),
    ("gate-only-human", 'Some("human_gate" | "external_gate")', 'Some("human_gate")'),
    ("gate-after-progress",
     'let class = if matches!(disposition.as_str(), Some("human_gate" | "external_gate")) {\n'
     '        "gate_reached"\n    } else if made_progress()? {\n        "progress"',
     'let class = if made_progress()? {\n        "progress"\n'
     '    } else if matches!(disposition.as_str(), Some("human_gate" | "external_gate")) {\n        "gate_reached"'),
    ("classifier-ignores-invalid", "if !invalid_reasons.is_empty() {", "if false {"),
    ("classifier-ignore-allowed", "if !allowed.contains(&class) {", "if false {"),
    ("next-skipped-after-invalid", "let next = decide(env, repo_root, &state, &item_value, &Value::Null)?;",
     'let next = if invalid_reasons.is_empty() { decide(env, repo_root, &state, &item_value, &Value::Null)? } '
     'else { json!({"disposition": "blocked"}) };'),
    # An exception that is not a refusal propagates. Each of these filters has an input that
    # tells the mutant apart: a state file whose shape validate_state cannot walk, a committed
    # state the candidate tie-break cannot read, and a marker that is not UTF-8 at a pair where
    # the next decision is row 4 and does not read the marker again.
    ("state-filter-off", "if !is_workflow_error(&e) {", "if false {"),
    ("checkpoint-filter-off", "if !is_check_refusal(&e) {", "if false {"),
    ("bundle-filter-off", 'if !e.is_a("BundleRejectedError") {', "if false {"),
    ("cli-drop-work-item", 'op_reconcile(env, repo_root, path, &text("work_item"))',
     "op_reconcile(env, repo_root, path, &Value::Null)", "protocol_cli.rs"),
    ("wiring-no-phase-change", "Ok(phase_changed\n                || same_phase_proof(", "Ok(same_phase_proof("),
    ("wiring-no-proof", "|| same_phase_proof(&json!(edges.proof), decision, work_item, &completed)?)", "|| false)"),
    # The classifier is given the decision's own disposition: a gate row after an automatic or
    # validation decision (rows 11, 14, 15, 25, 28 and 29) is then progress or no_progress.
    ("wiring-disposition-of-decision", 'py_subscript(&next, "disposition")?,', 'py_subscript(decision, "disposition")?,'),
    # The same-phase proof is given the newly started checkpoints: row 23 with C1 newly COMPLETE and
    # proven, C2 newly IN_PROGRESS, is no_progress for last C1 and progress for last C2.
    ("wiring-proof-started", "decision, work_item, &completed)?", "decision, work_item, &started)?"),
]

# Mutants no landed row can tell apart yet. `run_mutants.py --pending` runs them; each moves to
# MUTANTS with the case that kills it once its row slice lands (docs/protocol/p6.md, slice P6, "To do
# after P5f"). None is pending now.
PENDING_MUTANTS = []

# Mutants argued equivalent at reconcile's output: no input tells them apart.
EQUIVALENT = {
    "publication-filter-off": (
        "Err(e) if is_workflow_error(&e) =>", "Err(e) if true =>",
        "row 5 calls plan_review_publication_status with the same arguments before row 6 and "
        "re-raises any exception that is not a Workflow exception, so an exception the filter "
        "would let through never reaches it"),
    "wiring-allowed-all": (
        "        edges.allowed_results,\n        &mut invalid_reasons,",
        '        &["progress", "no_progress", "gate_reached"],\n        &mut invalid_reasons,',
        "only implementation.checkpoint (progress, no_progress) and functional.prepare (gate_reached, "
        "no_progress) restrict their allowed_results. No row at IMPLEMENTING or "
        "SELF_REVIEWING_IMPLEMENTATION, the targets of implementation.checkpoint's edges, is a gate, "
        "and functional.prepare's one edge stays at AWAITING_FUNCTIONAL_REVIEW with no proof, so "
        "progress needs a phase change. Either class outside the set needs an illegal edge, whose "
        "invalid reason comes first and skips the allowed-results check"),
}
