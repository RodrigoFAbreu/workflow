"""Single-edit Rust mutants and their preferred witness case name fragments.

Most edit the rows (`protocol_rows_p5f.rs`). The value-level mutants (`val-*`) also edit the
callees and the shared code these rows read: the marker match of
`assert_functional_review_not_already_consumed` (`fingerprint_git.rs`), the feedback layout read
(`fingerprint_io.rs`), the checkpoint status test (`pure_state/checkpoint.rs`), the decision
snapshot (`protocol_next.rs`) and slice P5c's `policy_object` (`protocol_rows_p5c.rs`)."""
import re
from dataclasses import dataclass

ROWS = "crates/workflow-core/src/protocol_rows_p5f.rs"
P5C = "crates/workflow-core/src/protocol_rows_p5c.rs"
FG = "crates/workflow-core/src/fingerprint_git.rs"
FIO = "crates/workflow-core/src/fingerprint_io.rs"
CK = "crates/workflow-core/src/pure_state/checkpoint.rs"
NX = "crates/workflow-core/src/protocol_next.rs"
WF = "crates/workflow-core/src/wferr.rs"
ER = "crates/workflow-core/src/errors.rs"
JS = "crates/workflow-core/src/json.rs"
GPE = "crates/workflow-core/src/gate_policy_evidence_git.rs"
ITEM_ID = 'ctx.work_item.get("work_item_id").unwrap_or(&Value::Null)'


@dataclass(frozen=True)
class Mutant:
    name: str
    where: str
    old: str
    new: str
    witnesses: tuple[str, ...]
    path: str = ROWS
    extra: tuple[tuple[str, str], ...] = ()  # further edits of the same file, each unique in it


