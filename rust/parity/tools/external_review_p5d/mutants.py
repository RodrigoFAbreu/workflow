"""(name, file, old, new) mutants of the slice P5d Rust sources (`protocol_rows_p5d.rs`, the shim op
`protocol_ops_p5d.rs`) and of the two native comparisons its rows lean on (`gate_reach.rs`'s pin
test, `feedback.rs`'s binding comparison). Structural: the row order (the table's predicates
swapped or replaced), the stage of each **B** (the binding mode of the rows: plan or the
compatibility rule), the memo bypassed or keyed wrongly, the declared classes (a call under another
function's name, a guard error taken for a value), a wrong unconditional row, the outcome mapping
(each row's tests, the codes, `_v1_applied_revise`), attribute loss (the alternatives' `satisfied_by`,
the shim view's fields) and the texts. Value-level (`val-*`): the stage, the pins, the binding fields
and the work item compared trimmed, case-folded or by prefix, truthiness tested by `null`.

`B` is the boundary class: mutants of the registry the parity cases cannot see (no `decide` case
reaches rows 33-35, whose `decide` cases are not written). The Rust tests kill them:
`protocol_rows`' `every_row_is_ported_or_pending_exactly_once` and `every_pending_row_names_its_slice`,
`tests/protocol_next_boundary.rs` and `tests/protocol_rows_p5d.rs`."""
R = "rust/crates/workflow-core/src/protocol_rows_p5d.rs"
O = "rust/crates/workflow-core/src/protocol_ops_p5d.rs"
RT = "rust/crates/workflow-core/src/protocol_rows.rs"
GR = "rust/crates/workflow-core/src/pure_state/gate_reach.rs"
FB = "rust/crates/workflow-core/src/feedback.rs"
PLAN_TEXT = '"a current BLOCK verdict, applied by /apply-plan-review for a \\"1\\" item"'
M = [
    # -- the row table
    ("rows-17-18-swapped", R, '    ("17", row_17),\n    ("18", row_18),', '    ("17", row_18),\n    ("18", row_17),'),
    ("rows-19-20-swapped", R, '    ("19", row_19),\n    ("20", row_20),', '    ("19", row_20),\n    ("20", row_19),'),
    ("rows-20a-is-21", R, '    ("20a", row_20a),', '    ("20a", row_21),'),
    ("rows-31-31a-swapped", R, '    ("31", row_31),\n    ("31a", row_31a),', '    ("31", row_31a),\n    ("31a", row_31),'),
    ("rows-35a-is-36", R, '    ("35a", row_35a),', '    ("35a", row_36),'),
    ("rows-16a-is-30a", R, '    ("16a", row_16a),', '    ("16a", row_30a),'),
    ("rows-table-dropped", RT, "    crate::protocol_rows_p5d::ROWS,\n", ""),
    # -- a wrong unconditional
    ("row-21-none", R, "fn row_21(_ctx: &mut Context) -> Result<Option<Match>, Stop> {\n",
     "fn row_21(_ctx: &mut Context) -> Result<Option<Match>, Stop> {\n    if true {\n        return Ok(None);\n    }\n"),
    ("row-36-none", R, "fn row_36(_ctx: &mut Context) -> Result<Option<Match>, Stop> {\n",
     "fn row_36(_ctx: &mut Context) -> Result<Option<Match>, Stop> {\n    if true {\n        return Ok(None);\n    }\n"),
    ("row-32-unconditional", R, "    if current && status_is(&fb, \"REVISE\")? {\n        return Ok(Some(Match::new(\n            \"review_feedback_to_apply\",\n            \"a current REVISE verdict\",\n            None,\n        )));\n    }\n    Ok(None)\n}\n\n/// Row 35a",
     "    if current || !current {\n        return Ok(Some(Match::new(\n            \"review_feedback_to_apply\",\n            \"a current REVISE verdict\",\n            None,\n        )));\n    }\n    Ok(None)\n}\n\n/// Row 35a"),
    # -- the stage of B (the binding mode)
    ("B-stage-always-plan", R, "        let bundle_dir = if stage == \"plan\" {", "        let bundle_dir = if true {"),
    ("B-stage-never-plan", R, "        let bundle_dir = if stage == \"plan\" {", "        let bundle_dir = if false {"),
    ("impl-accepts-plan-stage", R, "    let current = ctx.bundle_binding_accepts(\"implementation\")?;", "    let current = ctx.bundle_binding_accepts(\"plan\")?;"),
    ("plan-accepts-impl-stage", R, "    let current = ctx.bundle_binding_accepts(\"plan\")?;", "    let current = ctx.bundle_binding_accepts(\"implementation\")?;"),
    ("pinned-plan-stage", R, "    let bundle_id = ctx.bundle(\"implementation\")?.value;", "    let bundle_id = ctx.bundle(\"plan\")?.value;"),
    ("16a-impl-stage", R, "    let result = ctx.bundle(\"plan\")?;", "    let result = ctx.bundle(\"implementation\")?;"),
    ("30a-plan-stage", R, "    let result = ctx.bundle(\"implementation\")?;", "    let result = ctx.bundle(\"plan\")?;"),
    ("35a-binding-plan-stage", R, "            &key(\"implementation\"),", "            &key(\"plan\"),"),
    # -- the memo
    ("memo-B-key-none", R, "        self.call(k::_B, Some(stage), |ctx| {", "        self.call(k::_B, None, |ctx| {"),
    ("memo-B-bypass", R, "        self.call(k::_B, Some(stage), |ctx| {",
     "        let fresh = format!(\"{stage}#{}\", self.reached.len());\n        self.call(k::_B, Some(fresh.as_str()), |ctx| {"),
    ("memo-accepts-keyed-by-stage", R, "        let result = self.call(\"assert_feedback_matches_bundle\", None, |ctx| {",
     "        let result = self.call(\"assert_feedback_matches_bundle\", Some(stage), |ctx| {"),
    ("memo-pinned-bypass", R, "    Ok(ctx\n        .call(\"is_technical_review_block_pinned\", None, |ctx| {\n            is_technical_review_block_pinned(&ctx.work_item, &bundle_id)\n                .map(Value::Bool)\n                .map_err(Error::Workflow)\n        })?\n        .value)",
     "    Ok(is_technical_review_block_pinned(&ctx.work_item, &bundle_id)\n        .map(Value::Bool)\n        .map_err(|e| Stop::Raised(Error::Workflow(e)))?)"),
    ("memo-35a-binding-bypass", R, "    let result = ctx.call(\"assert_apply_review_feedback_binding\", None, |ctx| {",
     "    let fresh = format!(\"#{}\", ctx.reached.len());\n    let result = ctx.call(\"assert_apply_review_feedback_binding\", Some(fresh.as_str()), |ctx| {"),
    # -- the declared classes
    ("call-B-under-parser", R, "        self.call(k::_B, Some(stage), |ctx| {", "        self.call(k::_PARSER, Some(stage), |ctx| {"),
    ("call-pinned-under-B", R, "        .call(\"is_technical_review_block_pinned\", None, |ctx| {", "        .call(k::_B, Some(\"pins\"), |ctx| {"),
    ("accepts-bundle-error-taken", R, "        if !bundle.ok() {\n            return Ok(false);\n        }", "        if false {\n            return Ok(false);\n        }"),
    ("16a-error-is-ok", R, "    let result = ctx.bundle(\"plan\")?;\n    let Some(error) = result.error else {",
     "    let result = ctx.bundle(\"plan\")?;\n    let Some(error) = result.error.filter(|e| e.class_name() == \"UnsupportedPathTypeError\") else {"),
    ("35a-classes-one", R, "    if name == \"MissingRequiredBundleFileError\" || name == \"ReviewBundleManifestMismatchError\" {",
     "    if name == \"MissingRequiredBundleFileError\" {"),
    ("35a-classes-all-bundle", R, "    if name == \"MissingRequiredBundleFileError\" || name == \"ReviewBundleManifestMismatchError\" {",
     "    if !name.is_empty() {"),
    # -- the outcome mapping
    ("17-status-revise", R, "    if current && status_is(&fb, \"BLOCK\")? {\n        return Ok(Some(Match::new(\n            \"review_blocked\",",
     "    if current && status_is(&fb, \"REVISE\")? {\n        return Ok(Some(Match::new(\n            \"review_blocked\","),
    ("17-current-ignored", R, "    if current && status_is(&fb, \"BLOCK\")? {\n        return Ok(Some(Match::new(\n            \"review_blocked\",",
     "    if status_is(&fb, \"BLOCK\")? {\n        return Ok(Some(Match::new(\n            \"review_blocked\","),
    ("18-current-ignored", R, "    if current && status_is(&fb, \"REVISE\")? {\n        return Ok(Some(Match::new(\n            \"review_feedback_to_apply\",\n            \"a current REVISE verdict\",\n            None,\n        )));\n    }\n    Ok(None)\n}\n\n/// `ctx.plan_gate()",
     "    if status_is(&fb, \"REVISE\")? {\n        return Ok(Some(Match::new(\n            \"review_feedback_to_apply\",\n            \"a current REVISE verdict\",\n            None,\n        )));\n    }\n    Ok(None)\n}\n\n/// `ctx.plan_gate()"),
    ("19-current-ignored", R, "    if current && status_is(&fb, \"APPROVE\")? && plan_gate_reachable(ctx)? {", "    if status_is(&fb, \"APPROVE\")? && plan_gate_reachable(ctx)? {"),
    ("19-gate-ignored", R, "    if current && status_is(&fb, \"APPROVE\")? && plan_gate_reachable(ctx)? {", "    if current && status_is(&fb, \"APPROVE\")? {"),
    ("19-gate-first", R, "    if current && status_is(&fb, \"APPROVE\")? && plan_gate_reachable(ctx)? {", "    if plan_gate_reachable(ctx)? && current && status_is(&fb, \"APPROVE\")? {"),
    ("20-gate-ignored", R, "    if v1_applied_revise(&fb, current)? && plan_gate_reachable(ctx)? {", "    if v1_applied_revise(&fb, current)? {"),
    ("20a-approve-not-current", R, "    if (current && status_is(&fb, \"APPROVE\")?) || v1_applied_revise(&fb, current)? {", "    if status_is(&fb, \"APPROVE\")? || v1_applied_revise(&fb, current)? {"),
    ("20a-applied-dropped", R, "    if (current && status_is(&fb, \"APPROVE\")?) || v1_applied_revise(&fb, current)? {", "    if current && status_is(&fb, \"APPROVE\")? {"),
    ("applied-current-ignored", R, "    Ok(py_truthy(&item(fb, \"present\")?) && !current && status_is(fb, \"REVISE\")?)", "    Ok(py_truthy(&item(fb, \"present\")?) && status_is(fb, \"REVISE\")?)"),
    ("applied-present-ignored", R, "    Ok(py_truthy(&item(fb, \"present\")?) && !current && status_is(fb, \"REVISE\")?)", "    Ok(!current && status_is(fb, \"REVISE\")?)"),
    ("accepts-present-ignored", R, "        if !py_truthy(&item(&fb, \"present\")?) {\n            return Ok(false);\n        }\n        let bundle", "        if false {\n            return Ok(false);\n        }\n        let bundle"),
    ("accepts-inverted", R, "        Ok(result.ok())", "        Ok(!result.ok())"),
    ("accepts-base-unchecked", R, "            let base = ctx.base_commit()?;", "            let base = ctx.base_commit().unwrap_or(Value::Null);"),
    ("31-codes-swapped", R, "            \"review_blocked\"\n        } else {\n            \"review_block_pinned\"", "            \"review_block_pinned\"\n        } else {\n            \"review_blocked\""),
    ("31-pinned-ignored", R, "    if current && (status_is(&fb, \"BLOCK\")? || py_truthy(&pinned)) {", "    if current && status_is(&fb, \"BLOCK\")? {"),
    ("31-current-ignored", R, "    if current && (status_is(&fb, \"BLOCK\")? || py_truthy(&pinned)) {", "    if status_is(&fb, \"BLOCK\")? || py_truthy(&pinned) {"),
    ("31-pinned-after-test", R, "    let pinned = v1_pinned(ctx)?;\n    if current && (status_is(&fb, \"BLOCK\")? || py_truthy(&pinned)) {",
     "    if current && (status_is(&fb, \"BLOCK\")? || py_truthy(&v1_pinned(ctx)?)) {"),
    ("31a-fb-not-read", R, "    v1_implementation_fb(ctx)?;\n    if py_truthy(&v1_pinned(ctx)?) {", "    if py_truthy(&v1_pinned(ctx)?) {"),
    ("32-status-approve", R, "    if current && status_is(&fb, \"REVISE\")? {\n        return Ok(Some(Match::new(\n            \"review_feedback_to_apply\",\n            \"a current REVISE verdict\",\n            None,\n        )));\n    }\n    Ok(None)\n}\n\n/// Row 35a",
     "    if current && status_is(&fb, \"APPROVE\")? {\n        return Ok(Some(Match::new(\n            \"review_feedback_to_apply\",\n            \"a current REVISE verdict\",\n            None,\n        )));\n    }\n    Ok(None)\n}\n\n/// Row 35a"),
    ("35a-present-ignored", R, "    let fb = ctx.fb()?;\n    if !py_truthy(&item(&fb, \"present\")?) {", "    let fb = ctx.fb()?;\n    if item(&fb, \"text\")?.is_null() {"),
    ("35a-ok-matches", R, "    let Some(error) = result.error else {\n        return Ok(None);\n    };\n    let name", "    let Some(error) = result.error else {\n        return Ok(Some(Match::new(\"x\", \"\", None)));\n    };\n    let name"),
    # -- attributes and the shim view
    ("alt-satisfied-by-dropped", R, "    extra.insert(\"satisfied_by\".into(), key(\"plan_review_verdict\"));\n", ""),
    ("20-alternatives-dropped", R, "            )\n            .with_alternatives(vec![external_review_alt()]),\n        ));", "            ),\n        ));"),
    ("20a-alternatives-dropped", R, "        return Ok(Some(m.with_alternatives(vec![external_review_alt()])));", "        return Ok(Some(m));"),
    ("21-satisfied-by-null", R, "    m.satisfied_by = key(\"plan_review_verdict\");\n", ""),
    ("31a-satisfied-by-null", R, "        m.satisfied_by = key(\"implementation_review_verdict\");\n", ""),
    ("view-kind-dropped", O, "        \"kind\": r.kind,", "        \"kind\": null,"),
    ("view-error-dropped", O, "        \"error\": native_of_error(r.error.as_ref()),", "        \"error\": null,"),
    ("view-current-dropped", O, "    json!({\"fb\": fb, \"current\": current})", "    json!({\"fb\": fb, \"current\": false})"),
    ("view-memo-missing", O, "                memo.insert((*label).to_owned(), ctx.memo_value(function, *key));", ""),
    # -- the texts
    ("text-16a-base-repr", R, "        py_str_value(&ctx.base_commit()?),", "        crate::pyfmt::py_repr_value(&ctx.base_commit()?),"),
    ("text-16a-base-unchecked", R, "        py_str_value(&ctx.base_commit()?),", "        py_str_value(&ctx.base_commit().unwrap_or_default()),"),
    ("text-16a-class", R, "    Ok(Some(Match::new(\n        \"bundle_unverified\",\n        error.message(),\n        Some(remedy),\n    )))\n}\n\n/// Row 17",
     "    Ok(Some(Match::new(\n        \"bundle_unverified\",\n        format!(\"{}: {}\", error.class_name(), error.message()),\n        Some(remedy),\n    )))\n}\n\n/// Row 17"),
    ("text-30a-fixed", R, "        ctx.regenerate_implementation_command()?", "        \"implementation\""),
    ("text-20a-cause-repr", R, "            py_str_value(&item(&gate, \"cause\")?)", "            py_repr_value(&item(&gate, \"cause\")?)"),
    ("text-35a-repr-str", R, "                py_repr_value(&field(&fb, \"work_item\")?),", "                py_str_value(&field(&fb, \"work_item\")?),"),
    ("text-35a-class-dropped", R, "        \"review_feedback_not_current\",\n        format!(\"{name}: {}\", error.message()),", "        \"review_feedback_not_current\",\n        error.message(),"),
    ("text-35a-held-swapped", R, "        let held = if item(&fb, \"text\")?.is_null() {", "        let held = if !item(&fb, \"text\")?.is_null() {"),
    ("text-17", R, PLAN_TEXT, '"a current BLOCK verdict"'),
    # -- value-level
    ("val-stage-casefold", R, "        let bundle_dir = if stage == \"plan\" {", "        let bundle_dir = if stage.eq_ignore_ascii_case(\"plan\") {"),
    ("val-stage-trimmed", R, "        let bundle_dir = if stage == \"plan\" {", "        let bundle_dir = if stage.trim() == \"plan\" {"),
    ("val-stage-prefix", R, "        let bundle_dir = if stage == \"plan\" {", "        let bundle_dir = if !stage.is_empty() && \"plan\".starts_with(stage) {"),
    ("val-status-casefold", R, "    Ok(py_eq(&field(fb, \"status\")?, &key(status)))",
     "    Ok(field(fb, \"status\")?.as_str().map(str::to_lowercase) == Some(status.to_lowercase()))"),
    ("val-gate-reachable-null", R, "    Ok(py_truthy(&item(&gate, \"reachable\")?))", "    Ok(!item(&gate, \"reachable\")?.is_null())"),
    ("val-pinned-null", R, "    if current && (status_is(&fb, \"BLOCK\")? || py_truthy(&pinned)) {", "    if current && (status_is(&fb, \"BLOCK\")? || !pinned.is_null()) {"),
    ("val-present-null", R, "        if !py_truthy(&item(&fb, \"present\")?) {\n            return Ok(false);\n        }\n        let bundle", "        if item(&fb, \"present\")?.is_null() {\n            return Ok(false);\n        }\n        let bundle"),
    ("val-pin-casefold", GR, "        if py_eq(get(&pin, \"bundle_id\")?, bundle_id) {",
     "        if py_eq(get(&pin, \"bundle_id\")?, bundle_id) || get(&pin, \"bundle_id\")?.as_str().map(str::to_lowercase) == bundle_id.as_str().map(str::to_lowercase) {"),
    ("val-pin-prefix", GR, "        if py_eq(get(&pin, \"bundle_id\")?, bundle_id) {",
     "        if py_eq(get(&pin, \"bundle_id\")?, bundle_id) || get(&pin, \"bundle_id\")?.as_str().is_some_and(|p| !p.is_empty() && bundle_id.as_str().is_some_and(|b| b.starts_with(p))) {"),
    ("val-binding-casefold", FB, "    let differs = |k: &str, want: &Value| !get(k).is_some_and(|v| crate::pyfmt::py_eq(v, want));",
     "    let differs = |k: &str, want: &Value| !get(k).is_some_and(|v| crate::pyfmt::py_eq(v, want) || v.as_str().map(str::to_lowercase) == want.as_str().map(str::to_lowercase));"),
    ("val-binding-prefix", FB, "    let differs = |k: &str, want: &Value| !get(k).is_some_and(|v| crate::pyfmt::py_eq(v, want));",
     "    let differs = |k: &str, want: &Value| !get(k).is_some_and(|v| crate::pyfmt::py_eq(v, want) || v.as_str().is_some_and(|a| want.as_str().is_some_and(|b| b.starts_with(a))));"),
    ("val-35a-id-text", R, "                py_repr_value(&ctx.work_item_id_value())\n            )\n        };", "                py_repr_value(&field(&fb, \"work_item\")?)\n            )\n        };"),
]
B = [
    ("bnd-row-also-pending", RT, "    (\"33\", \"P5d\"),", "    (\"17\", \"P5d\"),\n    (\"33\", \"P5d\"),"),
    ("bnd-33-answers-row-32", RT, "        .unwrap_or(\"unknown\");",
     "        .unwrap_or(\"unknown\");\n    if row_id == \"33\" {\n        return Ok(crate::protocol_rows_p5d::ROWS[10].1);\n    }"),
    ("bnd-33-to-35-answer-row-21", RT, "        .unwrap_or(\"unknown\");",
     "        .unwrap_or(\"unknown\");\n    if slice == \"P5d\" {\n        return Ok(crate::protocol_rows_p5d::ROWS[6].1);\n    }"),
    ("bnd-35-names-p5e", RT, "    (\"35\", \"P5d\"),", "    (\"35\", \"P5e\"),"),
]
