"""(name, file, old, new) mutants of the slice P5a Rust sources. Structural: the memo, the declared
classes and their kinds, `reached`, `in_call`, the catalogue walk and the row order, the refusal
mapping, `decide`'s checks and their order, the snapshot and the decision. Value-level (`val-*`):
the phase, `gv`, identity and default-version comparisons relaxed the way a careless port would
(trimmed, case-folded, prefix, a trailing newline dropped).

`B` is the boundary class: mutants the parity cases cannot see, because every case where Python
decides past a P5a row is `rust-missing` (its Rust side never runs). They are killed by the Rust
tests instead: `tests/protocol_next_boundary.rs` (every (phase, gv) pair, clean and with a REJECTED
marker) and `protocol_rows`'s `every_pending_row_names_its_slice`. run_mutants.py runs those tests
for the `B` mutants (and the parity cases, which kill none of them)."""
N = "rust/crates/workflow-core/src/protocol_next.rs"
R = "rust/crates/workflow-core/src/protocol_rows_p5a.rs"
RT = "rust/crates/workflow-core/src/protocol_rows.rs"
CLI = "rust/crates/workflow-core/src/protocol_cli.rs"
M = [
    # -- _Context.call: the memo
    ("memo-bypass", N, "        if !self.memo.iter().any(|(k, _)| *k == memo_key) {",
     "        self.memo.retain(|(k, _)| *k != memo_key);\n        if !self.memo.iter().any(|(k, _)| *k == memo_key) {"),
    ("memo-key-ignored", N, "        let memo_key = (function.to_owned(), key.map(str::to_owned));",
     "        let memo_key = (function.to_owned(), None::<String>);"),
    ("memo-builtin-memoized", N, "                Err(e) => return Err(Stop::Raised(e)),\n            }\n        }",
     "                Err(e) => {\n                    self.memo.push((memo_key.clone(), Err(e.clone())));\n                    return Err(Stop::Raised(e));\n                }\n            }\n        }"),
    ("memo-error-not-memoized", N, "                Err(e) if is_workflow_error(&e) => self.memo.push((memo_key.clone(), Err(e))),",
     "                Err(e) if is_workflow_error(&e) => {\n                    let (row_id, entries) = (row_id.clone(), entries.clone());\n                    for entry in entries {\n                        if entry.classes.contains(&e.class_name()) {\n                            return Ok(CallResult { value: Value::Null, error: Some(e), kind: Some(entry.kind) });\n                        }\n                    }\n                    return Err(Stop::Refused { row_id, exc: e });\n                }"),
    ("memo-value-of-error", N, "            .and_then(|(_, outcome)| outcome.as_ref().ok().cloned())",
     "            .map(|(_, outcome)| outcome.as_ref().map_or(Value::String(\"error\".into()), Clone::clone))"),
    ("memo-value-key-ignored", N, "            .find(|((f, k), _)| f == function && k.as_deref() == key)",
     "            .find(|((f, _k), _)| f == function && key.is_some() == key.is_some())"),
    # -- the declared classes
    ("class-any-row", N, "        for entry in entries {\n            if entry.classes.contains(&error.class_name()) {",
     "        let all: Vec<_> = CONDITION_CALLS.iter().flat_map(|(_, c)| c.iter()).filter(|c| c.function == function).collect();\n        for entry in all {\n            if entry.classes.contains(&error.class_name()) {"),
    ("class-prefix", N, "            if entry.classes.contains(&error.class_name()) {",
     "            if entry.classes.iter().any(|c| error.class_name().starts_with(&c[..c.len() - 5])) {"),
    ("kind-last-entry", N, "        for entry in entries {\n            if entry.classes.contains(&error.class_name()) {",
     "        for entry in entries.into_iter().rev() {\n            if entry.classes.contains(&error.class_name()) {"),
    ("undeclared-allowed", N, "        if entries.is_empty() {\n            return Err(", "        if entries.is_empty() && false {\n            return Err("),
    ("undeclared-other-function", N, "        let entries: Vec<_> = calls.iter().filter(|c| c.function == function).collect();",
     "        let entries: Vec<_> = calls.iter().filter(|c| c.function.eq_ignore_ascii_case(function.trim())).collect();"),
    ("reached-before-check", N, "        let entries: Vec<_> = calls.iter().filter(|c| c.function == function).collect();\n",
     "        self.reached.push((row_id.clone(), function.to_owned()));\n        let entries: Vec<_> = calls.iter().filter(|c| c.function == function).collect();\n"),
    ("reached-on-miss-only", N, "        if !self.memo.iter().any(|(k, _)| *k == memo_key) {\n            self.in_call",
     "        if !self.memo.iter().any(|(k, _)| *k == memo_key) {\n            self.reached.push((String::new(), String::new()));\n            self.in_call"),
    ("in-call-kept-on-error", N, "            let outcome = thunk(self);\n            self.in_call = None;",
     "            let outcome = thunk(self);\n            if outcome.is_ok() {\n                self.in_call = None;\n            }"),
    ("row-id-none-text", N, "                return Err(Error::builtin(\"KeyError\", py_repr_value(&row_value)).into());",
     "                return Err(Error::builtin(\"KeyError\", \"'None'\").into());"),
    ("unknown-row-assertion", N, "            .ok_or_else(|| Error::builtin(\"KeyError\", py_repr_value(&row_value)))?;",
     "            .unwrap_or(&[]);"),
    ("refused-row-id", N, "        Err(Stop::Refused { row_id, exc: error })", "        Err(Stop::Refused { row_id: String::new(), exc: error })"),
    # -- the context's construction and accessors
    ("init-falsy-reads-phase", N, "        let (phase, gv) = if py_truthy(&work_item) {", "        let (phase, gv) = if !work_item.is_null() {"),
    ("base-commit-default", N, "        py_getitem(&self.work_item, &Value::String(\"base_commit\".to_owned()))",
     "        Ok(py_getitem(&self.work_item, &Value::String(\"base_commit\".to_owned())).unwrap_or(Value::Null))"),
    ("registry-non-dict-accepted", N, "            Some(registry @ Value::Object(_)) => Ok(registry),", "            Some(registry) => Ok(registry),"),
    ("registry-missing-none", N, "        match load_json(&path)? {", "        match load_json(&path)? {\n            None => Ok(Value::Null),"),
    ("registry-empty-path-none", N, "            None | Some(Value::Null) => return Ok(Value::Null),",
     "            None | Some(Value::Null) => return Ok(Value::Null),\n            Some(Value::String(s)) if s.is_empty() => return Ok(Value::Null),"),
    ("registry-type-error-text", N, "                    \"unsupported operand type(s) for /: 'PosixPath' and '{}'\",",
     "                    \"unsupported operand type(s) for /: 'Path' and '{}'\","),
    ("registry-path-plain-join", N, "        let path = py_join(self.repo_root, Path::new(relative));", "        let path = self.repo_root.join(relative);"),
    ("regenerate-ge-1", N, "py_gt(v, &Value::from(1))?", "py_gt(v, &Value::from(0))?"),
    ("regenerate-bool-excluded", N, "            Some(v @ (Value::Number(_) | Value::Bool(_))) => py_gt(v, &Value::from(1))?,",
     "            Some(v @ Value::Number(_)) => py_gt(v, &Value::from(1))?,\n            Some(Value::Bool(_)) => true,"),
    ("regenerate-str-digits", N, "            _ => false,\n        };\n        let stage", "            Some(Value::String(s)) => s.parse::<i64>().is_ok_and(|n| n > 1),\n            _ => false,\n        };\n        let stage"),
    ("regenerate-base-after", N, "        let base = self.base_commit()?;", "        let base = self.base_commit().unwrap_or(Value::Null);"),
    # -- the snapshot
    ("snapshot-publication-ignored", N, "    let publication = ctx.memo_value(k::_P, None);", "    let publication = Value::Null;"),
    ("snapshot-status-any-record", N, "            Some(record @ Value::Object(_)) => {\n                py_get(record, \"status\")?.cloned().unwrap_or(Value::Null)\n            }",
     "            Some(record @ Value::Object(_)) => {\n                py_get(record, \"status\")?.cloned().unwrap_or(Value::Null)\n            }\n            Some(Value::String(s)) => Value::String(s.clone()),"),
    ("snapshot-round-gv-phase-swapped", N, "        review_round(work_item, &ctx.phase, &ctx.gv)?,", "        review_round(work_item, &ctx.gv, &ctx.phase)?,"),
    ("snapshot-revision-from-plan", N, "        field(\"implementation_revision\")?,\n", "        field(\"plan_revision\")?,\n"),
    # -- the decision
    ("decision-row-action-first", N, "    let action_id = m.action_id.or(row.action_id);", "    let action_id = row.action_id.or(m.action_id);"),
    ("decision-extras-dropped", N, "        for (key, value) in extra {\n            object.insert(key.clone(), value.clone());\n        }", "        let _ = extra;"),
    ("decision-policy-always", N, "    if let Some(policy) = &m.policy {\n        out.insert(\"policy\".into(), policy.clone());\n    }",
     "    out.insert(\"policy\".into(), m.policy.clone().unwrap_or(Value::Null));"),
    ("decision-alternatives-reversed", N, "    out.insert(\"alternatives\".into(), Value::Array(alternatives));",
     "    alternatives.reverse();\n    out.insert(\"alternatives\".into(), Value::Array(alternatives));"),
    ("refused-text-message-only", N, "            \"text\": format!(\"{}: {}\", exc.class_name(), exc.message()),", "            \"text\": exc.message(),"),
    ("refused-native-null", N, "            \"native\": native_of_error(Some(exc)),", "            \"native\": null,"),
    # -- the catalogue walk
    ("walk-no-item-inverted", N, "        if row.no_item != work_item_id.is_none() {", "        if row.no_item == work_item_id.is_none() && row.no_item {"),
    ("walk-covers-skipped-unconditional", N, "        if !row.no_item && !row_covers(row, &ctx.phase, &ctx.gv)? {",
     "        if !row.no_item && !row.unconditional && !row_covers(row, &ctx.phase, &ctx.gv)? {"),
    ("walk-refused-continues", N, "            Err(Stop::Refused { exc, .. }) => return Ok((condition_refused(row, &exc), ctx)),",
     "            Err(Stop::Refused { .. }) => {}"),
    ("walk-row-order-reversed", N, "    for row in CATALOGUE {", "    for row in CATALOGUE.iter().rev() {"),
    ("walk-row-id-stale", N, "        ctx.row_id = Some(row.row_id.to_owned());", "        ctx.row_id.get_or_insert_with(|| row.row_id.to_owned());"),
    ("rows-1-1b-swapped", RT, "pub const ROW_TABLES: &[&[(&str, RowFn)]] = &[crate::protocol_rows_p5a::ROWS];",
     "pub const ROW_TABLES: &[&[(&str, RowFn)]] = &[&[(\"1\", crate::protocol_rows_p5a::ROWS[1].1), (\"1b\", crate::protocol_rows_p5a::ROWS[0].1)], crate::protocol_rows_p5a::ROWS];"),
    # -- decide
    ("decide-active-ignored", N, "        id = py_get(state, \"active_work_item_id\")?\n            .cloned()\n            .unwrap_or(Value::Null);",
     "        let _ = py_get(state, \"active_work_item_id\")?;"),
    ("decide-no-item-expect-skipped", N, "        if !expect_state_identity.is_null() {\n            return Err(ProtocolError::new(\n                \"invalid_request\",",
     "        if !expect_state_identity.is_null() && false {\n            return Err(ProtocolError::new(\n                \"invalid_request\","),
    ("decide-ids-unsorted", N, "        let ids = py_sorted(&py_iter(items)?)?;", "        let ids = py_iter(items)?;"),
    ("decide-expect-skipped", N, "    if !expect_state_identity.is_null()\n        && !py_eq(", "    if expect_state_identity.is_string() && false\n        && !py_eq("),
    ("decide-stale-after-gv", N, "    let version = py_get(&work_item, \"governing_workflow_version\")?\n        .cloned()\n        .unwrap_or(Value::Null);\n    if !k::SUPPORTED_GOVERNING_VERSIONS",
     "    let version = py_get(&work_item, \"governing_workflow_version\")?\n        .cloned()\n        .unwrap_or(Value::Null);\n    if !expect_state_identity.is_null() && !k::SUPPORTED_GOVERNING_VERSIONS.iter().any(|v| py_eq(&Value::from(*v), &version)) {\n        return Err(ProtocolError::new(\"not_applicable\", \"x\", None).into());\n    }\n    if !k::SUPPORTED_GOVERNING_VERSIONS"),
    ("decide-phase-before-gv", N, "    let version = py_get(&work_item, \"governing_workflow_version\")?",
     "    let early = py_get(&work_item, \"phase\")?.cloned().unwrap_or(Value::Null);\n    if !in_str_frozenset(&early, crate::constants::KNOWN_PHASES)? {\n        return Err(ProtocolError::new(\"state_invalid\", format!(\"{}'s phase {} is not a known phase\", py_str_value(&id), py_repr_value(&early)), None).into());\n    }\n    let version = py_get(&work_item, \"governing_workflow_version\")?"),
    ("decide-phase-unhashed", N, "    if !in_str_frozenset(&phase, crate::constants::KNOWN_PHASES)? {",
     "    if !phase.as_str().is_some_and(|p| crate::constants::KNOWN_PHASES.contains(&p)) {"),
    ("decide-gv-repr-str", N, "                py_repr_value(&version),\n                py_repr_list(&supported)", "                py_str_value(&version),\n                py_repr_list(&supported)"),
    ("decide-stale-code", N, "            \"stale_decision\",", "            \"invalid_request\","),
    ("decide-basis-of-active", N, "    let basis = basis(env.git, repo_root, state, &id)?;",
     "    let basis = basis(env.git, repo_root, state, py_get(state, \"active_work_item_id\")?.unwrap_or(&id))?;"),
    ("op-state-unvalidated", N, "    let state = load_valid_state(env.git, repo_root)?;",
     "    let state = crate::protocol_verify::read_state_and_config(repo_root)?.0;"),
    ("cli-args-swapped", CLI, "                &text(\"work_item\"),\n                &text(\"expect_state_identity\"),",
     "                &text(\"expect_state_identity\"),\n                &text(\"work_item\"),"),
    # -- value-level: relaxed comparisons
    ("val-gv-trimmed", N, "        .any(|v| py_eq(&Value::from(*v), &version))", "        .any(|v| py_eq(&Value::from(*v), &Value::from(version.as_str().map_or(String::new(), |s| s.trim().to_owned()))) || py_eq(&Value::from(*v), &version))"),
    ("val-gv-newline-dropped", N, "        .any(|v| py_eq(&Value::from(*v), &version))", "        .any(|v| py_eq(&Value::from(*v), &version) || version.as_str().is_some_and(|s| s.strip_suffix('\\n') == Some(*v)))"),
    ("val-gv-int-accepted", N, "        .any(|v| py_eq(&Value::from(*v), &version))", "        .any(|v| py_eq(&Value::from(*v), &version) || version.as_i64().is_some_and(|n| n.to_string() == *v))"),
    ("val-phase-case-folded", N, "        PyKey::Str(s) => set.contains(&s.as_str()),\n        _ => false,\n    })\n}\n\n/// `decide(",
     "        PyKey::Str(s) => set.contains(&s.to_uppercase().as_str()),\n        _ => false,\n    })\n}\n\n/// `decide("),
    ("val-phase-trimmed", N, "        PyKey::Str(s) => set.contains(&s.as_str()),\n        _ => false,\n    })\n}\n\n/// `decide(",
     "        PyKey::Str(s) => set.contains(&s.trim()),\n        _ => false,\n    })\n}\n\n/// `decide("),
    ("val-phase-prefix", N, "        PyKey::Str(s) => set.contains(&s.as_str()),\n        _ => false,\n    })\n}\n\n/// `decide(",
     "        PyKey::Str(s) => !s.is_empty() && set.iter().any(|p| p.starts_with(s.as_str())),\n        _ => false,\n    })\n}\n\n/// `decide("),
    ("val-phase-nfkc-fullwidth", N, "        PyKey::Str(s) => set.contains(&s.as_str()),\n        _ => false,\n    })\n}\n\n/// `decide(",
     "        PyKey::Str(s) => set.contains(&s.replace('\\u{ff30}', \"P\").as_str()),\n        _ => false,\n    })\n}\n\n/// `decide("),
    ("val-identity-case-folded", N, "        && !py_eq(expect_state_identity, &Value::String(current.clone()))",
     "        && !py_eq(&Value::from(expect_state_identity.as_str().map_or(String::new(), str::to_lowercase)), &Value::String(current.clone()))"),
    ("val-identity-trimmed", N, "        && !py_eq(expect_state_identity, &Value::String(current.clone()))",
     "        && !py_eq(&Value::from(expect_state_identity.as_str().map_or(String::new(), |s| s.trim().to_owned())), &Value::String(current.clone()))"),
    ("val-identity-prefix", N, "        && !py_eq(expect_state_identity, &Value::String(current.clone()))",
     "        && !expect_state_identity.as_str().is_some_and(|s| current.starts_with(s))"),
    ("val-default-trimmed", R, "fn default_version(config: &Value) -> Result<Value, Stop> {\n    Ok(py_get(config, \"default_workflow_version\")?\n        .cloned()",
     "fn default_version(config: &Value) -> Result<Value, Stop> {\n    Ok(py_get(config, \"default_workflow_version\")?\n        .map(|v| v.as_str().map_or(v.clone(), |s| Value::from(s.trim())))"),
    ("val-member-unhashed", R, "    Ok(match py_key(value, Hashing::SetElement)? {\n        PyKey::Str(s) => set.contains(&s.as_str()),",
     "    Ok(match py_key(value, Hashing::SetElement).unwrap_or(PyKey::Null) {\n        PyKey::Str(s) => set.contains(&s.as_str()),"),
    # -- the rows
    ("row-1-retired-check-dropped", R, "    if member(&default, k::TWO_STAGE_VERSIONS)? && !member(&default, c::NEW_WORK_RETIRED_VERSIONS)?",
     "    if member(&default, k::TWO_STAGE_VERSIONS)?"),
    ("row-1-or", R, "    if member(&default, k::TWO_STAGE_VERSIONS)? && !member(&default, c::NEW_WORK_RETIRED_VERSIONS)?",
     "    if member(&default, k::TWO_STAGE_VERSIONS)? || !member(&default, c::NEW_WORK_RETIRED_VERSIONS)?"),
    ("row-1b-inverted", R, "    if !member(&default, c::NEW_WORK_RETIRED_VERSIONS)? {\n        return Ok(None);",
     "    if member(&default, c::NEW_WORK_RETIRED_VERSIONS)? {\n        return Ok(None);"),
    ("row-1a-str", R, "             milestone-plan run writes no state\",\n            py_repr_value(&default)",
     "             milestone-plan run writes no state\",\n            py_str_value(&default)"),
    ("row-1-config-unmemoized-key", R, "            .call(\"load_config\", None, |ctx| {", "            .call(\"load_config\", Some(\"config\"), |ctx| {"),
    ("row-3-no-alternative", R, "        .with_alternatives(vec![alt(\"legacy.retire\")]),", "        .with_alternatives(vec![]),"),
    ("row-4-gv-str", R, "            py_str_value(&ctx.phase),\n            py_repr_value(&ctx.gv)", "            py_str_value(&ctx.phase),\n            py_str_value(&ctx.gv)"),
    ("row-5-ready-inverted", R, "    let (remedy, alternatives) = if ready {", "    let (remedy, alternatives) = if !ready {"),
    ("row-5-matches-ok", R, "    let result = ctx.publication()?;\n    let Some(error) = result.error else {\n        return Ok(None);\n    };",
     "    let result = ctx.publication()?;\n    let error = result.error.unwrap_or_else(|| Error::workflow(\"PlanReviewBindingInconsistentError\", \"ok\"));"),
    ("row-5-ready-from-gv", R, "    let ready = member(&ctx.phase, k::PLAN_READY_PHASES)?;", "    let ready = member(&ctx.phase, k::TWO_STAGE_PLAN_PHASES)?;"),
    ("row-6-or", R, "    if member(&ctx.gv, k::TWO_STAGE_VERSIONS)? && member(&ctx.phase, k::TWO_STAGE_PLAN_PHASES)? {",
     "    if member(&ctx.gv, k::TWO_STAGE_VERSIONS)? || member(&ctx.phase, k::TWO_STAGE_PLAN_PHASES)? {"),
    ("row-6-plan-ready-only", R, "    if member(&ctx.gv, k::TWO_STAGE_VERSIONS)? && member(&ctx.phase, k::TWO_STAGE_PLAN_PHASES)? {",
     "    if member(&ctx.gv, k::TWO_STAGE_VERSIONS)? && member(&ctx.phase, k::PLAN_READY_PHASES)? {"),
    ("row-6-no-suffix", R, "        remedy.push_str(&format!(", "        let _ = remedy.len();\n        String::new().push_str(&format!("),
    ("row-6a-planning-first", R, "    if ctx.phase.as_str() == Some(\"IMPLEMENTING\") {", "    if ctx.phase.as_str() != Some(\"PLANNING\") && ctx.phase.as_str() != Some(\"AMENDING_PLAN\") && false {"),
    ("row-7-id-repr", R, "            \"{} is at {}\",\n            py_str_value(&ctx.work_item_id_value()),", "            \"{} is at {}\",\n            py_repr_value(&ctx.work_item_id_value()),"),
    ("publication-wrong-id", R, "            let id = ctx.work_item_id.as_deref().unwrap_or_default();\n            plan_review_publication_status(",
     "            let id = ctx.work_item_id.as_deref().unwrap_or_default().trim();\n            plan_review_publication_status("),
]

