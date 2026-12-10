"""(name, file, old, new) mutants of the slice P5b-2 Rust sources (`protocol_rows_p5b2.rs`, the shim
op `protocol_ops_p5b2.rs`) and of the `Context::fb` these rows call (slice P5c's, in
`protocol_rows_p5c.rs`, since the merge that dropped P5b-2's own copy). Structural: the row order (the table's predicates swapped), the binding
mode and stage, the memo bypassed (each call made directly, not through `ctx.call`), the declared
classes leaking (a kind ignored, every refused binding taken for a guard), a wrong unconditional row,
the outcome mapping (`mode`, `binding`, the rows' tests), attribute loss (`binding`, `bundle_id`), the
texts, and the shim's view. Value-level (`val-*`): the `Work item:` compared trimmed, case-folded or
by prefix, an empty feedback taken for an absent one, any `OSError` taken for an absent file, the
`or 'absent'` and advisory tests by `null` instead of truthiness, `str` for `repr`, a leading BOM
stripped from the feedback.

`B` is the boundary class: mutants of the registry the parity cases cannot see (the cases run only
`REVISING_PLAN`, where every row is now ported, and the P5a cases past the boundary are
`rust-missing`). The Rust tests kill them: `protocol_rows`'s `every_row_is_ported_or_pending_exactly_once`
and `tests/protocol_next_boundary.rs`."""
import pathlib
R = "rust/crates/workflow-core/src/protocol_rows_p5b2.rs"
F = "rust/crates/workflow-core/src/protocol_rows_p5c.rs"
O = "rust/crates/workflow-core/src/protocol_ops_p5b2.rs"
RT = "rust/crates/workflow-core/src/protocol_rows.rs"


def _fb_bypass():
    """(old, new) of `fb-not-through-call`: `Context::fb`'s parser thunk run directly, not through
    `ctx.call` (no memo, no `reached` entry, a Workflow exception raised instead of refused)."""
    src = (pathlib.Path(__file__).resolve().parents[4] / F).read_text()
    head = "        Ok(self\n            .call(k::_PARSER, None, |ctx| {"
    tail = "            })?\n            .value)\n    }"
    start = src.index(head, src.index("pub fn fb(&mut self)"))
    end = src.index(tail, start) + len(tail)
    old = src[start:end]
    body = old[len(head):-len(tail)]
    new = ("        let thunk = |ctx: &Self| -> Result<Value, Error> {" + body
           + "            };\n        thunk(self).map_err(Stop::from)\n    }")
    return old, new


