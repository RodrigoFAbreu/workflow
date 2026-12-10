"""(name, file, old, new) mutants of the slice P5c Rust source (`protocol_rows_p5c.rs`).

Structural: each row's condition, code, text, remedy, alternatives and `satisfied_by`; the accessors
(`fb`'s absent-file, other-item and read-error branches, `content_current`, the manual-verdict test's
role, status, ledger and order, the generation check's mode, the plan gate row's mode, reachability,
satisfiable and policy object, the unmet text and remedy); the calls each row reaches (a second
`fb()` or `effective()` read from the memo, so `reached` loses an entry); the row table.
Value-level (`val-*`): the verdict's status, role, work item and content id compared the way a
careless port would (case-folded, by prefix, by extension).
Eight came from the cross-review, each killed by one or two cases: the work item named by a
prefix or an extension of the id (`val-work-item-*`), `ENOTDIR` taken for no file
(`fb-enotdir-absent`), the flat layout's file read for a scoped item (`fb-flat-fallback`), the
manual stage looked up in the ledger as stored (`manual-recorded-raw-key`), the ledger read at the
local phase (`row-11a-ledger-read-at-local`), one ingest requirement not counted
(`remedy-at-ingest-first-only`), the lowering dropped from a decision that is not satisfiable
(`policy-lowering-satisfiable-only`). Two came from the second cross-review: the gate `gate_mode`
asks about replaced by another (`gate-mode-acceptance`, `gate-mode-technical`), killed by the
policy file that sets only the technical and acceptance gates human (`other-gates-human-plan-absent`).

`B` is the boundary class (killed by the Rust tests, not the parity cases): none is needed for
this slice, whose rows end every chain they start at an unconditional row (12, 14 or 16)."""
R = "rust/crates/workflow-core/src/protocol_rows_p5c.rs"
M = [
    # -- row 10
    ("row-10-any-status", R, "    if !in_tuple(&status, k::_PUBLICATION_BLOCKING_STATUSES) {", "    if false {"),
    ("row-10-code-not-lowered", R, "Match::new(&py_lower(&status_text), text, remedy)", "Match::new(&status_text, text, remedy)"),
    ("row-10-detail-ignored", R, "    let text = if py_truthy(&detail) {", "    let text = if false {"),
    ("row-10-no-withdraw", R, "Match::new(&py_lower(&status_text), text, remedy).with_alternatives(vec![withdraw_alt()]),",
     "Match::new(&py_lower(&status_text), text, remedy),"),
    ("row-10-remedy-dropped", R, "        other => Some(py_str_value(&other)),", "        _ => None,"),
    # -- row 11
    ("row-11-not-block", R, "        if py_eq(&get(&fields, \"status\")?, &key(\"BLOCK\")) {",
     "        if !py_eq(&get(&fields, \"status\")?, &key(\"BLOCK\")) {"),
    ("row-11-currency-ignored", R, "    if ctx.content_current(&current)? {", "    if ctx.content_current(&current).map(|_| true)? {"),
    ("row-11-fb-from-memo", R, "        let fields = get(&ctx.fb()?, \"fields\")?;\n        if py_eq(",
     "        let fields = get(&ctx.memo_value(k::_PARSER, None), \"fields\")?;\n        if py_eq("),
    ("row-11-code", R, "                    \"review_blocked\",", "                    \"review_block\","),
    ("row-11-no-withdraw", R, "                    None,\n                )\n                .with_alternatives(vec![withdraw_alt()]),",
     "                    None,\n                ),"),
    # -- the accessors
    ("fb-absent-raises", R, "f.err.raw_os_error() == Some(2) => {\n                        None\n",
     "f.err.raw_os_error() == Some(2) => {\n                        return Err(Error::Workflow(f.exception(&full)));\n"),
    ("fb-os-error-absent", R, "                Err(ReadTextFail::Os(f)) => return Err(Error::Workflow(f.exception(&full))),",
     "                Err(ReadTextFail::Os(_)) => None,"),
    ("fb-decode-absent", R, "                    return Err(Error::builtin(\"UnicodeDecodeError\", e.to_string()))",
     "                    let _ = e;\n                    None"),
    ("fb-enotdir-absent", R, "f.err.raw_os_error() == Some(2) => {", "matches!(f.err.raw_os_error(), Some(2) | Some(20)) => {"),
    ("fb-flat-fallback", R, "f.err.raw_os_error() == Some(2) => {\n                        None\n",
     "f.err.raw_os_error() == Some(2) => {\n                        read_text(&py_join(ctx.repo_root, Path::new(\".ai-review/feedback/REVIEW_FEEDBACK.md\"))).ok()\n"),
    ("fb-other-item-present", R, "let present = text.is_some() && (named.is_null() || named.as_str() == Some(id));",
     "let present = text.is_some();"),
    ("fb-unnamed-absent", R, "let present = text.is_some() && (named.is_null() || named.as_str() == Some(id));",
     "let present = text.is_some() && named.as_str() == Some(id);"),
    ("content-current-present-ignored", R, "        Ok(py_truthy(&get(&fb, \"present\")?)", "        Ok(get(&fb, \"present\").is_ok()"),
    ("content-current-null-id", R, "            && !current_id.is_null()\n", "            && true\n"),
    ("manual-role-not-normalized", R, "            || normalize_plan_review_stage_key(&role) != manual",
     "            || role != manual"),
    ("manual-approve-only", R, "&[\"APPROVE\", \"REVISE\"]", "&[\"APPROVE\"]"),
    ("manual-recorded-ignored", R, "        Ok(!recorded)", "        Ok(!recorded || true)"),
    ("manual-recorded-any-content", R, "        let recorded = py_eq(&get(&stages, \"review_content_id\")?, &current_id)\n            &&",
     "        let recorded = true\n            &&"),
    ("manual-recorded-key-present", R, "            && !get(&stages, crate::constants::MANUAL_EXTERNAL_PLAN_REVIEW)?.is_null();",
     "            && py_get(&stages, crate::constants::MANUAL_EXTERNAL_PLAN_REVIEW)?.is_some();"),
    ("manual-recorded-raw-key", R, "            && !get(&stages, crate::constants::MANUAL_EXTERNAL_PLAN_REVIEW)?.is_null();",
     "            && !(if py_truthy(&raw) { get(&raw, crate::constants::MANUAL_EXTERNAL_PLAN_REVIEW)? } else { Value::Null }).is_null();"),
    ("manual-stages-not-normalized", R, "            normalize_plan_review_stages(&raw)?", "            raw.clone()"),
    ("manual-stages-after-currency", R, "        let raw = get(&self.work_item, \"plan_review_stages\")?;",
     "        if !self.content_current(&current_id)? {\n            return Ok(false);\n        }\n        let raw = get(&self.work_item, \"plan_review_stages\")?;"),
    ("manual-p-from-memo", R, "        let current_id = self.fresh_content_id()?;",
     "        let current_id = get(&self.memo_value(k::_P, None), \"fresh_review_content_id\")?;"),
    ("generation-strict", R, "                &path_text(&manifest),\n                false,\n",
     "                &path_text(&manifest),\n                true,\n"),
    # -- row 11a
    ("row-11a-manual-check-skipped", R, "    if ctx.phase.as_str() == Some(\"AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW\")\n        && !ctx",
     "    if false\n        && !ctx"),
    ("row-11a-local-checked", R, "Some(\"AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW\")", "Some(\"AWAITING_LOCAL_PLAN_REVIEW\")"),
    ("row-11a-ledger-read-at-local", R, "    let result = ctx.plan_generation_refuses()?;\n    let Some(error) = result.error else {",
     "    if ctx.phase.as_str() != Some(\"AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW\") {\n        let raw = get(&ctx.work_item, \"plan_review_stages\")?;\n        if py_truthy(&raw) {\n            normalize_plan_review_stages(&raw)?;\n        }\n    }\n    let result = ctx.plan_generation_refuses()?;\n    let Some(error) = result.error else {"),
    ("row-11a-guard-ignored", R, "    let result = ctx.plan_generation_refuses()?;\n    let Some(error) = result.error else {",
     "    let result = ctx.plan_generation_refuses()?;\n    let Some(error) = result.error.filter(|_| false) else {"),
    ("row-11a-remedy-base-is-id", R, "        py_str_value(&ctx.base_commit()?)\n", "        ctx.id_text()\n"),
    ("row-11a-no-withdraw", R, "        Match::new(\"bundle_generation_mismatch\", error.message(), Some(remedy))\n            .with_alternatives(vec![withdraw_alt()]),",
     "        Match::new(\"bundle_generation_mismatch\", error.message(), Some(remedy)),"),
    # -- rows 12 to 14
    ("row-12-text", R, "        \"the bound plan bundle awaits its local model review\",", "        \"the bound plan bundle awaits its local review\","),
    ("row-13-code", R, "            \"manual_verdict_unrecorded\",", "            \"manual_verdict_recorded\","),
    ("row-13-inverted", R, "    if ctx.unrecorded_manual_plan_verdict()? {", "    if !ctx.unrecorded_manual_plan_verdict()? {"),
    ("row-14-no-satisfied-by", R, "    m.satisfied_by = key(\"plan_review_verdict\");", "    let _ = &mut m;"),
    # -- rows 14a and 14b
    ("gate-mode-acceptance", R, "        Ok(gate_mode(&effective, &key(gate_id), &self.gv)?)",
     "        Ok(gate_mode(&effective, &key(\"acceptance\"), &self.gv)?)"),
    ("gate-mode-technical", R, "        Ok(gate_mode(&effective, &key(gate_id), &self.gv)?)",
     "        Ok(gate_mode(&effective, &key(\"technical_approval\"), &self.gv)?)"),
    ("gate-row-mode-ignored", R, "    if ctx.gate_mode(PLAN_GATE)? != \"automatic\" {", "    if ctx.gate_mode(PLAN_GATE)? == \"never\" {"),
    ("gate-row-reachability-ignored", R, "    if !py_truthy(&py_getitem(&gate, &key(\"reachable\"))?) {\n        return Ok(None);\n    }\n    let evaluation",
     "    if false {\n        return Ok(None);\n    }\n    let evaluation"),
    ("gate-row-satisfiable-inverted", R, "        &Value::Bool(satisfiable),", "        &Value::Bool(!satisfiable),"),
    ("gate-row-no-policy", R, "    m.policy = Some(policy);", "    let _ = policy;"),
    ("policy-lowering-dropped", R, "        if py_truthy(&lowering) {", "        if false {"),
    ("policy-lowering-satisfiable-only", R, "    m.policy = Some(policy);",
     "    let mut policy = policy;\n    if !satisfiable {\n        if let Some(o) = policy.as_object_mut() {\n            o.remove(\"gate_lowering\");\n        }\n    }\n    m.policy = Some(policy);"),
    ("policy-gate-name", R, "        policy.insert(\"gate\".into(), key(gate_id));", "        policy.insert(\"gate\".into(), key(\"plan\"));"),
    ("policy-effective-from-memo", R, "        let effective = self.effective()?;\n        let mut policy",
     "        let effective = self.memo_value(\"effective_policy\", None);\n        let mut policy"),
    ("unmet-inverted", R, "        if !py_truthy(&py_getitem(&r, &key(\"met\"))?) {", "        if py_truthy(&py_getitem(&r, &key(\"met\"))?) {"),
    ("unmet-separator", R, "                parts.join(\"; \")", "                parts.join(\", \")"),
    ("remedy-at-ingest-never", R, "        at_ingest |= in_tuple(", "        at_ingest &= in_tuple("),
    ("remedy-at-ingest-always", R, "    if !at_ingest {", "    if false {"),
    ("remedy-at-ingest-first-only", R, "            k::_RECORDED_AT_INGEST_REQUIREMENTS,\n        );",
     "            &k::_RECORDED_AT_INGEST_REQUIREMENTS[..1],\n        );"),
    ("rows-14a-14b-swapped", R, "    (\"14a\", row_14a),\n    (\"14b\", row_14b),", "    (\"14a\", row_14b),\n    (\"14b\", row_14a),"),
    # -- rows 15 and 16
    ("row-15-inverted", R, "    if py_truthy(&py_getitem(&gate, &key(\"reachable\"))?) {\n        return Ok(Some(Match::new(",
     "    if !py_truthy(&py_getitem(&gate, &key(\"reachable\"))?) {\n        return Ok(Some(Match::new("),
    ("row-16-no-withdraw", R, "    m.alternatives = vec![withdraw_alt()];", "    let _ = withdraw_alt();"),
    ("row-16-remedy", R, "        \"resolve {}, or withdraw with /milestone-plan {}\",", "        \"resolve {}; or withdraw with /milestone-plan {}\","),
    # -- value-level
    ("val-block-casefold", R, "        if py_eq(&get(&fields, \"status\")?, &key(\"BLOCK\")) {",
     "        if get(&fields, \"status\")?.as_str().is_some_and(|s| s.eq_ignore_ascii_case(\"BLOCK\")) {"),
    ("val-content-id-prefix", R, "            && py_eq(&get(&fields, \"review_content_id\")?, current_id))",
     "            && get(&fields, \"review_content_id\")?.as_str().zip(current_id.as_str()).is_some_and(|(a, b)| b.starts_with(a)))"),
    ("val-role-casefold", R, "            || normalize_plan_review_stage_key(&role) != manual",
     "            || normalize_plan_review_stage_key(&Value::String(role.as_str().unwrap_or(\"\").to_uppercase())) != manual"),
    ("val-manual-status-casefold", R, "            || !in_tuple(&get(&fields, \"status\")?, &[\"APPROVE\", \"REVISE\"])",
     "            || !in_tuple(&Value::String(get(&fields, \"status\")?.as_str().unwrap_or(\"\").to_uppercase()), &[\"APPROVE\", \"REVISE\"])"),
    ("val-work-item-casefold", R, "let present = text.is_some() && (named.is_null() || named.as_str() == Some(id));",
     "let present = text.is_some() && (named.is_null() || named.as_str().map(str::to_lowercase) == Some(id.to_lowercase()));"),
    ("val-work-item-prefix", R, "let present = text.is_some() && (named.is_null() || named.as_str() == Some(id));",
     "let present = text.is_some() && (named.is_null() || named.as_str().is_some_and(|n| id.starts_with(n)));"),
    ("val-work-item-extends", R, "let present = text.is_some() && (named.is_null() || named.as_str() == Some(id));",
     "let present = text.is_some() && (named.is_null() || named.as_str().is_some_and(|n| n.starts_with(id)));"),
]

B = []
