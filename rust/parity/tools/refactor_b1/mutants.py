"""Refactor B1's mutants: (name, path under rust/, old text, new text). Each old text occurs exactly
once in its file. The sites: the five readers' callers the B1 pins hold (`gate_reach`,
`_resolve_one_obligation`, `local_identity_observation`, `load_config` and the state reader,
`_record_manual_stage_baseline`), `_read_json_from_working_tree` (refactor A's four mutants, now
with three more pins), the feedback reader of the manual verdict ingest (`existing_feedback`), and
the acceptance evaluation's cause keys and pull-request requirement (the five near misses).

`EQUIVALENT` holds the mutants no input reaches, each with its argument."""
import importlib.util
import pathlib

_a = importlib.util.spec_from_file_location(
    "refactor_a_mutants", pathlib.Path(__file__).resolve().parents[1] / "refactor_a" / "mutants.py")
_refactor_a = importlib.util.module_from_spec(_a)
_a.loader.exec_module(_refactor_a)

GR = "crates/workflow-core/src/pure_state/gate_reach.rs"
G5G = "crates/workflow-core/src/git_transitions_5g.rs"
CI = "crates/workflow-core/src/claims_io.rs"
GC = "crates/workflow-core/src/git_transitions_5c_claims.rs"
SR = "crates/workflow-core/src/state_reader.rs"
MV = "crates/workflow-core/src/pure_state/manual_verdict.rs"
GEV = "crates/workflow-core/src/gate_policy_evidence.rs"
GEG = "crates/workflow-core/src/gate_policy_evidence_git.rs"
P5C = "crates/workflow-core/src/protocol_rows_p5c.rs"

REACH = "            Err(e) => {\n                let registry_class"
OBL = ('"VERIFIER_UNRESOLVABLE",\n                format!(\n'
       '                    "cannot recompute implementation-stage identity at {commit}: {}",')
FB_ENOENT = "        Err(f) if f.err.raw_os_error() == Some(2) => Ok(None),\n        Err(f) => Err(f.exception(path)),"

MUTANTS = [
    # site 1: `_acceptance_reachability_blocker`
    ("reach-refusal-no-blocker", GR, REACH, "            Err(e) if e.is_parity_domain_refusal() => return Ok(None),\n" + REACH),
    ("reach-refusal-text", GR, '"the item\'s own registry cannot be resolved: {}: {}",',
     '"the item\'s own registry cannot be resolved: {}; {}",'),
    ("reach-refusal-class-dropped", GR, "                            e.class_name(),\n", '                            "Error",\n'),
    # site 2: `_resolve_one_obligation`
    ("obligation-refusal-unapproved", G5G, OBL, OBL.replace("VERIFIER_UNRESOLVABLE", "VERIFIER_UNAPPROVED")),
    ("obligation-refusal-text", G5G, OBL, OBL.replace("at {commit}: {}", "at {commit}; {}")),
    ("obligation-refusal-str-not-repr", G5G, "                    e.py_repr()\n                ),\n            )\n        }\n    };",
     "                    e.message()\n                ),\n            )\n        }\n    };"),
    # site 3: `local_identity_observation`
    ("identity-refusal-valid", CI, "        Err(fail) => Err(fail.describe()),", "        Err(_) => Ok(()),"),
    ("identity-refusal-text", CI, "        Err(fail) => Err(fail.describe()),",
     "        Err(fail) => Err({ let (c, m) = fail.describe(); (c, m + \".\") }),"),
    # site 4: `load_config` and the state reader's refusal
    ("config-refusal-raised", GC, 'Err(e) if e.class() == "CorruptJsonError" => None,',
     'Err(e) if e.class() == "CorruptJsonError" && !e.message().contains("refused") => None,'),
    ("reader-refusal-valueerror", SR, "Err(Failure::Refused(e)) => Err(corrupt(e.to_string())),",
     'Err(Failure::Refused(e)) => Err(WorkflowError::builtin("ValueError", e.to_string())),'),
    ("reader-refusal-absent", SR, "Err(Failure::Refused(e)) => Err(corrupt(e.to_string())),",
     "Err(Failure::Refused(_)) => Ok(None),"),
    # site 5: `_record_manual_stage_baseline`
    ("baseline-refusal-raised", MV, 'if e.class_name() == "NotImplementedError" {',
     'if e.class_name() == "NotImplementedError" || e.is_parity_domain_refusal() {'),
    ("baseline-warning-text", MV, '"warning: stage baseline not recorded ({}: {})",',
     '"warning: stage baseline not recorded ({}; {})",'),
    # the manual verdict ingest's feedback reader
    ("feedback-enoent-at-open-only", CI, FB_ENOENT,
     FB_ENOENT.replace("if f.err.raw_os_error()", "if f.at_open && f.err.raw_os_error()")),
    ("feedback-any-oserror-absent", CI, FB_ENOENT, "        Err(_) => Ok(None),"),
    ("feedback-eacces-absent", CI, FB_ENOENT,
     FB_ENOENT.replace("== Some(2)", "== Some(2) || f.err.raw_os_error() == Some(13)")),
    ("feedback-decode-absent", CI,
     '.map_err(|e| WorkflowError::builtin("UnicodeDecodeError", e.to_string()))?;\n            Ok(Some(',
     '.ok();\n            let Some(text) = text else { return Ok(None) };\n            Ok(Some('),
    ("feedback-enotdir-absent", CI, FB_ENOENT, FB_ENOENT.replace("== Some(2)", "== Some(2) || f.err.raw_os_error() == Some(20)")),
    ("feedback-enametoolong-absent", CI, FB_ENOENT,
     FB_ENOENT.replace("== Some(2)", "== Some(2) || f.err.raw_os_error() == Some(36)")),
    ("feedback-eloop-absent", CI, FB_ENOENT, FB_ENOENT.replace("== Some(2)", "== Some(2) || f.err.raw_os_error() == Some(40)")),
    ("feedback-eisdir-at-read-absent", CI, FB_ENOENT,
     FB_ENOENT.replace("== Some(2)", "== Some(2) || (!f.at_open && f.err.raw_os_error() == Some(21))")),
    ("feedback-bom-stripped", CI, 'Ok(Some(text.replace("\\r\\n", "\\n")',
     'Ok(Some(text.trim_start_matches(\'\\u{feff}\').replace("\\r\\n", "\\n")'),
    ("feedback-newlines-kept", CI, 'Ok(Some(text.replace("\\r\\n", "\\n").replace(\'\\r\', "\\n")))', "Ok(Some(text))"),
    # the acceptance evaluation (the #398 review's mutants the near misses are for)
    ("r-ck-cc-identity-dropped", GEV, 'get_or_null(fact, "identity_at_head")?,', ""),
    ("r-ck-failing-unsorted", GEV, "Value::Array(py_sorted(&py_iter(failing)?)?),", "Value::Array(py_iter(failing)?),"),
    ("r-pka-reopen-on-ignored", GEV, 'if !py_in(cause, py_subscript(section, "reopen_on")?)? {',
     'if !py_in(cause, py_subscript(section, "reopen_on")?)? && false {'),
    ("r-ap-descends-ignored", GEG, 'let current = is_open && pos == Some("equal") && descends;',
     'let current = is_open && pos == Some("equal") || descends && false;'),
    ("r-ap-ahead-obtainable", GEG, '        || pos == Some("ahead")\n', '        || pos == Some("Ahead")\n'),
] + [m for m in _refactor_a.MUTANTS if m[0].startswith("recon-")]