MUTANTS = [
    Mutant("checklist-absent-passes", "row_37", "!evidence.is_null()", "evidence.is_null()", ("pair-afr",)),
    Mutant("checklist-ignore-working-copy", "row_37",
           'worktree_blob(ctx, FUNCTIONAL_CHECKLIST_PATH)?.as_deref() == evidence["blob"].as_str()',
           '{ let _ = worktree_blob(ctx, FUNCTIONAL_CHECKLIST_PATH)?; true }', ("checklist-",)),
    Mutant("checklist-hash-checks-status", "worktree_blob", "check: false,", "check: true,", ("hash-failure",)),
    Mutant("findings-requires-no-file", "row_38", "if !py_is_file", "if py_is_file", ("findings-",)),
    Mutant("findings-consumed-matches", "row_38", "if !result.ok()", "if result.ok()", ("findings-",)),
    Mutant("registry-read-guard-inverted", "row_38a", "else {\n        return Ok(None);",
           'else {\n        return Ok(Some(Match::new("registry_unreadable", "guard", None)));', ("pair-afr",)),
    Mutant("registry-drift-generic-remedy", "row_38a", '== "StalePlanApprovalRegistryReadError"',
           '== "RegistryCoverageError"', ("registry-plan-drift",)),
    Mutant("registry-v1-terminal-inverted", "row_38b", "if py_truthy(&completion[0])",
           "if !py_truthy(&completion[0])", ("pair-afr-1-",)),
    Mutant("registry-two-stage-terminal-inverted", "row_38c", "if py_truthy(&completion[0])",
           "if !py_truthy(&completion[0])", ("row-38c",)),
    Mutant("registry-two-stage-omit-resume", "row_38c", 'Some("implementation.resume")', "None", ("row-38c",)),
    Mutant("pr-retired-fallthrough-inverted", "row_38d", "if is_retired_legacy_item", "if !is_retired_legacy_item",
           ("pr-retired", "pair-complete")),
    Mutant("pr-require-both-slots", "row_38d", 'is_null() && evidence["pr_reported"].is_null()',
           'is_null() || evidence["pr_reported"].is_null()', ("pair-complete", "both-causes")),
    Mutant("pr-ignore-query", "row_38d", "if py_truthy(&query.value)", "if !py_truthy(&query.value)", ("pair-complete",)),
    Mutant("pr-no-keys-is-actionable", "row_38d", "if keys.is_empty()", "if !keys.is_empty()", ("both-causes", "fresh-pr")),
    Mutant("policy-lowering-omitted", "policy_object", "if py_truthy(&lowering)",
           "if !py_truthy(&lowering)", ("pr-adopted-disabled",), P5C),
    Mutant("acceptance-mode-inverted", "acceptance_automatic", '!= "automatic"', '== "automatic"', ("pair-afr",)),
    Mutant("functional-ignore-base", "row_38e", "!acceptance.base_ok()? || ", "", ("functional-stale-", "functional-no-anchor")),
    Mutant("functional-ignore-already-passed", "row_38e", "met(functional) || ",
           "", ("fresh-pr", "no-pr", "pending-approval")),
    Mutant("functional-ignore-obtainability", "row_38e", ' || !acceptance.obtainable("functional_evidence")',
           "", ("functional-failed", "row-38i")),
    Mutant("pr-evidence-ignore-pending-query", "row_38f", "        || acceptance.pending_query()\n",
           "", ("acceptance-no-pr", "pr-adopted-disabled-report-newer")),
    Mutant("pr-evidence-ignore-flow", "row_38f", '        || !met(acceptance.required("functional_flows_passed")?)\n',
           "", ("acceptance-failed-with-pending-checks", "failed-flow-needs-approval")),
    Mutant("pr-evidence-ignore-obtainability", "row_38f", '        || !acceptance.obtainable("pr_review_result")\n',
           "", ("closed-pr", "merged-pr", "applied-key", "pr-adopted-disabled-red")),
    Mutant("pr-evidence-match-without-unmet", "row_38f", "if wanted.is_empty()", "if !wanted.is_empty()",
           ("row-38f", "pending-approval")),
    Mutant("pr-approval-skip-policy", "row_38g", 'if !requires_pr_approved(&ctx.effective()?)? || !stored_pr_not_pending(ctx)?',
           'if { let _ = requires_pr_approved(&ctx.effective()?)?; !stored_pr_not_pending(ctx)? }',
           ("acceptance-human-no-setting-with-pr",)),
    Mutant("pr-approval-skip-stored", "row_38g", ' || !stored_pr_not_pending(ctx)?',
           ' || { let _ = stored_pr_not_pending(ctx)?; false }', ("acceptance-human-no-stored", "acceptance-human-newer")),
    Mutant("pr-approval-human-inverted", "row_38g", '== "human"', '!= "human"', ("human-pr", "pending-approval")),
    Mutant("pr-approval-human-ignores-met", "row_38g", "if unmet.is_empty()", "if !unmet.is_empty()",
           ("human-pr", "acceptance-human-approved")),
    Mutant("pr-approval-ignore-obtainability", "row_38g", '        || !acceptance.obtainable("pr_review_result")\n',
           "", ("closed-pr-needs-approval",)),
    Mutant("validation-ignore-after-query", "row_38h",
           '\n        || py_truthy(&acceptance.evaluation["satisfiable_after_query"])', "",
           ("acceptance-no-pr", "pr-adopted-disabled-report-newer")),
    Mutant("validation-ignore-satisfiable", "row_38h",
           'py_truthy(&acceptance.evaluation["satisfiable"])\n        || ', "", ("row-38h",)),
    Mutant("validation-drop-query-suffix", "row_38h", '"; the act queries GitHub itself first"', '""',
           ("acceptance-no-pr", "pr-adopted-disabled-report-newer")),
    Mutant("blocked-unmet-includes-met", "unmet_text", "        .filter(|r| !met(r))\n", "",
           ("row-38i", "pr-adopted-disabled-red")),
    Mutant("human-offer-advisory-first", "row_39", 'Some("milestone.accept")', 'None', ("row-39",)),
    Mutant("complete-omit-id", "row_40", 'format!("{id} is MILESTONE_COMPLETE")',
           'format!("MILESTONE_COMPLETE ({id})")', ("row-40",)),
    Mutant("val-checklist-fold-blob-case", "row_37", 'evidence["blob"].as_str()',
           'evidence["blob"].as_str().map(str::to_ascii_lowercase).as_deref()', ("checklist-false-blob",)),
    Mutant("val-checklist-trim-revision", "row_37", '"HEAD",\n                    revision,',
           '"HEAD",\n                    &revision.as_str().map_or_else(|| revision.clone(), |s| Value::from(s.trim())),',
           ("checklist-revision-text-space",)),
    Mutant("val-findings-wrong-spelling", "row_38", "Path::new(FUNCTIONAL_REVIEW_FILE)",
           'Path::new(if FUNCTIONAL_REVIEW_FILE.ends_with(".md") { "functional_review.md" } else { FUNCTIONAL_REVIEW_FILE })',
           ("row-38",)),
    Mutant("val-outstanding-as-terminal", "row_38c", "completion[0]", "completion[1]", ("row-38c", "row-39")),
    Mutant("val-outstanding-text-index", "row_38b", "&completion[1]", "&completion[0]", ("row-38b",)),
    Mutant("val-pr-causes-separator", "row_38d", '.join(", ")', '.join("; ")', ("both-causes",)),
    Mutant("val-pending-sequence-greater-equal", "stored_pr_not_pending",
           '!py_gt(\n                &py_getitem(reported, &Value::from("ingest_seq"))?,\n                &py_getitem(fact, &Value::from("ingest_seq"))?,',
           'py_gt(\n                &py_getitem(fact, &Value::from("ingest_seq"))?,\n                &py_getitem(reported, &Value::from("ingest_seq"))?,', ("acceptance-human-fresh", "acceptance-human-same-seq")),
    Mutant("val-functional-kind", "row_38e", 'Some("functional_evidence")', 'Some("Functional_Evidence")',
           ("row-38e",)),
    Mutant("val-acceptance-policy-mode", "row_38g", '), "human", Some("pr_review_result")', '), "automatic", Some("pr_review_result")',
           ("human-pr",)),
    # -- the files and values the rows read
    Mutant("val-checklist-empty-as-absent", "worktree_blob",
           "if !py_is_file(&py_join(ctx.repo_root, Path::new(rel_path))) {",
           "if !py_is_file(&py_join(ctx.repo_root, Path::new(rel_path)))\n"
           "        || std::fs::metadata(ctx.repo_root.join(rel_path)).map_or(true, |m| m.len() == 0)\n    {",
           ("checklist-empty-committed",)),
    Mutant("val-findings-empty-as-absent", "row_38", "if !py_is_file(&py_join(ctx.repo_root, &path)) {",
           "if !py_is_file(&py_join(ctx.repo_root, &path))\n"
           "        || std::fs::metadata(ctx.repo_root.join(&path)).map_or(true, |m| m.len() == 0)\n    {",
           ("findings-empty",)),
    Mutant("val-findings-id-from-item-field", "row_38", "            let id = ctx.resolver_id()?;",
           '            let id = ctx.work_item.get("work_item_id").and_then(Value::as_str).unwrap_or_default();',
           ("findings-item-id-field-other",)),
    Mutant("val-complete-id-from-item-field", "row_40", "let id = py_str_value(&ctx.work_item_id_value());",
           f"let id = py_str_value({ITEM_ID});", ("complete-item-id-field-other",)),
    Mutant("val-layout-by-item-field", "resolve_feedback_layout", ".and_then(|w| w.get(work_item_id))",
           '.and_then(|w| w.values().find(|e| e.get("work_item_id").and_then(Value::as_str) == Some(work_item_id)))',
           ("findings-disk-id-field-other",), FIO),
    Mutant("val-marker-empty-matches", "assert_functional_review_not_already_consumed",
           "if !recorded.is_empty() && recorded == current {", "if recorded.is_empty() || recorded == current {",
           ("findings-consumed-empty",), FG),
    Mutant("val-marker-case-folded", "assert_functional_review_not_already_consumed",
           "if !recorded.is_empty() && recorded == current {",
           "if !recorded.is_empty() && recorded.eq_ignore_ascii_case(&current) {",
           ("findings-consumed-uppercase",), FG),
    Mutant("val-marker-prefix", "assert_functional_review_not_already_consumed",
           "if !recorded.is_empty() && recorded == current {",
           "if !recorded.is_empty() && current.starts_with(&recorded) {", ("findings-consumed-prefix",), FG),
    Mutant("val-marker-unstripped", "assert_functional_review_not_already_consumed",
           "Ok(text) => py_strip(&text).to_owned(),", "Ok(text) => text,",
           ("findings-consumed-crlf", "findings-consumed-cr", "findings-consumed-padding"), FG),
    Mutant("val-marker-strips-bom", "assert_functional_review_not_already_consumed",
           "Ok(text) => py_strip(&text).to_owned(),",
           "Ok(text) => py_strip(text.trim_start_matches('\\u{feff}')).to_owned(),",
           ("findings-consumed-bom",), FG),
    Mutant("val-status-case-folded", "select_next_checkpoint",
           'if py_get(entry, "status")?.and_then(Value::as_str) == Some("COMPLETE") {',
           'if py_get(entry, "status")?.and_then(Value::as_str).map(str::to_ascii_uppercase).as_deref() == Some("COMPLETE") {',
           ("registry-status-lowercase",), CK),
    Mutant("val-status-trimmed", "select_next_checkpoint",
           'if py_get(entry, "status")?.and_then(Value::as_str) == Some("COMPLETE") {',
           'if py_get(entry, "status")?.and_then(Value::as_str).map(str::trim) == Some("COMPLETE") {',
           ("registry-status-padded",), CK),
    Mutant("val-snapshot-reads-own-registry", "snapshot", 'ctx.memo_value("registry_completion_status", None)',
           'ctx.memo_value("resolve_own_registry_completion_status", None)', ("pair-afr",), NX),
    Mutant("val-38d-yields-to-completion", "row_38d", "    if is_retired_legacy_item(&ctx.work_item) {",
           '    if ctx.phase.as_str() == Some("MILESTONE_COMPLETE") || is_retired_legacy_item(&ctx.work_item) {',
           ("pair-complete", "complete")),
    Mutant("val-acceptance-missing-requirement-unmet", "required",
           '        self.requirement(id)\n            .ok_or_else(|| Error::builtin("KeyError", py_repr_str(id)).into())',
           "        Ok(self.requirement(id).unwrap_or(&Value::Null))", ("row-38e", "row-38f")),
    # -- the cross-review's mutants (PR #392): the typed matcher, the three re-raise sites, the rows
    Mutant("wf-never", None, "Error::Workflow(e) => e.is_domain_refusal(),",
           "Error::Workflow(e) => e.is_domain_refusal() && false,", ("divergence",), WF),
    Mutant("wf-any-valueerror", None, "    pub fn is_parity_domain_refusal(&self) -> bool {\n        match self {",
           '    pub fn is_parity_domain_refusal(&self) -> bool {\n        if self.class_name() == "ValueError" {\n'
           '            return true;\n        }\n        match self {',
           ("flow-head-nul", "base-commit-nul"), WF),
    Mutant("wf-any-class", None, "Error::Workflow(e) => e.is_domain_refusal(),", "Error::Workflow(_) => true,",
           ("registry-missing", "flow-head-nul"), WF),
    Mutant("wf-loads-unmarked", None, 'LoadsError::OutOfDomain(m) => Self::domain_refusal("", m.clone()),',
           'LoadsError::OutOfDomain(m) => Self::builtin("ValueError", m.clone()),', ("divergence",), ER),
    Mutant("wf-json-unmarked", None, "Some(decision) => Self::domain_refusal(decision, e.to_string()),",
           'Some(_) => Self::builtin("ValueError", e.to_string()),', ("divergence",), ER),
    Mutant("wf-attr-test-dropped", None, "        self.attr(DOMAIN_REFUSAL).is_some()",
           '        self.class == "ValueError" && self.message.contains("parity domain (D-0")', ("bytes-surrogate",), ER),
    Mutant("wf-drop-d008", None, 'JsonError::NestingTooDeep => Some("D-008"),', "JsonError::NestingTooDeep => None,",
           ("nesting-128",), JS),
    # over-catch: the mark on an exception Python's `except Exception` swallows too
    Mutant("dm-decode-marked", None, 'LoadsError::Decode(m) => Self::builtin("JSONDecodeError", m.clone()),',
           'LoadsError::Decode(m) => {\n                let mut x = Self::builtin("JSONDecodeError", m.clone());\n'
           '                x.set_attr(DOMAIN_REFUSAL, Attr::Str(String::new()));\n                x\n            }',
           ("control-artifacts-invalid-json",), ER),
    Mutant("dm-value-marked", None, 'LoadsError::Value(m) => Self::builtin("ValueError", m.clone()),',
           'LoadsError::Value(m) => Self::domain_refusal("", m.clone()),', ("int-4301-digits",), ER),
    Mutant("dm-any-attr", None, "        self.attr(DOMAIN_REFUSAL).is_some()", "        !self.attrs.is_empty()",
           ("control-artifacts-invalid-utf8",), ER),
    Mutant("rr-registry-dropped", None,
           "        // a refusal of the port's JSON domain is no Python exception: it fails closed\n        Err(e) if e.is_parity_domain_refusal() => return Err(e),\n",
           "", ("registry-float", "registry-nesting"), GPE),
    Mutant("rr-registry-all", None,
           "        // a refusal of the port's JSON domain is no Python exception: it fails closed\n        Err(e) if e.is_parity_domain_refusal() => return Err(e),\n",
           "        Err(e) => return Err(e),\n", ("registry-missing",), GPE),
    Mutant("rr-registry-met", None,
           "        // a refusal of the port's JSON domain is no Python exception: it fails closed\n        Err(e) if e.is_parity_domain_refusal() => return Err(e),\n",
           '        Err(e) if e.is_parity_domain_refusal() => req("checkpoints_complete", true, '
           '"every checkpoint of the item\'s own registry is COMPLETE".to_owned()),\n',
           ("registry-float", "registry-nesting"), GPE),
    Mutant("rr-registry-after-approval", None,
           "    let mut requirements = vec![acceptance_registry_requirement(cx, repo_root, work_item)?];",
           "    let registry_req = acceptance_registry_requirement(cx, repo_root, work_item);\n"
           "    let mut requirements = Vec::new();", ("registry-",), GPE,
           (("    let approval = get(work_item, \"technical_approval\")?;\n    requirements.push(req(",
             "    requirements.push(registry_req?);\n    let approval = get(work_item, \"technical_approval\")?;\n"
             "    requirements.push(req("),)),
    # the identity site: reachable with the item's field another id than its state key
    Mutant("rr-identity-dropped", None, "            Err(e) if e.is_parity_domain_refusal() => return Err(e),\n            Err(_) => None,",
           "            Err(_) => None,", ("identity-site",), GPE),
    Mutant("rr-identity-all", None, "            Err(e) if e.is_parity_domain_refusal() => return Err(e),\n            Err(_) => None,",
           "            Err(e) => return Err(e),", ("flow-head-nul",), GPE),
    Mutant("rr-identity-anchor", None, "            Err(e) if e.is_parity_domain_refusal() => return Err(e),\n            Err(_) => None,",
           '            Err(e) if e.is_parity_domain_refusal() => anchor["identity"].as_str().map(str::to_owned),\n'
           "            Err(_) => None,", ("identity-site",), GPE),
    Mutant("rr-approval-dropped", None, "        Err(e) if e.is_parity_domain_refusal() => return Err(e),\n        Err(_) => false,", "        Err(_) => false,",
           ("artifacts-",), GPE),
    Mutant("rr-approval-all", None, "        Err(e) if e.is_parity_domain_refusal() => return Err(e),\n        Err(_) => false,", "        Err(e) => return Err(e),",
           ("base-commit-nul",), GPE),
    Mutant("rr-approval-true", None, "        Err(e) if e.is_parity_domain_refusal() => return Err(e),\n        Err(_) => false,",
           "        Err(e) if e.is_parity_domain_refusal() => true,\n        Err(_) => false,", ("artifacts-",), GPE),
    Mutant("r37-blob-vs-commit", "row_37", '.as_deref() == evidence["blob"].as_str()',
           '.as_deref() == evidence["commit_sha"].as_str()', ("checklist-",)),
    Mutant("r37-plan-revision", "row_37", 'py_get(&ctx.work_item, "implementation_revision")',
           'py_get(&ctx.work_item, "plan_revision")', ("checklist-revision",)),
    Mutant("r37-unstripped-blob", "worktree_blob", "Ok((output.returncode == 0).then(|| py_strip(&text).to_owned()))",
           "Ok((output.returncode == 0).then(|| text.clone()))", ("pair-afr",)),
    Mutant("r37-head-is-base", "row_37", '                    &base,\n                    "HEAD",',
           '                    &base,\n                    &base,', ("pair-afr",)),
    Mutant("r37-no-filters", "worktree_blob", '["git", "hash-object", "--", rel_path]',
           '["git", "hash-object", "--no-filters", "--", rel_path]', ("checklist-filter-normalizes",)),
    Mutant("r37-file-nofollow", "worktree_blob", "    if !py_is_file(&py_join(ctx.repo_root, Path::new(rel_path))) {",
           "    if !std::fs::symlink_metadata(py_join(ctx.repo_root, Path::new(rel_path))).is_ok_and(|m| m.is_file()) {",
           ("checklist-symlink",)),
    Mutant("r38-exists-not-file", "row_38", "if !py_is_file(&py_join(ctx.repo_root, &path)) {",
           "if !py_join(ctx.repo_root, &path).exists() {", ("findings-directory",)),
    Mutant("r38-file-nofollow", "row_38", "if !py_is_file(&py_join(ctx.repo_root, &path)) {",
           "if !std::fs::symlink_metadata(py_join(ctx.repo_root, &path)).is_ok_and(|m| m.is_file()) {",
           ("findings-symlink",)),
    Mutant("r38a-remedy-repr", "row_38a", "                py_str_value(path)\n",
           "                crate::pyfmt::py_repr_value(path)\n", ("registry-path",)),
    Mutant("r38a-drift-no-error-text", "row_38a", "                error.message()\n", "                error.class_name()\n",
           ("registry-plan-drift",)),
    Mutant("r38a-registry-path-from-key", "row_38a", 'py_get(&ctx.work_item, "registry_path")',
           'py_get(&ctx.work_item, "mapping_path")', ("registry-path",)),
    Mutant("r38b-outstanding-repr", "row_38b", "    let outstanding = py_str_value(&completion[1]);",
           "    let outstanding = crate::pyfmt::py_repr_value(&completion[1]);", ("row-38b",)),
    Mutant("r38c-id-from-field", "row_38c", "    let id = py_str_value(&ctx.work_item_id_value());",
           "    let id = py_str_value(ctx.work_item.get(\"work_item_id\").unwrap_or(&Value::Null));", ("id-field-other-row-38c",)),
    Mutant("r38d-causes-unsorted", "row_38d", ".collect::<BTreeSet<_>>()", ".collect::<Vec<_>>()", ("both-causes",)),
    Mutant("r38d-policy-human", "row_38d", 'ctx.policy_object("pr_review", "automatic")',
           'ctx.policy_object("pr_review", "human")', ("pair-complete",)),
    Mutant("r38g-reported-null-pending", "stored_pr_not_pending", "        && (reported.is_null()\n",
           "        && (!reported.is_null()\n", ("acceptance-human",)),
    Mutant("r38e-obtainable-pr", "row_38e", '!acceptance.obtainable("functional_evidence")',
           '!acceptance.obtainable("pr_review_result")', ("row-38e",)),
    Mutant("r38f-drop-ci", "row_38f", '["pr_fact_current", "ci_green"]', '["pr_fact_current"]', ("ci-pending",)),
    Mutant("r38f-order-swapped", "row_38f", '["pr_fact_current", "ci_green"]', '["ci_green", "pr_fact_current"]',
           ("acceptance-no-open-pr", "acceptance-missing-pr")),
    Mutant("r38g-approved-inverted", "row_38g", "    if met(approved)\n", "    if !met(approved)\n", ("approval",)),
    Mutant("r38g-human-id-from-field", "row_38g", "        let id = py_str_value(&ctx.work_item_id_value());",
           "        let id = py_str_value(ctx.work_item.get(\"work_item_id\").unwrap_or(&Value::Null));", ("id-field-other-row-38g-human",)),
    Mutant("r38h-suffix-inverted", "row_38h", "    let suffix = if acceptance.pending_query() {",
           "    let suffix = if !acceptance.pending_query() {", ("row-38h",)),
    Mutant("r38h-after-query-only-if-pending", "row_38h",
           '        || py_truthy(&acceptance.evaluation["satisfiable_after_query"]))',
           '        || (acceptance.pending_query() && py_truthy(&acceptance.evaluation["satisfiable_after_query"])))',
           ("row-38h",)),
    Mutant("r38i-id-from-field", "row_38i", "    let id = py_str_value(&ctx.work_item_id_value());",
           "    let id = py_str_value(ctx.work_item.get(\"work_item_id\").unwrap_or(&Value::Null));", ("id-field-other",)),
    Mutant("pr-remedy-id-from-field", "pr_external_remedy", "    let id = py_str_value(&ctx.work_item_id_value());",
           "    let id = py_str_value(ctx.work_item.get(\"work_item_id\").unwrap_or(&Value::Null));", ("id-field-other",)),
    Mutant("req-first-not-last", "requirement", "            .iter()\n            .rev()\n",
           "            .iter()\n", ("pair-afr",)),
    Mutant("base-ok-or", "base_ok", "            && met(", "            || met(", ("functional-",)),
    Mutant("r39-alternatives-swapped", None, '["functional.apply_findings", "functional.review.advisory"]',
           '["functional.review.advisory", "functional.apply_findings"]', ("row-39",)),
    Mutant("met-truthy-strict", "met", '    py_truthy(&requirement["met"])', '    requirement["met"] == Value::Bool(true)',
           ("row-38i",)),
]

