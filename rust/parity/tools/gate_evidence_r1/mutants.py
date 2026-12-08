"""(name, file, old, new) mutants of the slice R1 Rust sources: one text substitution each; the old text
must occur exactly once in the file. `group(name, file)` names the infixes of the case ids that exercise
a mutant (the first word of its name picks them: `fn` the `record_functional_evidence` cases, `pr` the
`record_pr_fact` ones; every case otherwise), against which it is run first."""
D = "rust/crates/workflow-core/src/"
REC = D + "gate_evidence_recorders.rs"
OP = D + "pure_state_ops17.rs"
CL = D + "claims_io.rs"
GE = D + "gate_policy_evidence_git.rs"
SIO = D + "state_io.rs"
PREFIX_CASES = {"fn": ["psr1-functional-"], "pr": ["psr1-pr-fact-"]}


def group(name, rel):
    return PREFIX_CASES.get(name.split("-", 1)[0], [""])


M = [
    # --- the wrapper (gate_evidence_recorders.rs)
    ("rec-refusal-swallowed", REC, "let (new_state, result) = writer(state).map_err(|e| stash.lower(e))?;",
     "let (new_state, result) = writer(state).unwrap_or_else(|_| (state.clone(), Value::Object(Default::default())));"),
    ("rec-refusal-class-lost", REC, "writer(state).map_err(|e| stash.lower(e))?",
     "writer(state).map_err(|_| crate::errors::WorkflowError::builtin(\"RuntimeError\", \"x\"))?"),
    ("rec-fn-record-and-now-swapped", REC,
     "ingest_functional_evidence(cx, repo_root, state, work_item_id, record_value, now)",
     "ingest_functional_evidence(cx, repo_root, state, work_item_id, now, record_value)"),
    ("rec-fn-id-and-now-swapped", REC,
     "ingest_functional_evidence(cx, repo_root, state, work_item_id, record_value, now)",
     "ingest_functional_evidence(cx, repo_root, state, now, record_value, work_item_id)"),
    ("rec-pr-repository-dropped", REC, "            now,\n            repository,\n        )\n",
     "            now,\n            &Value::Null,\n        )\n"),
    ("rec-pr-payload-and-now-swapped", REC, "            payload,\n            now,\n            repository,",
     "            now,\n            payload,\n            repository,"),
    ("rec-pr-id-and-payload-swapped", REC, "            work_item_id,\n            payload,\n            now,",
     "            payload,\n            work_item_id,\n            now,"),
    ("rec-state-not-the-reread-one", REC, "let (new_state, result) = writer(state).map_err(|e| stash.lower(e))?;",
     "let (new_state, result) = writer(&Value::Object(Default::default())).map_err(|e| stash.lower(e))?;"),
    ("rec-git-error-not-carried", REC, ".map_err(|w| stash.raise(w))?;", ".map_err(Error::Workflow)?;"),
    ("rec-result-dropped", REC, "Ok((new_state, result))\n        },", "Ok((new_state, Default::default()))\n        },"),
    # --- the transaction (claims_io.rs)
    ("tx-result-not-captured", CL, "            captured.extend(result);\n            Ok(new_state)\n",
     "            let _ = result;\n            Ok(new_state)\n"),
    ("tx-new-state-not-published", CL, "            captured.extend(result);\n            Ok(new_state)\n",
     "            captured.extend(result);\n            let _ = new_state;\n            Ok(state.clone())\n"),
    # --- the ops (pure_state_ops17.rs)
    ("op-names-swapped", OP, "\"record_functional_evidence\" => false,\n        \"record_pr_fact\" => true,",
     "\"record_functional_evidence\" => true,\n        \"record_pr_fact\" => false,"),
    ("op-setup-skipped", OP, "    run_steps(c.get(None, \"setup\"))?;\n    let mut out", "    let mut out"),
    ("op-then-last-step-dropped", OP, "for n in 0..=then.len() {", "for n in 0..then.len() {"),
    ("op-then-first-call-dropped", OP, "for n in 0..=then.len() {", "for n in 1..=then.len() {"),
    ("op-then-step-setup-skipped", OP, "        run_steps(step.get(\"setup\"))?;\n", ""),
    ("op-then-step-always-first", OP, "step.get(k).unwrap_or(first)", "{ let _ = step; first }"),
    ("op-then-step-last-only", OP, "Some(i) => then[i].as_object()", "Some(_) => then[then.len() - 1].as_object()"),
    ("op-then-repository-from-first", OP, "pick(step, \"repository\", first_repo)", "first_repo"),
    ("op-then-now-from-first", OP, "pick(step, \"now\", first_now)", "first_now"),
    ("op-then-id-from-first", OP, "pick(step, \"work_item_id\", first_id)", "first_id"),
    ("op-then-payload-from-first", OP, "pick(step, payload_key, first_payload)", "first_payload"),
    ("op-payload-key-swapped", OP, "let payload_key = if pr { \"payload\" } else { \"record\" };",
     "let payload_key = if pr { \"record\" } else { \"payload\" };"),
    ("op-repository-default-true", OP, "c.get(None, \"repository\").unwrap_or(&null)",
     "c.get(None, \"repository\").unwrap_or(&Value::Bool(true))"),
    ("op-root-not-normalised", OP, "let root: PathBuf = py_normalize(Path::new(c.string(Some(0), \"repo_root\")?));",
     "let root: PathBuf = Path::new(c.string(Some(0), \"repo_root\")?).to_path_buf();"),
    ("op-entry-result-key", OP, "json!({\"result\": text})", "json!({\"value\": text})"),
    ("op-entry-raised-format", OP, "json!({\"raised\": format!(\"{}: {}\", e.class_name(), e.message())})",
     "json!({\"raised\": format!(\"{}:{}\", e.class_name(), e.message())})"),
    ("op-entry-compact-dump", OP, "Ok(text) => json!({\"result\": text}),", "Ok(_) => json!({\"result\": \"ok\"}),"),
    # --- the ingest writers the wrappers run (gate_policy_evidence_git.rs)
    ("fn-status-not-checked", GE, "    if !c::_FUNCTIONAL_STATUSES\n        .iter()\n        .any(|v| py_eq(&record[\"status\"], &s(v)))\n    {",
     "    if false {"),
    ("fn-head-before-malformed", GE,
     "    let flow_id = match &record[\"flow_id\"] {\n        Value::String(f) if flow_id_matches(f) => f.clone(),",
     "    require_head(cx, repo_root, &record[\"head\"], \"evidence\")?;\n    let flow_id = match &record[\"flow_id\"] {\n        Value::String(f) if flow_id_matches(f) => f.clone(),"),
    ("fn-recorded-at-not-now", GE, "stored.insert(\"recorded_at\".into(), now.clone());",
     "stored.insert(\"recorded_at\".into(), record[\"ran_at\"].clone());"),
    ("fn-flow-written-to-pr-slot", GE, "setitem(&mut evidence[\"functional\"], &flow_id, stored.clone())?;",
     "evidence[\"pr\"] = stored.clone();"),
    ("fn-unknown-work-item-not-refused-first", GE,
     "    let work_item = ev::work_item(state, work_item_id)?;\n    let fields: Vec<String> = c::_FUNCTIONAL_FIELDS",
     "    let work_item = ev::work_item(state, work_item_id).unwrap_or(Value::Null);\n    let fields: Vec<String> = c::_FUNCTIONAL_FIELDS"),
    ("pr-fact-written-to-pr-slot", GE, "    evidence[\"pr_reported\"] = fact.clone();", "    evidence[\"pr\"] = fact.clone();"),
    ("pr-repository-read-before-digest", GE,
     "    let raw = &block[\"raw\"];\n    let digest_ok = match raw {",
     "    let _ = forge::origin_repository(f, repo_root)?;\n    let raw = &block[\"raw\"];\n    let digest_ok = match raw {"),
    ("pr-seq-not-advanced", GE, "    let seq = ev::next_seq(&mut evidence)?;\n    let fact = build_fact(\n        cx,\n        repo_root,\n        work_item_id,\n        &work_item,\n        &derived,\n        FactSource {\n            provenance,\n            repository: &repository,\n            queried_commit: &block[\"queried_commit\"],\n            now,\n            seq,",
     "    let seq = ev::next_seq(&mut evidence)?;\n    let fact = build_fact(\n        cx,\n        repo_root,\n        work_item_id,\n        &work_item,\n        &derived,\n        FactSource {\n            provenance,\n            repository: &repository,\n            queried_commit: &block[\"queried_commit\"],\n            now,\n            seq: Value::from(1),"),
    ("pr-head-not-checked", GE, "    check_fact_head(cx, repo_root, &derived)?;\n    let mut evidence = ev::gate_evidence_of(&work_item)?;\n    let provenance = obj(vec![\n        (\"source\", s(c::SOURCE_ORCHESTRATOR_FORGE)),",
     "    let mut evidence = ev::gate_evidence_of(&work_item)?;\n    let provenance = obj(vec![\n        (\"source\", s(c::SOURCE_ORCHESTRATOR_FORGE)),"),
    ("pr-falsy-repository-not-origin", GE, "    let repository = if py_truthy(repository) {", "    let repository = if !repository.is_null() {"),
    # --- found missing by the cross-review of the slice (#378): the checks the writers hold
    ("req-head-resolving-to-another-commit-accepted", GE,
     "            head_commit(cx, repo_root, head)?.as_deref() == Some(t.as_str())",
     "            head_commit(cx, repo_root, head)?.is_some()"),
    ("pr-head-of-a-merged-pull-request-not-checked", GE,
     "    if !head.is_null() {\n        require_head(cx, repo_root, head, \"pr\")?;",
     "    if !head.is_null() && derived.get(\"state\").and_then(Value::as_str) != Some(\"merged\") {\n        require_head(cx, repo_root, head, \"pr\")?;"),
    ("pr-explicit-repository-ignored-when-origin-exists", GE,
     "    let repository = if py_truthy(repository) {\n        repository.clone()",
     "    let repository = if py_truthy(repository) {\n        forge::origin_repository(f, repo_root).map(Value::String).unwrap_or_else(|_| repository.clone())"),
    ("pr-raw-digest-of-trimmed-text", GE,
     "            &Value::String(sha256_hex(text.as_bytes())),",
     "            &Value::String(sha256_hex(text.trim_end().as_bytes())),"),
    # --- the wrapper and the transaction under a git error and the other refusal paths
    ("rec-git-error-carried-but-state-published", REC,
     "let (new_state, result) = writer(state).map_err(|e| stash.lower(e))?;",
     "let (new_state, result) = match writer(state) { Ok(v) => v, Err(crate::wferr::Error::Workflow(w)) => return Err(w), Err(git) => { let mut marked = state.clone(); marked[\"git_error\"] = Value::Bool(true); let _ = stash.lower(git); (marked, Value::Object(Default::default())) } };"),
    ("tx-pin-check-dropped", SIO,
     "            assert_technical_review_block_pins_monotonic(&state, &new_state)?;\n            if let Some(hook) = before_publish.take() {",
     "            if let Some(hook) = before_publish.take() {"),
    ("tx-publish-before-pin-check", SIO,
     "            assert_technical_review_block_pins_monotonic(&state, &new_state)?;\n            if let Some(hook) = before_publish.take() {\n                hook(&new_state)?;\n            }\n            publish_state_file(&full_path, &new_state, temp)?;",
     "            publish_state_file(&full_path, &new_state, temp)?;\n            assert_technical_review_block_pins_monotonic(&state, &new_state)?;\n            if let Some(hook) = before_publish.take() {\n                hook(&new_state)?;\n            }"),
    ("tx-unchanged-state-not-republished", SIO,
     "            publish_state_file(&full_path, &new_state, temp)?;\n            Ok(new_state)",
     "            if new_state != state {\n                publish_state_file(&full_path, &new_state, temp)?;\n            }\n            Ok(new_state)"),
    ("tx-lock-follows-a-symlink", SIO,
     "    let file = open_lock_file(&full, true)?;\n    registry().state_locks.insert(key.clone());",
     "    let file = open_lock_file(&full, false)?;\n    registry().state_locks.insert(key.clone());"),
]
