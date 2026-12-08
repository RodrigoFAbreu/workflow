"""(name, file, old, new) hand mutants of the slice P7 Rust sources: one text substitution each; the old
text must occur exactly once in the file. `group(name, file)` names the infixes of the case ids that
exercise a mutant (the first word of its name), against which it is run first; a survivor of its group is
run against every `protocol-p7-*` case."""
D = "rust/crates/workflow-core/src/"
REC = D + "protocol_record.rs"
CLI = D + "protocol_cli.rs"
GROUPS = {
    "rer": ["-rer-", "-op-", "-cli-"],
    "ev": ["-rer-ev-", "-rev-", "-op-functional", "-op-pr", "-cli-functional", "-cli-pr"],
    "op": ["-op-", "-cli-"],
    "cli": ["-cli-"],
}


def group(name, rel):
    return ["protocol-p7" + i for i in GROUPS.get(name.split("-", 1)[0], [""])]


M = [
    # --- record_external_result
    ("rer-kind-check-skipped", REC, "    run_ref: Option<&str>,\n) -> Result<Value, Raised> {\n    check_result_kind(kind)?;\n    let state",
     "    run_ref: Option<&str>,\n) -> Result<Value, Raised> {\n    let state"),
    ("rer-state-not-validated", REC, "let state = load_valid_state(s.git, repo_root)?;",
     "let state = read_state_and_config(repo_root)?.0;"),
    ("rer-gv-check-dropped", REC, "    if !supported {\n", "    if false && !supported {\n"),
    ("rer-gv-any-str", REC, ".is_some_and(|v| k::SUPPORTED_GOVERNING_VERSIONS.contains(&v));", ".is_some();"),
    ("rer-gv-stripped", REC, ".is_some_and(|v| k::SUPPORTED_GOVERNING_VERSIONS.contains(&v));",
     ".is_some_and(|v| k::SUPPORTED_GOVERNING_VERSIONS.contains(&v.trim()));"),
    ("rer-gv-code", REC, '            "not_applicable",\n            format!(\n                "{}\'s governing',
     '            "refused",\n            format!(\n                "{}\'s governing'),
    ("rer-gv-version-json-text", REC, "                py_repr_value(&version),", "                version.to_string(),"),
    ("rer-gv-list-reversed", REC, "        sorted.sort_unstable();", "        sorted.sort_unstable();\n        sorted.reverse();"),
    ("rer-evidence-branch-inverted", REC, "    if !k::VERDICT_RESULT_KINDS.contains(&kind) {",
     "    if k::VERDICT_RESULT_KINDS.contains(&kind) && kind.is_empty() {"),
    ("rer-stage-swapped", REC, "(Lit::Str(name), Lit::Str(stage)) if *name == kind => Some(*stage),",
     "(Lit::Str(name), Lit::Str(stage)) if *name == kind => Some(if *stage == \"plan\" { \"implementation\" } else { *stage }),"),
    ("rer-two-stage-only", REC, "        two_stage_only: false,", "        two_stage_only: true,"),
    ("rer-run-ref-dropped", REC, "        two_stage_only: false,\n        run_ref,\n", "        two_stage_only: false,\n        run_ref: None,\n"),
    ("rer-not-applicable-never", REC, "            if is_not_applicable_refusal(&exc) {", "            if false {"),
    ("rer-not-applicable-always", REC, "            if is_not_applicable_refusal(&exc) {", "            if true {"),
    ("rer-not-applicable-native-dropped", REC,
     'Raised::from(ProtocolError::new("not_applicable", message, Some(exc)))',
     'Raised::from(ProtocolError::new("not_applicable", message, None))'),
    ("rer-not-applicable-exact-class", REC, ".any(|class| is_a(exc.class_name(), class))",
     ".any(|class| exc.class_name() == *class && class.starts_with(\"Wrong\"))"),
    ("rer-result-order", REC, '        "round",\n        "bundle_id",\n', '        "bundle_id",\n        "round",\n'),
    ("rer-result-advisory-dropped", REC, '        "bundle_id",\n        "advisory",\n    ] {', '        "bundle_id",\n    ] {'),
    ("rer-basis-dropped", REC, '    result.insert(\n        "basis".to_owned(),\n        basis(s.git, repo_root, &state, work_item_id)?,\n    );',
     '    let _ = basis(s.git, repo_root, &state, work_item_id)?;'),
    ("rer-now-not-the-clock", REC, "    let stage = kind_stage(kind);\n    let now = utc_now(s.clock);",
     "    let stage = kind_stage(kind);\n    let now = \"2026-01-01T00:00:00Z\".to_owned();"),
    # --- _record_evidence
    ("ev-run-ref-always-merged", REC, 'if map.get("run_ref").is_none_or(Value::is_null) {', "if true {"),
    ("ev-run-ref-never-merged", REC, 'if map.get("run_ref").is_none_or(Value::is_null) {', "if false {"),
    ("ev-run-ref-absent-only", REC, 'if map.get("run_ref").is_none_or(Value::is_null) {', 'if map.get("run_ref").is_none() {'),
    ("ev-run-ref-null-only", REC, 'if map.get("run_ref").is_none_or(Value::is_null) {',
     'if map.get("run_ref").is_some_and(Value::is_null) {'),
    ("ev-run-ref-falsy", REC, 'if map.get("run_ref").is_none_or(Value::is_null) {',
     'if map.get("run_ref").is_none_or(|v| v.is_null() || v.as_str() == Some("")) {'),
    ("ev-forge-not-refused", REC, '        if is_a(exc.class_name(), "ForgeError") {', "        if false {"),
    ("ev-forge-catches-all", REC, '        if is_a(exc.class_name(), "ForgeError") {', "        if true {"),
    ("ev-forge-message-bare", REC, 'let message = format!("{}: {}", exc.class_name(), exc.message());',
     "let message = exc.message();"),
    ("ev-forge-native-dropped", REC, 'ProtocolError::new("refused", message, Some(exc)).into()',
     'ProtocolError::new("refused", message, None).into()'),
    ("ev-functional-keys-swapped", REC,
     '        result.insert("flow_id".to_owned(), item(&outcome, "flow_id")?);\n        result.insert("identity".to_owned(), item(&outcome, "identity")?);',
     '        result.insert("identity".to_owned(), item(&outcome, "identity")?);\n        result.insert("flow_id".to_owned(), item(&outcome, "flow_id")?);'),
    ("ev-pr-stage-name", REC, 'result.insert("stage".to_owned(), key("pr_review"));', 'result.insert("stage".to_owned(), key("pr"));'),
    ("ev-branch-by-pr-kind", REC, "    let outcome = if kind == \"functional_evidence\" {",
     "    let outcome = if kind != \"pr_review_result\" {"),
    ("ev-now-not-the-clock", REC, "    let now = Value::String(utc_now(s.clock));", "    let now = Value::String(\"2026-01-01T00:00:00Z\".to_owned());"),
    ("ev-repository-given", REC, "            &now,\n            &Value::Null,\n        )", "            &now,\n            &Value::String(\"o/r\".to_owned()),\n        )"),
    # --- op_record_external_result and the input read
    ("op-kind-check-after-read", REC, "    check_result_kind(kind)?;\n    let verdict_text = read_input(input)?;",
     "    let verdict_text = read_input(input)?;"),
    ("op-path-not-normalised", REC, "let path = PathBuf::from(py_path_str(input));", "let path = PathBuf::from(input);"),
    ("op-message-normalised-path", REC, 'format!("cannot read the input file {}: {text}", py_repr_str(input)),',
     'format!("cannot read the input file {}: {text}", py_repr_str(&py_path_str(input))),'),
    ("op-nul-is-invalid-request", REC, '            if exc.class() == "ValueError" {', '            if exc.class() == "ValueErrorX" {'),
    ("op-decode-lossy", REC, "    let text = match read_text(&path) {",
     "    let text = match crate::pyfmt::os::read_text_replace(&path).map_err(ReadTextFail::Os) {"),
    ("op-no-universal-newlines", REC, "    let text = match read_text(&path) {",
     "    let text = match crate::pyfmt::os::read_bytes(&path).map_err(ReadTextFail::Os).and_then(|b| String::from_utf8(b).map_err(|e| ReadTextFail::Decode(crate::pyfmt::decode_text_mode(e.as_bytes()).unwrap_err()))) {"),
    ("op-decode-message-generic", REC, "        Err(ReadTextFail::Decode(e)) => e.to_string(),",
     "        Err(ReadTextFail::Decode(_)) => \"invalid UTF-8\".to_owned(),"),
    ("op-input-relative-to-repo-root", REC, "    let verdict_text = read_input(input)?;",
     "    let verdict_text = read_input(&repo_root.join(input).to_string_lossy())?;"),
    # --- the CLI wiring
    ("cli-run-ref-ignored", CLI, '                Some(ArgValue::Str(s)) => Some(s.as_str()),\n                _ => None,\n            };\n            let input',
     '                Some(ArgValue::Str(_)) => None,\n                _ => None,\n            };\n            let input'),
    ("cli-work-item-is-kind", CLI, '                &text("work_item"),\n                &text("kind"),', '                &text("kind"),\n                &text("kind"),'),
    ("cli-native-lost", CLI, "            .map_err(from_raised)\n        }\n        other =>",
     "            .map_err(|e| match from_raised(e) {\n                Failure::Protocol(p) => Failure::Protocol(ProtocolError::new(p.code, p.message, None)),\n                f => f,\n            })\n        }\n        other =>"),
    ("cli-stderr-dropped", CLI, "            written,\n        ),\n        Err(Failure::Protocol(error))", "            String::new(),\n        ),\n        Err(Failure::Protocol(error))"),
]