FB_OLD, FB_NEW = _fb_bypass()
M = [
    # -- the row table
    ("rows-7a-8-swapped", R, '("7a", row_7a), ("8", row_8),', '("7a", row_8), ("8", row_7a),'),
    ("rows-8-8a-swapped", R, '("8", row_8), ("8a", row_8a),', '("8", row_8a), ("8a", row_8),'),
    ("rows-8a-is-9", R, '("8a", row_8a),', '("8a", row_9),'),
    ("rows-table-dropped", RT, "    crate::protocol_rows_p5b2::ROWS,\n", ""),
    # -- a wrong unconditional: row 9 matches nothing; row 8 answers when nothing binds
    ("row-9-none", R, "fn row_9(_ctx: &mut Context) -> Result<Option<Match>, Stop> {\n    Ok(Some(",
     "fn row_9(_ctx: &mut Context) -> Result<Option<Match>, Stop> {\n    if true { return Ok(None); }\n    Ok(Some("),
    ("row-8-unconditional", R, "        return Ok(Some(Match::new(\"review_feedback_to_apply\", text, None)));\n    }\n    Ok(None)",
     "        return Ok(Some(Match::new(\"review_feedback_to_apply\", text, None)));\n    }\n    Ok(Some(Match::new(\"review_feedback_to_apply\", \"\", None)))"),
    # -- the binding mode and stage
    ("binding-stage-implementation", R, "                    &Value::from(\"plan\"),", "                    &Value::from(\"implementation\"),"),
    ("binding-in-durable-mode", R, "    if accepted.value.as_str() == Some(\"bundle\") {", "    if accepted.value.as_str().is_some() {"),
    ("binding-never", R, "    if accepted.value.as_str() == Some(\"bundle\") {", "    if accepted.value.as_str() == Some(\"content\") {"),
    ("binding-mode-not-durable", R, "    if accepted.value.as_str() == Some(\"bundle\") {", "    if accepted.value.as_str() != Some(\"durable\") {"),
    ("mode-kept-on-refusal", R, "    if !accepted.ok() {\n        return Ok(outcome);\n    }",
     "    if !accepted.ok() {\n        outcome.mode = Value::from(\"bundle\");\n        return Ok(outcome);\n    }"),
    ("acceptance-refusal-ignored", R, "    if !accepted.ok() {\n        return Ok(outcome);\n    }", "    if false {\n        return Ok(outcome);\n    }"),
    ("acceptance-status-null", R, "        let status = py_getitem(&publication, &Value::from(\"status\"))?;", "        let status = Value::Null;"),
    ("no-text-goes-on", R, "        Value::Null => return Ok(outcome),", "        Value::Null => String::new(),"),
    # -- the memo bypassed: each call made directly
    ("memo-bypass-fb", F, "        Ok(self\n            .call(k::_PARSER, None, |ctx| {",
     "        let row_key = self.row_id.clone();\n        Ok(self\n            .call(k::_PARSER, row_key.as_deref(), |ctx| {"),
    ("memo-bypass-acceptance", R, "    let accepted = ctx.call(\"assert_apply_plan_review_feedback\", None, |ctx| {",
     "    let row_key = ctx.row_id.clone();\n    let accepted = ctx.call(\"assert_apply_plan_review_feedback\", row_key.as_deref(), |ctx| {"),
    ("memo-bypass-binding", R, "    if accepted.value.as_str() == Some(\"bundle\") {\n        outcome.binding = Some(\n            ctx.call(\"assert_apply_review_feedback_binding\", None, |ctx| {",
     "    let row_key = ctx.row_id.clone();\n    if accepted.value.as_str() == Some(\"bundle\") {\n        outcome.binding = Some(\n            ctx.call(\"assert_apply_review_feedback_binding\", row_key.as_deref(), |ctx| {"),
    ("fb-not-through-call", F, FB_OLD, FB_NEW),
    ("publication-not-called", R, "    let publication = ctx.publication()?.value;", "    let publication = serde_json::json!({\"status\": \"NEEDS_EDIT\"});"),
    # -- the declared classes: the kind ignored or leaked
    ("guard-any-kind", R, "            kind: Some(\"guard\"),\n            ..\n        }) => Some(error),", "            kind: Some(_),\n            ..\n        }) => Some(error),"),
    ("guard-acceptance-kind", R, "            kind: Some(\"guard\"),\n            ..\n        }) => Some(error),", "            kind: Some(\"acceptance\"),\n            ..\n        }) => Some(error),"),
    ("row-8-binding-error-binds", R, "    if let Some(binding) = outcome.binding.as_ref().filter(|b| b.ok()) {",
     "    if let Some(binding) = outcome.binding.as_ref().filter(|b| b.ok() || b.kind == Some(\"acceptance\")) {"),
    # -- the outcome mapping
    ("row-8-durable-text-bundle", R, "    if outcome.mode.as_str() == Some(\"durable\") {", "    if outcome.mode.as_str() == Some(\"bundle\") {"),
    ("row-8a-binding-attr-ignored", R, "    if !py_eq(&attr_value(error, \"binding\"), &Value::from(\"bundle\"))\n        ||", "    if false\n        ||"),
    ("row-8a-binding-attr-content", R, "    if !py_eq(&attr_value(error, \"binding\"), &Value::from(\"bundle\"))", "    if !py_eq(&attr_value(error, \"binding\"), &Value::from(\"content\"))"),
    ("row-8a-work-item-ignored", R, "        || !py_eq(&field(&fields, \"work_item\")?, &id)\n", "        || false\n"),
    ("row-8a-work-item-inverted", R, "        || !py_eq(&field(&fields, \"work_item\")?, &id)\n", "        || py_eq(&field(&fields, \"work_item\")?, &id)\n"),
    ("present-ignores-work-item", F, "let present = text.is_some() && (named.is_null() || named.as_str() == Some(id));",
     "let present = text.is_some() && (named.is_null() || true);"),
    ("present-always", F, "let present = text.is_some() && (named.is_null() || named.as_str() == Some(id));",
     "let present = true && (named.is_null() || named.as_str() == Some(id));"),
    # -- attribute loss
    ("attr-bundle-id-lost", R, "    let expected_bundle = attr_value(error, \"bundle_id\");", "    let expected_bundle = Value::Null;"),
    ("attr-optstr-ignored", R, "        Some(Attr::Str(s)) | Some(Attr::OptStr(Some(s))) => Value::String(s.clone()),", "        Some(Attr::Str(s)) => Value::String(s.clone()),"),
    ("view-attr-unset-null", O, "        None => Value::from(\"@unset\"),", "        None => Value::Null,"),
    ("view-kind-dropped", O, "        \"kind\": b.kind,", "        \"kind\": null,"),
    ("view-memo-missing", O, "                        memo.insert((*function).to_owned(), ctx.memo_value(function, None));", ""),
    # -- the texts
    ("text-7a-class-only", R, "            format!(\"{}: {}\", error.class_name(), error.message()),", "            error.class_name().to_owned(),"),
    ("text-8a-base-str", R, "        py_repr_value(&base),", "        py_str_value(&base),"),
    ("text-8a-expected-str", R, "        py_repr_value(&expected_bundle),", "        py_str_value(&expected_bundle),"),
    ("text-8-advisory-dropped", R, "            text.push_str(&format!(\" ({})\", py_str_value(&advisory)));", ""),
    ("text-8-binding-fixed", R, "        let mut text = format!(\"the REVISE binds by {}\", py_str_value(&by));", "        let mut text = \"the REVISE binds by content\".to_owned();"),
    ("text-fb-path-full", F, "let full = py_join(ctx.repo_root, &path);", "let full = py_join(ctx.repo_root, &path);\n                let path = full.clone();"),
    ("alternatives-8a-none", R, "        Match::new(\"review_feedback_unbound\", text, Some(remedy))\n            .with_alternatives(vec![withdraw_alt()]),",
     "        Match::new(\"review_feedback_unbound\", text, Some(remedy)),"),
    # -- the id handed to the acceptance and to the binding: the item's own field, not the key
    ("id-acceptance-item-field", R, "        let id = ctx.work_item_id.as_deref().unwrap_or_default();\n        assert_apply_plan_review_feedback(",
     "        let id = ctx.work_item.get(\"work_item_id\").and_then(Value::as_str).unwrap_or_default();\n        assert_apply_plan_review_feedback("),
    ("id-binding-item-field", R, "                let id = ctx.work_item_id.as_deref().unwrap_or_default();\n                assert_apply_review_feedback_binding(",
     "                let id = ctx.work_item.get(\"work_item_id\").and_then(Value::as_str).unwrap_or_default();\n                assert_apply_review_feedback_binding("),
    # -- row 8a reads the item's base_commit before its tests
    ("row-8a-base-read-first", R, "    let fields = py_getitem(&outcome.fb, &Value::from(\"fields\"))?;\n",
     "    let fields = py_getitem(&outcome.fb, &Value::from(\"fields\"))?;\n    let _base = ctx.base_commit()?;\n"),
    # -- value-level
    ("val-bom-stripped", F, "Ok(text) => Some(text),", "Ok(text) => Some(text.trim_start_matches('\\u{feff}').to_owned()),"),
    ("val-work-item-trimmed", F, "named.as_str() == Some(id)", "named.as_str().map(str::trim) == Some(id.trim())"),
    ("val-work-item-casefold", F, "named.as_str() == Some(id)", "named.as_str().map(str::to_lowercase) == Some(id.to_lowercase())"),
    ("val-8a-work-item-prefix", R, "        || !py_eq(&field(&fields, \"work_item\")?, &id)\n",
     "        || !field(&fields, \"work_item\")?.as_str().is_some_and(|w| id.as_str().is_some_and(|i| i.starts_with(w)))\n"),
    ("val-empty-feedback-absent", F, "Ok(text) => Some(text),", "Ok(text) => (!text.is_empty()).then_some(text),"),
    ("val-any-oserror-absent", F, "Err(ReadTextFail::Os(f)) if f.at_open && f.err.raw_os_error() == Some(2) => {",
     "Err(ReadTextFail::Os(_f)) if true => {"),
    ("val-decode-error-absent", F, "Err(ReadTextFail::Decode(e)) => {", "Err(ReadTextFail::Decode(_e)) if true => None,\n                    Err(ReadTextFail::Decode(e)) => {"),
    ("val-or-absent-null", R, "    if py_truthy(&value) {\n        value", "    if !value.is_null() {\n        value"),
    ("val-advisory-null", R, "        if py_truthy(&advisory) {", "        if !advisory.is_null() {"),
]
B = [
    ("bnd-rows-also-pending", RT, "    (\"16a\", \"P5d\"),", "    (\"7a\", \"P5b-2\"),\n    (\"16a\", \"P5d\"),"),
    ("bnd-pending-falls-to-row-9", RT, "        .unwrap_or(\"unknown\");",
     "        .unwrap_or(\"unknown\");\n    if row_id != \"99\" {\n        return Ok(crate::protocol_rows_p5b2::ROWS[3].1);\n    }"),
]
