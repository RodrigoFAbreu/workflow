"""(name, file, old, new) mutants of the slice P8 Rust sources: the two parsers' grammar, the pass
order and kind, the major check, the operation hint, the repository root, the exception mapping,
the envelope, the exit codes, the traceback, the writer and the binary's argv handling (84, the
structural ones), then the 27 `val-*` value-level mutants of the shared helpers the CLI drives
(`int()`'s blanks and signs, `str.isspace`, `repr`, argparse's negative-number test, `=` partition,
the single-dash abbreviation branch, a root that starts with `=`), each killed by the cases of
value_level.py.

A 28th value-level mutant, the single-dash cluster branch of `_parse_optional` switched off
(`if false && arg_count == 0 && second != Some('-') && !explicit.is_empty()`), is equivalent and
is not in the list: neither parser has a short option, and neither has a help action, so a
`-xyz` that reaches the branch is an unrecognized argument either way."""
C = "rust/crates/workflow-core/src/protocol_cli.rs"
TX = "rust/crates/workflow-core/src/pyfmt/text.rs"
CV = "rust/crates/workflow-core/src/pyfmt/conv.rs"
AP = "rust/crates/workflow-core/src/pyargparse/mod.rs"
B = "rust/crates/workflow-core/src/bin/workflow-core-protocol-cli.rs"
J = "rust/crates/workflow-core/src/json.rs"
M = [
 # the global parser
 ("gp-repo-root-str", C, 'Arg::new(["--repo-root"]).path()', 'Arg::new(["--repo-root"])'),
 ("gp-major-str", C, 'Arg::new(["--protocol-major"]).int()', 'Arg::new(["--protocol-major"])'),
 ("gp-no-abbrev", C, "ArgumentParser::new(PROG).add_help(false).raise_on_error();", "ArgumentParser::new(PROG).add_help(false).allow_abbrev(false).raise_on_error();"),
 ("gp-major-required", C, 'Arg::new(["--protocol-major"]).int()', 'Arg::new(["--protocol-major"]).int().required(true)'),
 ("gp-options-swapped", C, '    parser.add_argument(Arg::new(["--repo-root"]).path());\n    parser.add_argument(Arg::new(["--protocol-major"]).int());', '    parser.add_argument(Arg::new(["--protocol-major"]).int());\n    parser.add_argument(Arg::new(["--repo-root"]).path());'),
 ("gp-repo-root-short-alias", C, 'Arg::new(["--repo-root"]).path()', 'Arg::new(["--repo-root", "-r"]).path()'),
 # the full parser
 ("fp-subparsers-optional", C, 'parser.add_subparsers("operation", true);', 'parser.add_subparsers("operation", false);'),
 ("fp-dest-renamed", C, 'parser.add_subparsers("operation", true);', 'parser.add_subparsers("op", true);'),
 ("fp-order-describe-verify", C, '    parser.add_parser("describe");\n    parser.add_parser("verify");', '    parser.add_parser("verify");\n    parser.add_parser("describe");'),
 ("fp-ra-work-item-optional", C, '        let p = parser.add_parser("resolve-artifact");\n        p.add_argument(Arg::new(["--work-item"]).required(true));', '        let p = parser.add_parser("resolve-artifact");\n        p.add_argument(Arg::new(["--work-item"]));'),
 ("fp-ra-kind-optional", C, '        p.add_argument(Arg::new(["--kind"]).required(true));\n    }\n    {\n        let p = parser.add_parser("next-action");', '        p.add_argument(Arg::new(["--kind"]));\n    }\n    {\n        let p = parser.add_parser("next-action");'),
 ("fp-ra-options-swapped", C, '        p.add_argument(Arg::new(["--work-item"]).required(true));\n        p.add_argument(Arg::new(["--kind"]).required(true));\n    }\n    {\n        let p = parser.add_parser("next-action");', '        p.add_argument(Arg::new(["--kind"]).required(true));\n        p.add_argument(Arg::new(["--work-item"]).required(true));\n    }\n    {\n        let p = parser.add_parser("next-action");'),
 ("fp-na-work-item-required", C, '        let p = parser.add_parser("next-action");\n        p.add_argument(Arg::new(["--work-item"]));', '        let p = parser.add_parser("next-action");\n        p.add_argument(Arg::new(["--work-item"]).required(true));'),
 ("fp-na-expect-dropped", C, '        p.add_argument(Arg::new(["--expect-state-identity"]));\n', ''),
 ("fp-na-expect-renamed", C, 'Arg::new(["--expect-state-identity"])', 'Arg::new(["--expect-identity"])'),
 ("fp-rc-decision-optional", C, 'Arg::new(["--decision"]).required(true)', 'Arg::new(["--decision"])'),
 ("fp-rc-work-item-required", C, '        p.add_argument(Arg::new(["--decision"]).required(true));\n        p.add_argument(Arg::new(["--work-item"]));', '        p.add_argument(Arg::new(["--decision"]).required(true));\n        p.add_argument(Arg::new(["--work-item"]).required(true));'),
 ("fp-rx-input-optional", C, 'Arg::new(["--input"]).required(true)', 'Arg::new(["--input"])'),
 ("fp-rx-run-ref-required", C, 'Arg::new(["--run-ref"])', 'Arg::new(["--run-ref"]).required(true)'),
 ("fp-rx-kind-optional", C, '        p.add_argument(Arg::new(["--kind"]).required(true));\n        p.add_argument(Arg::new(["--input"]).required(true));', '        p.add_argument(Arg::new(["--kind"]));\n        p.add_argument(Arg::new(["--input"]).required(true));'),
 ("fp-rx-work-item-optional", C, '        let p = parser.add_parser("record-external-result");\n        p.add_argument(Arg::new(["--work-item"]).required(true));', '        let p = parser.add_parser("record-external-result");\n        p.add_argument(Arg::new(["--work-item"]));'),
 ("fp-rx-run-ref-renamed", C, 'Arg::new(["--run-ref"])', 'Arg::new(["--run"])'),
 # passes
 ("pass1-parse-args", C, "    let (known, _rest) = global_parser()\n        .parse_known_args(argv, &env)\n        .map_err(raised)?;", "    let known = global_parser().parse_args(argv, &env).map_err(raised)?;"),
 ("pass2-known-args", C, "let args = parser().parse_args(argv, &env).map_err(raised)?;", "let (args, _) = parser().parse_known_args(argv, &env).map_err(raised)?;"),
 ("pass1-skipped", C, "    let (known, _rest) = global_parser()\n        .parse_known_args(argv, &env)\n        .map_err(raised)?;", "    let known = parser().parse_args(argv, &env).map_err(raised)?;"),
 ("pass1-error-refused", C, "fn raised(message: ParseError) -> Failure {\n    match message {\n        ParseError::Raised(m) => invalid(m),", "fn raised(message: ParseError) -> Failure {\n    match message {\n        ParseError::Raised(m) => Failure::Protocol(ProtocolError::new(\"refused\", m, None)),"),
 # the major check
 ("major-check-skipped", C, "        if !is_supported_major(major) {", "        if false && !is_supported_major(major) {"),
 ("major-sign-ignored", C, ".any(|m| !n.neg && n.digits == m.to_string())", ".any(|m| n.digits == m.to_string())"),
 ("major-any-accepted-below-2", C, ".any(|m| !n.neg && n.digits == m.to_string())", ".any(|m| !n.neg && n.digits.len() == 1 && n.digits.as_str() <= m.to_string().as_str())"),
 ("major-sign-dropped-in-text", C, 'format!("{}{}", if n.neg { "-" } else { "" }, n.digits)', "n.digits.clone()"),
 ("major-list-unbracketed", C, '"protocol major {} is not supported; supported: [{}]"', '"protocol major {} is not supported; supported: {}"'),
 ("major-code-invalid", C, '"unsupported_protocol",\n                format!(', '"invalid_request",\n                format!('),
 ("major-after-pass2", C, "    let env = FormatEnv::default();\n", "    let env = FormatEnv::default();\n    let _pass2_first = parser().parse_args(argv, &env).map_err(raised)?;\n"),
 # the operation hint
 ("hint-last-token", C, "    pyargparse::operation_hint(argv, parser)", "    let names = parser.subcommand_names();\n    argv.iter().rev().map(String::as_str).find(|t| names.contains(t))"),
 ("hint-none", C, "    pyargparse::operation_hint(argv, parser)", "    let _ = (argv, parser);\n    None"),
 ("hint-not-updated", C, "    *operation = Some(op.clone());\n", ""),
 ("hint-trimmed", C, "    pyargparse::operation_hint(argv, parser)", "    let names = parser.subcommand_names();\n    argv.iter().map(String::as_str).find(|t| names.contains(&t.trim()))"),
 ("hint-case-insensitive", C, "    pyargparse::operation_hint(argv, parser)", "    let names = parser.subcommand_names();\n    argv.iter().map(String::as_str).find(|t| names.iter().any(|n| n.eq_ignore_ascii_case(t)))"),
 ("hint-global-parser", C, "    let full = parser();\n    let mut operation", "    let full = global_parser();\n    let mut operation"),
 # the repository root
 ("root-no-realpath", C, "    py_realpath(&absolute).map_err(Error::Workflow)", "    Ok(absolute)"),
 ("root-raw-path", C, "        Some(raw) => PathBuf::from(py_path_str(raw)),", "        Some(raw) => PathBuf::from(raw),"),
 ("root-exists-not-dir", C, "    if !py_is_dir(&repo_root) {", "    if !crate::pyfmt::os::py_exists(&repo_root) {"),
 ("root-check-skipped", C, "    if !py_is_dir(&repo_root) {", "    if false && !py_is_dir(&repo_root) {"),
 ("root-message-debug", C, '            "--repo-root {} is not a directory",\n            repo_root.to_string_lossy()', '            "--repo-root {:?} is not a directory",\n            repo_root'),
 ("root-message-raw-arg", C, '            "--repo-root {} is not a directory",\n            repo_root.to_string_lossy()', '            "--repo-root {} is not a directory",\n            raw_root.unwrap_or(".")'),
 ("root-ignored", C, "    let raw_root = match args.get(\"repo_root\") {\n        Some(ArgValue::Path(raw)) => Some(raw.as_str()),", "    let raw_root = match args.get(\"repo_root\") {\n        Some(ArgValue::Path(_)) => None,"),
 ("root-empty-is-root", C, "        Some(raw) => PathBuf::from(py_path_str(raw)),", "        Some(\"\") => PathBuf::from(\"/\"),\n        Some(raw) => PathBuf::from(py_path_str(raw)),"),
 ("root-gone-is-slash", C, "        None => cwd.ok_or_else(gone)?.to_path_buf(),", "        None => cwd.map_or_else(|| PathBuf::from(\"/\"), Path::to_path_buf),"),
 ("root-gone-relative-allowed", C, "        cwd.ok_or_else(gone)?.join(path)", "        cwd.map_or_else(|| PathBuf::from(\"/\"), Path::to_path_buf).join(path)"),
 ("root-check-before-dispatch-error", C, "    let repo_root = resolve_repo_root(raw_root, cwd).map_err(Failure::Internal)?;", "    let repo_root = resolve_repo_root(raw_root, cwd).map_err(|e| invalid(e.message()))?;"),
 # the dispatch and the exception mapping
 ("op-verify-describes", C, '        "verify" => op_verify(seams.git, repo_root).map_err(from_operation),', '        "verify" => Ok(op_describe()),'),
 ("op-resolve-args-swapped", C, "op_resolve_artifact(seams.git, repo_root, &text(\"kind\"), &text(\"work_item\"))", "op_resolve_artifact(seams.git, repo_root, &text(\"work_item\"), &text(\"kind\"))"),
 ("op-workflow-is-internal", C, "    if is_workflow_error(&e) {\n        let code", "    if false && is_workflow_error(&e) {\n        let code"),
 ("op-workflow-always-refused", C, "        let code = code_for_workflow_exception(e.class_name());", "        let code = \"refused\";"),
 ("op-workflow-no-native", C, "        Failure::Protocol(ProtocolError::new(code, message, Some(e)))", "        Failure::Protocol(ProtocolError::new(code, message, None))"),
 ("op-protocol-is-internal", C, "        Raised::Protocol(p) => Failure::Protocol(p),", "        Raised::Protocol(p) => Failure::Internal(Error::Workflow(WorkflowError::builtin(\"Exception\", p.message))),"),
 ("op-all-errors-workflow", C, "    } else {\n        Failure::Internal(e)\n    }", "    } else {\n        let message = e.message();\n        Failure::Protocol(ProtocolError::new(\"refused\", message, Some(e)))\n    }"),
 ("internal-message-class-only", C, '                format!("{}: {}", exc.class_name(), exc.message()),', '                exc.class_name().to_string(),'),
 ("internal-message-message-only", C, '                format!("{}: {}", exc.class_name(), exc.message()),', '                exc.message(),'),
 ("internal-native-set", C, "                format!(\"{}: {}\", exc.class_name(), exc.message()),\n                None,", "                format!(\"{}: {}\", exc.class_name(), exc.message()),\n                Some(exc.clone()),"),
 ("traceback-empty", C, '    format!("Traceback (most recent call last):\\n{last}\\n")', '    let _ = last;\n    String::new()'),
 ("traceback-wrong-class", C, "        Some(\"builtins\") | None => class.to_string(),", "        Some(\"builtins\") | None => \"RuntimeError\".to_string(),"),
 ("traceback-first-line-only", C, '    format!("Traceback (most recent call last):\\n{last}\\n")', '    format!("{last}\\n")'),
 # the envelope and the exit codes
 ("env-ok-inverted", C, 'body.insert("ok".into(), Value::Bool(outcome.is_ok()));', 'body.insert("ok".into(), Value::Bool(outcome.is_err()));'),
 ("env-operation-null", C, "        operation.map_or(Value::Null, |op| Value::String(op.into())),", "        operation.map_or(Value::Null, |_| Value::Null),"),
 ("env-version-name-swapped", C, 'protocol.insert("version".into(), Value::String(k::PROTOCOL_VERSION.into()));', 'protocol.insert("version".into(), Value::String(k::PROTOCOL_NAME.into()));'),
 ("env-retryable-invalid", C, '                Value::Bool(retryable(&error.code).expect("a code of ERROR_CODES")),', '                Value::Bool(error.code == "invalid_request"),'),
 ("env-native-null", C, '            e.insert("native".into(), native_of_error(error.native.as_deref()));', '            e.insert("native".into(), Value::Null);'),
 ("env-result-key", C, '            body.insert("result".into(), result.clone());', '            body.insert("results".into(), result.clone());'),
 ("env-error-message-code", C, '            e.insert("message".into(), Value::String(error.message.clone()));', '            e.insert("message".into(), Value::String(error.code.clone()));'),
 ("exit-internal-3", C, '        "internal_error" => k::EXIT_INTERNAL,', '        "internal_error" => k::EXIT_REFUSED,'),
 ("exit-invalid-3", C, '        "invalid_request" => k::EXIT_INVALID_REQUEST,', '        "invalid_request" => k::EXIT_REFUSED,'),
 ("exit-refused-1", C, "        _ => k::EXIT_REFUSED,\n    };", "        _ => k::EXIT_INTERNAL,\n    };"),
 ("exit-unsupported-2", C, '        "internal_error" => k::EXIT_INTERNAL,', '        "internal_error" => k::EXIT_INTERNAL,\n        "unsupported_protocol" => k::EXIT_INVALID_REQUEST,'),
 ("main-no-newline", C, "    let mut stdout = dumps_default_sorted(&body).expect(\"an envelope is writable\");\n    stdout.push('\\n');\n    CliOutcome {\n        stdout,\n        stderr,", "    let stdout = dumps_default_sorted(&body).expect(\"an envelope is writable\");\n    CliOutcome {\n        stdout,\n        stderr,"),
 # the writer
 ("json-compact-separators", J, 'write_separated(&mut out, value, 0, false, true, (", ", ": "))?;', 'write_separated(&mut out, value, 0, false, true, (",", ":"))?;'),
 ("json-key-separator", J, 'write_separated(&mut out, value, 0, false, true, (", ", ": "))?;', 'write_separated(&mut out, value, 0, false, true, (", ", ":"))?;'),
 ("json-ascii", J, 'write_separated(&mut out, value, 0, false, true, (", ", ": "))?;', 'write_separated(&mut out, value, 0, true, true, (", ", ": "))?;'),
 ("json-unsorted", J, 'write_separated(&mut out, value, 0, false, true, (", ", ": "))?;', 'write_separated(&mut out, value, 0, false, false, (", ", ": "))?;'),
 # the binary and the non-UTF-8 refusal
 ("bin-lossy-argv", B, "        match raw.into_string() {\n            Ok(text) => argv.push(text),", "        match Ok::<String, std::ffi::OsString>(raw.to_string_lossy().into_owned()) {\n            Ok(text) => argv.push(text),"),
 ("bin-cwd-slash", B, "    let cwd = std::env::current_dir().ok();", "    let cwd = Some(std::env::current_dir().unwrap_or_else(|_| \"/\".into()));"),
 ("nonutf8-operation-null", C, "    let body = envelope(operation_hint(valid, &full), Err(&error));", "    let _ = &full;\n    let body = envelope(None, Err(&error));"),
 ("nonutf8-exit-1", C, '        status: exit_code_for("invalid_request"),', '        status: exit_code_for("internal_error"),'),
 ("nonutf8-display", C, '        format!("argument {raw:?} is not UTF-8 (refused: DIV-NONUTF8-ARGV)"),', '        format!("argument {} is not UTF-8 (refused: DIV-NONUTF8-ARGV)", raw.to_string_lossy()),'),
 # value-level (the shared helpers; value_level.py)
 ("val-int-other-nonascii-blank", CV, "                b'?'\n            }\n        })", "                b' '\n            }\n        })"),
 ("val-int-blank-no-vt", CV, "matches!(b, b' ' | b'\\t' | b'\\n' | 0x0b | 0x0c | b'\\r')", "matches!(b, b' ' | b'\\t' | b'\\n' | 0x0c | b'\\r')"),
 ("val-int-blank-no-ff", CV, "matches!(b, b' ' | b'\\t' | b'\\n' | 0x0b | 0x0c | b'\\r')", "matches!(b, b' ' | b'\\t' | b'\\n' | 0x0b | b'\\r')"),
 ("val-int-blank-no-cr", CV, "matches!(b, b' ' | b'\\t' | b'\\n' | 0x0b | 0x0c | b'\\r')", "matches!(b, b' ' | b'\\t' | b'\\n' | 0x0b | 0x0c)"),
 ("val-int-sign-after-blank-only-no", CV, "    let mut neg = false;\n    if at < ascii.len() && (ascii[at] == b'+' || ascii[at] == b'-') {", "    let mut neg = false;\n    if at == 0 && at < ascii.len() && (ascii[at] == b'+' || ascii[at] == b'-') {"),
 ("val-neg-dot-dropped", AP, "Some('.') => c.next().is_some_and(is_decimal),", "Some('.') => false,"),
 ("val-neg-dot-ascii", AP, "Some('.') => c.next().is_some_and(is_decimal),", "Some('.') => c.next().is_some_and(|d| d.is_ascii_digit()),"),
 ("val-partition-last-eq", AP, "match s.find('=') {", "match s.rfind('=') {"),
 ("val-abbrev-single-dash-off", AP, '} else if self.allow_abbrev && o.starts_with(prefix) {', '} else if false && self.allow_abbrev && o.starts_with(prefix) {'),
 ("val-root-dash-value", C, 'Some(raw) => PathBuf::from(py_path_str(raw)),', "Some(raw) => PathBuf::from(py_path_str(raw.strip_prefix('=').unwrap_or(raw))),"),
 ("val-repr-x-to-u", TX, 'if n <= 0xff {', 'if n < 0x80 {'),
 ("val-repr-u-upper", TX, '\\u{n:04x}', '\\u{n:04X}'),
 ("val-repr-astral-short", TX, '\\U{n:08x}', '\\U{n:x}'),
 ("val-repr-quote-any", TX, 'if text.contains(\'\\\'\') && !text.contains(\'"\') {', "if text.contains('\\'') {"),
 ("val-repr-all-printable", TX, 'c if printable(c) => out.push(c),', 'c if printable(c) || (c as u32) > 0x7f => out.push(c),'),
 ("val-space-no-85", TX, "pub fn is_space(c: char) -> bool {\n    c.is_whitespace() || ('\\u{1c}'", "pub fn is_space(c: char) -> bool {\n    (c.is_whitespace() && c != '\\u{85}') || ('\\u{1c}'"),
 ("val-space-no-2028", TX, "pub fn is_space(c: char) -> bool {\n    c.is_whitespace() || ('\\u{1c}'", "pub fn is_space(c: char) -> bool {\n    (c.is_whitespace() && c != '\\u{2028}') || ('\\u{1c}'"),
 ("val-space-no-2029", TX, "pub fn is_space(c: char) -> bool {\n    c.is_whitespace() || ('\\u{1c}'", "pub fn is_space(c: char) -> bool {\n    (c.is_whitespace() && c != '\\u{2029}') || ('\\u{1c}'"),
 ("val-space-no-1680", TX, "pub fn is_space(c: char) -> bool {\n    c.is_whitespace() || ('\\u{1c}'", "pub fn is_space(c: char) -> bool {\n    (c.is_whitespace() && c != '\\u{1680}') || ('\\u{1c}'"),
 ("val-space-no-202f", TX, "pub fn is_space(c: char) -> bool {\n    c.is_whitespace() || ('\\u{1c}'", "pub fn is_space(c: char) -> bool {\n    (c.is_whitespace() && c != '\\u{202f}') || ('\\u{1c}'"),
 ("val-space-no-205f", TX, "pub fn is_space(c: char) -> bool {\n    c.is_whitespace() || ('\\u{1c}'", "pub fn is_space(c: char) -> bool {\n    (c.is_whitespace() && c != '\\u{205f}') || ('\\u{1c}'"),
 ("val-space-no-2000", TX, "pub fn is_space(c: char) -> bool {\n    c.is_whitespace() || ('\\u{1c}'", "pub fn is_space(c: char) -> bool {\n    (c.is_whitespace() && c != '\\u{2000}') || ('\\u{1c}'"),
 ("val-space-no-200a", TX, "pub fn is_space(c: char) -> bool {\n    c.is_whitespace() || ('\\u{1c}'", "pub fn is_space(c: char) -> bool {\n    (c.is_whitespace() && c != '\\u{200a}') || ('\\u{1c}'"),
 ("val-space-with-200b", TX, "pub fn is_space(c: char) -> bool {\n    c.is_whitespace() || ('\\u{1c}'", "pub fn is_space(c: char) -> bool {\n    c == '\\u{200b}' || c.is_whitespace() || ('\\u{1c}'"),
 ("val-space-with-180e", TX, "pub fn is_space(c: char) -> bool {\n    c.is_whitespace() || ('\\u{1c}'", "pub fn is_space(c: char) -> bool {\n    c == '\\u{180e}' || c.is_whitespace() || ('\\u{1c}'"),
 ("val-space-with-feff", TX, "pub fn is_space(c: char) -> bool {\n    c.is_whitespace() || ('\\u{1c}'", "pub fn is_space(c: char) -> bool {\n    c == '\\u{feff}' || c.is_whitespace() || ('\\u{1c}'"),
 ("val-repr-no-backslash", TX, '\'\\\\\' => out.push_str("\\\\\\\\"),\n            \'\\n\' =>', "'\\\\' => out.push('\\\\'),\n            '\\n' =>"),
]
