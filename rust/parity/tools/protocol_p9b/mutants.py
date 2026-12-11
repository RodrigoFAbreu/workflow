"""Single-edit value-level mutants of existing Rust code P9b's states reach, each with the case
name fragments run first (run_mutants.py falls back to every case when they all pass).

Groups: the gate-policy file's presence, validity and adoption (`effective_policy`,
`read_policy_file`, `verify_check`); the declaration's classification (`classify_path`,
`classify_path_implementation_stage`, `validate_exclusion_prefixes`): the legacy declaration,
the prefix and the exact path; the withdrawal routes (the unmet-requirement remedies of rows
14b/28b, the publication record status); the 38e -> 38h -> 38d chain (rows 38d, 38e, 38h and the
evidence they read); and the item id read from the item's field instead of the state key.
`EQUIVALENT` holds the mutants no state can kill, each with its argument (docs/protocol/p9b.md)."""
import re
from dataclasses import dataclass

GPH = "crates/workflow-core/src/gate_policy_history.rs"
FPR = "crates/workflow-core/src/fingerprint.rs"
P5C = "crates/workflow-core/src/protocol_rows_p5c.rs"
P5E = "crates/workflow-core/src/protocol_rows_p5e.rs"
P5F = "crates/workflow-core/src/protocol_rows_p5f.rs"
GPE = "crates/workflow-core/src/gate_policy_evidence.rs"
GPEG = "crates/workflow-core/src/gate_policy_evidence_git.rs"
RB = "crates/workflow-core/src/pure_state/review_bundles.rs"
ITEM_FIELD = 'ctx.work_item.get("work_item_id").unwrap_or(&Value::Null)'


@dataclass(frozen=True)
class Mutant:
    name: str
    path: str
    where: str | None
    old: str
    new: str
    witnesses: tuple[str, ...]