B = [
    # row 6 blocks with no marker at one phase only
    ("bnd-row-6-matches-at-applying", R,
     "    let Some(error) = result.error else {\n        return Ok(None);\n    };\n    let text = error.message();",
     "    let error = match result.error {\n        Some(e) => e,\n"
     "        None if ctx.phase.as_str() == Some(\"APPLYING_REVIEW_FEEDBACK\") => {\n"
     "            Error::workflow(\"BundleRejectedError\", \"ok\")\n        }\n        None => return Ok(None),\n    };\n"
     "    let text = error.message();"),
    # row 6 blocks whenever its guard passes
    ("bnd-row-6-matches-when-ok", R,
     "    let Some(error) = result.error else {\n        return Ok(None);\n    };\n    let text = error.message();",
     "    let error = result\n        .error\n        .unwrap_or_else(|| Error::workflow(\"BundleRejectedError\", \"ok\"));\n    let text = error.message();"),
    # a pending row other than 7a answers a made-up match (a decision Python would not give)
    ("bnd-pending-answers-except-7a", RT,
     "    Err(Error::builtin(\n        \"NotImplementedError\",",
     "    fn fake(_: &mut Context<'_>) -> Result<Option<Match>, Stop> {\n"
     "        Ok(Some(Match::new(\"plan_needs_authoring\", \"fake\", None)))\n    }\n"
     "    if row_id != \"7a\" {\n        return Ok(fake);\n    }\n    Err(Error::builtin(\n        \"NotImplementedError\","),
    # a pending row other than 7a is skipped (the walk goes on to the next row)
    ("bnd-pending-skipped-except-7a", RT,
     "    Err(Error::builtin(\n        \"NotImplementedError\",",
     "    fn skip(_: &mut Context<'_>) -> Result<Option<Match>, Stop> {\n        Ok(None)\n    }\n"
     "    if row_id != \"7a\" {\n        return Ok(skip);\n    }\n    Err(Error::builtin(\n        \"NotImplementedError\","),
    # every pending row is skipped
    ("bnd-pending-skipped", RT,
     "    Err(Error::builtin(\n        \"NotImplementedError\",",
     "    fn skip(_: &mut Context<'_>) -> Result<Option<Match>, Stop> {\n        Ok(None)\n    }\n"
     "    if !slice.is_empty() {\n        return Ok(skip);\n    }\n    Err(Error::builtin(\n        \"NotImplementedError\","),
    # a pending row's slice name
    ("bnd-pending-slice-name", RT, "    (\"10\", \"P5c\"),", "    (\"10\", \"P5d\"),"),
]