# The `fb` accessor's guard (#397's `r-cc-null-current`). `content_current(current_id)` is called
# with `ctx.P()` by rows 11, 11a and 13 (the ready plan phases, "2.1" and "2.2"), and with
# `ctx.I()`, always a `str`, by slice P5e. At a ready phase the publication status answers row 2
# (the fresh id equals the bound one: a `str`), row 3 (the manifest's `review_content_id`, refused
# when absent, equal to the fresh digest: a `str`), rows 4a to 4c (blocking statuses, which row 10
# answers before row 11) or row 4d (raises: row 10 refuses). So `current_id` is never `None` there.
# No function-level op reaches those predicates outside their phases. Evidence (`PROBES`): over
# every case of the corpus, function-level ops included, a build that panics on a null `current_id`
# changes no case, while one that panics on any call changes the cases that reach it; and the 180
# targeted states of `null_current.py` (the bundle, the manifest's id, the binding and the plan
# file each made to answer no fresh id, at rows 11, 11a and 13, both versions, through `decide` and
# `op_next_action`) reach no null id. #397's review called the guard reachable through P5c's
# `P()`; that remark is superseded: at those phases `P()` is `None` only where the publication
# status blocks (row 10 answers first) or an earlier row refuses the state (row 5, `state_invalid`).
EQUIVALENT = [
    ("r-cc-null-current", P5C, "            && !current_id.is_null()\n", "\n"),
]

#: whole-corpus probes behind EQUIVALENT
PROBES = [
    ("cc-any-panics", P5C, "    pub fn content_current(&mut self, current_id: &Value) -> Result<bool, Stop> {\n",
     "    pub fn content_current(&mut self, current_id: &Value) -> Result<bool, Stop> {\n"
     "        panic!(\"probe: content_current reached\");\n        #[allow(unreachable_code)]\n"),
    ("cc-null-panics", P5C, "    pub fn content_current(&mut self, current_id: &Value) -> Result<bool, Stop> {\n",
     "    pub fn content_current(&mut self, current_id: &Value) -> Result<bool, Stop> {\n"
     "        assert!(!current_id.is_null(), \"probe: content_current with a null id\");\n"),
]