MUTANTS = [
    # -- the policy file: presence, validity, adoption --------------------------------------
    Mutant("gp-adopted-base-inverted", GPH, "effective_policy", "adopted_resolved(&adoption)?.is_some()",
           "adopted_resolved(&adoption)?.is_none()", ("adopted-",)),
    Mutant("gp-file-equals-base-inverted", GPH, "effective_policy", "if py_eq(resolved, &base) && !floor_stricter",
           "if !py_eq(resolved, &base) && !floor_stricter", ("matrix-human-",)),
    Mutant("gp-invalid-as-base", GPH, "effective_policy", '"invalid".into()', "base_source.into()",
           ("verifyfile-invalid",)),
    Mutant("gp-floor-never-stricter", GPH, "effective_policy",
           "Some(f) => !gp::tightened_fields(&base, f)?.is_empty(),", "Some(_) => false,", ("adopted-", "verify")),
    Mutant("gp-file-never-present", GPH, "effective_policy", 'let present = file_info["present"] == Value::Bool(true);',
           "let present = false;", ("verifyfile-invalid",)),
    Mutant("gp-present-is-valid", GPH, "effective_policy", 'let valid = file_info["valid"] == Value::Bool(true);',
           'let valid = file_info["present"] == Value::Bool(true);', ("verifyfile-invalid",)),
    Mutant("rp-regular-file-absent", GPH, "read_policy_file", "if !py_is_symlink(&path) && !py_exists(&path) {",
           "if !py_is_symlink(&path) && py_exists(&path) {", ("matrix-human-",)),
    Mutant("vc-invalid-file-passes", GPH, "verify_check", 'if present && file_info["valid"] != Value::Bool(true) {',
           'if present && file_info["valid"] == Value::Bool(true) {', ("verifyfile-",)),
    Mutant("vc-tightened-no-warning", GPH, "verify_check", '"file_tightened" => warns.push(',
           '"file-tightened" => warns.push(', ("verify",)),
    Mutant("vc-adopted-detail-inverted", GPH, "verify_check", 'if source == "adopted" {',
           'if source != "adopted" {', ("adopted-", "nofile")),
    Mutant("vc-no-file-detail", GPH, "verify_check", '"no gate policy file; the default applies".into()',
           '"the file equals the default policy".into()', ("nofile",)),
    Mutant("vc-pending-inverted", GPH, "verify_check", 'if py_truthy(&effective["floor"]["pending"]) {',
           'if !py_truthy(&effective["floor"]["pending"]) {', ("verify",)),
    # -- the declaration: legacy prefix, exact path ----------------------------------------------
    Mutant("cp-prefix-dropped", FPR, "classify_path", "|| under_any(path, excluded_prefixes)", "|| false",
           ("legacy-declare-prefix", "legacy-guide")),
    Mutant("cp-exact-path-dropped", FPR, "classify_path", "} else if in_keys(path, excluded_paths)",
           "} else if false", ("legacy-declare-exact",)),
    Mutant("cp-prefix-matched-exactly", FPR, "classify_path", "|| under_any(path, excluded_prefixes)",
           "|| in_keys(path, excluded_prefixes)", ("legacy-declare-prefix",)),
    Mutant("cp-exact-path-as-prefix", FPR, "classify_path", "} else if in_keys(path, excluded_paths)",
           "} else if under_any(path, excluded_paths)", ("near-miss",)),
    Mutant("cp-prefix-without-slash", FPR, "classify_path", "|| under_any(path, excluded_prefixes)",
           "|| excluded_prefixes.iter().any(|p| path.starts_with(p.trim_end_matches('/')))", ("near-miss",)),
    Mutant("cp-protected-unclassified", FPR, "classify_path", "if in_keys(path, protected) {", "if false {",
           ("matrix-human-plan-local",)),
    Mutant("cip-prefix-dropped", FPR, "classify_path_implementation_stage", "|| under_any(path, excluded_prefixes)",
           "|| false", ("legacy-external-prefix", "legacy-withdraw-implementation")),
    Mutant("cip-exact-path-dropped", FPR, "classify_path_implementation_stage",
           "} else if in_keys(path, excluded_paths)", "} else if false", ("legacy-external-exact",)),
    Mutant("cip-exact-path-as-prefix", FPR, "classify_path_implementation_stage",
           "} else if in_keys(path, excluded_paths)", "} else if under_any(path, excluded_paths)",
           ("legacy-external-exact",)),
    Mutant("cip-protected-prefix-dropped", FPR, "classify_path_implementation_stage",
           "if in_keys(path, protected_paths) || under_any(path, protected_prefixes) {",
           "if in_keys(path, protected_paths) {", ("matrix-",)),
    Mutant("vep-slash-inverted", "crates/workflow-core/src/fingerprint_git.rs", "validate_prefix_keys",
           "Value::String(s) if s.ends_with('/') => {}", "Value::String(s) if !s.ends_with('/') => {}",
           ("matrix-human-plan-local",)),
    Mutant("r38h-pending-suffix-inverted", P5F, "row_38h", "let suffix = if acceptance.pending_query() {",
           "let suffix = if !acceptance.pending_query() {", ("38h",)),
    # -- the withdrawal routes -------------------------------------------------------------------
    Mutant("wr-plan-withdrawal-remedy-dropped", P5C, "plan_gate_unmet_remedy", "if !at_ingest {", "if at_ingest {",
           ("plan-approval",)),
    Mutant("wr-plan-withdrawal-command", P5C, "plan_gate_unmet_remedy", "or withdraw with /milestone-plan {id}, regenerate",
           "or withdraw with /apply-implementation-review {id}, regenerate", ("plan-approval",)),
    Mutant("wr-implementation-withdrawal-remedy-dropped", P5E, "unmet_remedy", "if !at_ingest {", "if at_ingest {",
           ("impl-external", "legacy-external")),
    Mutant("wr-publication-record-not-bound", RB, "plan_review_publication_status",
           "if record_status.as_str() != Some(c::PLAN_REVIEW_BINDING_BOUND) {",
           "if record_status.as_str() == Some(c::PLAN_REVIEW_BINDING_BOUND) {", ("withdraw-plan",)),
    # -- the 38e -> 38h -> 38d chain -------------------------------------------------------------
    Mutant("val-38d-checks-failure-case", GPE, "evidential_causes", '"failure",', '"FAILURE",', ("38d",)),
    Mutant("val-38d-fact-open-case", GPEG, "actionable_pr_keys", 'as_str() != Some("open")',
           'as_str() != Some("OPEN")', ("38d",)),
    Mutant("val-38h-flow-passed-case", GPEG, None, 'if !py_eq(py_subscript(record, "status")?, &s("passed")) {',
           'if !py_eq(py_subscript(record, "status")?, &s("PASSED")) {', ("38h",)),
    Mutant("r38d-query-inverted", P5F, "row_38d", "let mut m = if py_truthy(&query.value) {",
           "let mut m = if !py_truthy(&query.value) {", ("38d",)),
    Mutant("r38e-functional-met-inverted", P5F, "row_38e", "|| met(functional) ||", "|| !met(functional) ||",
           ("38e",)),
    Mutant("r38h-satisfiable-ignored", P5F, "row_38h", 'if !(py_truthy(&acceptance.evaluation["satisfiable"])',
           'if !(false', ("38h",)),
    # -- the item id: the state key, not the item's field ----------------------------------------
    Mutant("id-38i-from-field", P5F, "row_38i", "let id = py_str_value(&ctx.work_item_id_value());",
           f"let id = py_str_value({ITEM_FIELD});", ("functional",)),
    Mutant("id-38d-from-field", P5F, "row_38d", "            &ctx.work_item_id_value(),\n            policy,\n        )?))",
           f"            {ITEM_FIELD},\n            policy,\n        )?))", ("38d",)),
]

#: No state of the corpus can kill these (docs/protocol/p9b.md, slice P9b, "Mutants").
EQUIVALENT = {"id-38i-from-field", "id-38d-from-field"}
ACCEPTED: set = set()


def mutate(source, mutant):
    """Apply the edit inside `fn <where>` (the whole file when `where` is None)."""
    if mutant.where is None:
        start, end = 0, len(source)
    else:
        start = re.search(rf"fn {mutant.where}[(<]", source).start()
        end = source.find("\n}", start)
    body = source[start:end]
    assert body.count(mutant.old) == 1, (mutant.name, body.count(mutant.old))
    return source[:start] + body.replace(mutant.old, mutant.new) + source[end:]