# The earlier automatic evaluator derives functional obtainability only with
# a current technical approval, after the registry guard let the walk pass.
# Any false "met" with functional evidence obtainable already has base_ok.
# Likewise, the evaluator sets functional obtainability only for an unmet
# functional requirement, so testing "met" separately is redundant.
#
# `required` raises `KeyError` only when `evaluate_gate`, which reads the policy itself, evaluates
# a human gate after `gate_mode` found it automatic. Both read the same working tree, history and
# state argument, so on a stable repository the two agree, and an automatic acceptance evaluation
# always carries `checkpoints_complete`, `technical_approval_current` and
# `functional_flows_passed`: no case can reach the missing requirement.
#
# The cross-review's, by the same arguments where they apply:
# - `wf-json-unmarked`, `wf-drop-d008`: the three re-raise sites reach the readers only (a refusal
#   arrives as `LoadsError`), and the identity's canonical projection has a fixed depth, so no
#   writer refusal reaches them; a refusal of the writers elsewhere is not swallowed.
# - `r38d-causes-unsorted`: `actionable_pr_keys` emits distinct causes already sorted.
# - `req-first-not-last`: requirement ids are unique in an evaluation.
# - `base-ok-or`: as `functional-ignore-base`.
# - `met-truthy-strict`: `met` is always a `bool` (`_req` coerces it).
# - `r38h-after-query-only-if-pending`: `satisfiable_after_query` implies `pending_query`.
# - `pr-remedy-id-from-field`: rows 38f and 38g automatic, which name this remedy, need
#   `functional_flows_passed` met. With the item's field another id than its state key, a flow is
#   current only if its identity under the key equals the anchor's, while a current approval needs
#   the identity under the field; the two projections differ in `work_item_id`, so both cannot
#   hold, and with the field equal to the key the mutant changes nothing.
#
# Not equivalent, and accepted: `rr-registry-after-approval` changes which refusal is raised when
# both the registry and the declarations refuse with different texts (a registry float and
# declarations nested 1,001 levels, say). Both answers fail closed where Python answers, and the
# order matters only between two refusals of the port's domain, so it is not pinned.
ACCEPTED = {"rr-registry-after-approval"}
EQUIVALENT = {"functional-ignore-base", "functional-ignore-already-passed",
              "val-acceptance-missing-requirement-unmet", "wf-json-unmarked", "wf-drop-d008",
              "r38d-causes-unsorted",
              "req-first-not-last", "base-ok-or", "met-truthy-strict", "r38h-after-query-only-if-pending",
              "pr-remedy-id-from-field"}


def mutate(source, mutant):
    """Apply the edit inside `fn <where>` (the whole file when `where` is None), then `extra`."""
    if mutant.where is None:
        start, end = 0, len(source)
    else:
        start = re.search(rf"fn {mutant.where}[(<]", source).start()
        end = source.find("\n}", start)
    old_body = source[start:end]
    assert old_body.count(mutant.old) == 1, (mutant.name, old_body.count(mutant.old))
    out = source[:start] + old_body.replace(mutant.old, mutant.new) + source[end:]
    for old, new in mutant.extra:
        assert out.count(old) == 1, (mutant.name, old)
        out = out.replace(old, new)
    return out
