#!/usr/bin/env python3
"""Build one Rust mutant at a time in SCRATCH and check it against recorded cases.

Usage: mutants.py SCRATCH OUT.json [MUTANT ...]
The path and declaration group reapplies the relevant 5j mutants to the
message-returning path check. Each entry names a case that must kill it.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

PARITY = Path(__file__).resolve().parents[2]
RUST = PARITY.parent
sys.path.insert(0, str(PARITY))
import parity

P = "backlog/parser.rs"
B = "backlog.rs"
V = "backlog/validate.rs"
D = "pure_state/backlog_decl.rs"

# A source fragment must match exactly once. Cases omit only the common slice prefix.
MUTANTS = [
    ("text-bytes-limit", P, "byte_len > MAX_BYTES", "byte_len >= MAX_BYTES", "parse-limit-bytes-boundary"),
    ("line-count-limit", P, "rows.len() > MAX_LINES", "rows.len() >= MAX_LINES", "parse-limit-lines-boundary"),
    ("line-length-bytes", P, "row.clone().count() > MAX_LINE_CHARS",
     "row.clone().map(|u| char::from_u32(u).map_or(3, char::len_utf8)).sum::<usize>() > MAX_LINE_CHARS",
     "parse-limit-line-chars-boundary"),
    ("byte-bom-after-decoding", P, 'if raw.starts_with(b"\\xef\\xbb\\xbf") {',
     'if std::str::from_utf8(raw).is_ok() && raw.starts_with(b"\\xef\\xbb\\xbf") {', "parse-bytes-bom"),
    ("utf8-line", P, 'new(line, "the file is not valid UTF-8")', 'new(line - 1, "the file is not valid UTF-8")',
     "parse-bytes-invalid-second"),
    ("line-separator", P, "matches!(ch, 0x2028 | 0x2029)", "ch == 0x2029", "parse-code-point-2028"),
    ("paragraph-separator", P, "matches!(ch, 0x2028 | 0x2029)", "ch == 0x2028", "parse-code-point-2029"),
    ("nel", P, "0x0a | 0x20..=0x7e", "0x0a | 0x85 | 0x20..=0x7e", "parse-code-point-0085"),
    ("surrogate-message", P, 'format!("the character U+{ch:04X}")', 'format!("the character U+{ch:04x}")',
     "parse-code-point-d800"),
    ("rust-alphabetic", P, "!letters::is_alpha(first)", "!first.is_alphabetic()", "parse-plain-unicode-letter-number"),
    ("trailing-space", P, "last == Some(u32::from(b' '))", "last == Some(u32::from(b'\\t'))", "parse-trailing-space"),
    ("single-quote-doubling", P, "chars.next_if_eq(&'\\'').is_none()", "chars.peek().is_some()", "parse-quoted-single"),
    ("plain-reserved-case", P, "value.to_lowercase().as_str()", "value", "parse-plain-reserved"),
    ("quoted-comment-spacing", P, 'tail.starts_with(" #")', 'tail.trim_start().starts_with("#")',
     "parse-quoted-comment-two-spaces"),
    ("integer-leading-zero", P, "            && !token.starts_with('0')\n", "", "parse-integer-leading-zero"),
    ("integer-max-length", P, "token.len() <= 6", "token.len() <= 7", "parse-integer-seven-digits"),
    ("flow-comma-space", P, "let Some(rest) = rest.strip_prefix(' ') else {",
     "let Some(rest) = Some(rest.strip_prefix(' ').unwrap_or(rest)) else {", "parse-flow-comma-no-space"),
    ("flow-colon", P, 'for ch in ":?".chars()', 'for ch in "?".chars()', "parse-flow-colon"),
    ("duplicate-item-key", P, "if il.contains_key(key) {", "if false {", "parse-duplicate-field"),
    ("pending-comments", P, "if stripped.is_empty() || stripped.starts_with('#') {\n            continue;",
     "if stripped.is_empty() || stripped.starts_with('#') {\n            close_pending(&mut pending, pending_entries)?;\n            continue;",
     "parse-block-list"),
    ("validator-id-first", V, '|b| b.is_ascii_lowercase() || b.is_ascii_digit(),', '|b| b.is_ascii_alphanumeric(),', "probe-v-id-uppercase"),
    ("validator-release-max", B, '        40,\n        |b| b.is_ascii_alphanumeric(),', '        41,\n        |b| b.is_ascii_alphanumeric(),', "parse-and-validate-release-length"),
    ("validator-number-min", V, '(1..=max).contains(&n)', '(2..=max).contains(&n)', "parse-and-validate-valid-bytes"),
    ("validator-version", V, '&json!(1))', '&json!(2))', "parse-and-validate-schema-failure"),
    ("validator-id-max", V, '                64,', '                63,', "parse-and-validate-id-64"),
    ("validator-duplicate-id", V, 'else if let Some(first) = ids.get(id)', 'else if let Some(first) = None::<&usize>', "parse-and-validate-duplicates"),
    ("validator-title-min", V, '(1..=200).contains(&title_len(title)?)', '(2..=200).contains(&title_len(title)?)', "probe-v-title-list"),
    ("validator-title-max", V, '(1..=200).contains(&title_len(title)?)', '(1..=199).contains(&title_len(title)?)', "parse-and-validate-title-200"),
    ("validator-order-max", V, 'number_in_range(order, 999999)', 'number_in_range(order, 999998)', "probe-v-order-boundary"),
    ("validator-size-max", V, 'number_in_range(size, 99)', 'number_in_range(size, 98)', "parse-and-validate-size-boundary"),
    ("validator-duplicate-order", V, 'else if let Some(first) = orders.get(order)?', 'else if let Some(first) = None::<&usize>', "validate-order-bool-duplicate"),
    ("validator-release-status", V, 'if status != "done" {', 'if false {', "parse-and-validate-release-not-done"),
    ("validator-release-format", V, 'if !valid_release(regex_arg(release)?) {', 'if false && !valid_release(regex_arg(release)?) {', "parse-and-validate-release-malformed"),
    ("validator-self-dependency", V, 'if py_eq(&dep, &item["id"]) {', 'if false {', "parse-and-validate-self-loop"),
    ("validator-unknown-dependency", V, 'if !dep.as_str().is_some_and(|id| ids.contains_key(id)) {', 'if false {', "parse-and-validate-duplicate-dependency"),
    ("validator-dependency-twice", V, 'if !seen.add(&dep)? {', 'if false && !seen.add(&dep)? {', "parse-and-validate-duplicate-dependency"),
    ("editor-status-refusal", B, 'if !STATUSES.contains(&status) {', 'if false {', "edit-bad-status"),
    ("editor-release-refusal", B, 'if release.is_some_and(|release| status != "done" || !valid_release(release)) {', 'if false {', "edit-release-not-done"),
    ("editor-existing-release-refusal", B, 'if status != "done" && item.get("release").is_some() {', 'if false {', "edit-release-present"),
    ("validation-order", V, "found.sort_by_key(|(line, _)| *line);", "", "parse-and-validate-self-loop"),
    ("cycle-back-edge", V, "match state.get(dep) {", "match state.get(dep).map(|_| &false) {",
     "validate-dfs-cycle-order"),
    ("cycle-duplicate-keeps-first", V, "graph.insert(id.to_owned(), Value::Array(deps));",
     "graph.entry(id.to_owned()).or_insert(Value::Array(deps));", "validate-last-duplicate-overrides-edges"),
    ("cycle-dep-order", V, "Value::Array(deps));", "Value::Array(deps.into_iter().rev().collect()));",
     "validate-dfs-cycle-order"),
    ("detail-allows-directory", V, "Ok(meta) if !meta.is_file()", "Ok(meta) if !meta.is_file() && !meta.is_dir()",
     "parse-and-validate-detail-directory"),
    ("violation-cap", B, "const MAX_SHOWN: usize = 10;", "const MAX_SHOWN: usize = 11;",
     "parse-and-validate-truncated-violations"),
    ("missing-error-attributes", B, 'result.set_attr("violations", Attr::Json(json!(error.violations)));', "",
     "parse-and-validate-truncated-violations"),
    ("done-dependency", B, '!= Some("done") {', '!= Some("next") {', "select-next-depends-on-done"),
    ("last-progress-on-tie", B, "ready_progress.split_first()", "ready_progress.split_last()", "select-progress-tie"),
    ("last-next-on-tie", B, "ready_next.first()", "ready_next.last()", "select-next-tie"),
    ("drop-warning", B, '"also_in_progress": also, "warnings": warnings', '"also_in_progress": also, "warnings": []',
     "select-warn-and-choose"),
    ("noop-rewrites-status", B, 'let change_status = required(item, "status")? != status;',
     'let change_status = required(item, "status")?.is_string();', "edit-noop"),
    ("remove-inline-comment", B, 'start + tail.find(" #").unwrap_or(tail.len())', 'start + tail.len()', "edit-plain-comment"),
    ("release-insert-before-status", B, "rows.insert(at, format!", "rows.insert(at.saturating_sub(1), format!",
     "edit-insert-with-final-newline"),
    ("edit-reparse-equality", B, "if !py_eq(&reparsed, &expected) {", "if py_eq(&reparsed, &expected) {",
     "edit-additional-changes"),
    ("roadmap-title-escape", B, r'if "\\|[]<>`".contains(ch)', r'if "\\[]<>`".contains(ch)', "roadmap-all-fields"),
    ("roadmap-detail-path", B, "dir.len() - shared)", "dir.len().saturating_sub(shared + 1))", "roadmap-all-fields"),
    ("roadmap-release", B, 'Some("done") if py_truthy(&item["release"])', 'Some("done") if false', "roadmap-all-fields"),
    ("roadmap-comment-close", B, 'file.contains("-->") || file.contains(\'\\n\')', "file.contains('\\n')",
     "roadmap-refuse-comment-close"),

    ("path-empty-allowed", D, "rel.filter(|rel| !rel.is_empty())", "rel", "path-empty"),
    ("path-absolute-allowed", D, "if rel.starts_with('/') {", "if false {", "path-absolute"),
    ("path-backslash-allowed", D, "if rel.contains('\\\\') {", "if false {", "path-backslash"),
    ("path-c0-bound", D, "(c as u32) < 0x20", "(c as u32) <= 0x20", "path-space"),
    ("path-c0-bound-low", D, "(c as u32) < 0x20", "(c as u32) < 0x1f", "path-c0"),
    ("path-del-bound", D, "0x7f..=0x9f", "0x80..=0x9f", "path-del"),
    ("path-c1-bound-high", D, "0x7f..=0x9f", "0x7f..=0x9e", "path-c1"),
    ("path-c1-bound-over", D, "0x7f..=0x9f", "0x7f..=0xa0", "path-nbsp"),
    ("path-empty-segment-allowed", D, 'matches!(*p, "" | "." | "..")', 'matches!(*p, "." | "..")', "path-empty-segment"),
    ("path-dot-segment-allowed", D, 'matches!(*p, "" | "." | "..")', 'matches!(*p, "" | "..")', "path-dot"),
    ("path-dotdot-segment-allowed", D, 'matches!(*p, "" | "." | "..")', 'matches!(*p, "" | ".")', "path-dotdot"),
    ("path-git-case-sensitive", D, 'matches!(first.to_ascii_lowercase().as_str(), ".git" | ".ai-review")',
     'matches!(first, ".git" | ".ai-review")', "path-git"),
    ("path-git-allowed", D, '".git" | ".ai-review")', '".ai-review")', "path-git"),
    ("path-ai-review-allowed", D, '".git" | ".ai-review")', '".git")', "path-ai-review"),
    ("path-git-prefix-match", D, 'matches!(first.to_ascii_lowercase().as_str(), ".git" | ".ai-review")',
     'first.to_ascii_lowercase().starts_with(".git") || first.to_ascii_lowercase() == ".ai-review"', "path-git-prefix"),
    ("path-git-any-component", D, "let first = parts[0];", "let first = parts[parts.len() - 1];", "path-nested-git"),
    ("path-root-unnormalised", D, "let mut current = py_normalize(repo_root);", "let mut current = repo_root.to_path_buf();",
     "path-empty-root"),
    ("path-symlink-allowed", D,
     '            Ok(meta) if meta.file_type().is_symlink() => {\n                return Some(format!("`{part}` is a symbolic link; name the real path"));\n            }\n',
     "", "path-symlink"),
    ("path-symlink-followed", D, "match fs::symlink_metadata(&next)", "match fs::metadata(&next)", "path-broken-symlink"),
    ("path-missing-is-problem", D, "Err(e) if lstat_not_found(&e) => return None,",
     "Err(e) if lstat_not_found(&e) => return Some(inspect_problem(e)),", "path-missing"),
    ("path-lstat-error-allowed", D, "Err(e) => return Some(inspect_problem(e)),\n        }\n        let entries",
     "Err(_) => return None,\n        }\n        let entries", "path-not-directory"),
    ("path-enoent-code", D, "error.raw_os_error() == Some(2)", "error.raw_os_error() == Some(20)", "path-missing"),
    ("path-listing-error-allowed", D, "Err(e) => return Some(inspect_problem(e)),\n        };",
     "Err(_) => return None,\n        };", "path-list-permission"),
    ("path-unlisted-allowed", D, 'return Some(format!("`{part}` differs in case from the name on disk"));',
     "return None;", "path-unlisted-thread"),
    ("path-component-not-advanced", D, "        current = next;", "", "path-ancestor-symlink"),
    ("path-missing-returns-problem-at-end", D, "    None\n}\n\nfn inspect_problem",
     '    Some("problem".into())\n}\n\nfn inspect_problem', "path-ok"),
    ("path-error-uses-rust-text", D, ".map(strerror)", ".map(|e| std::io::Error::from_raw_os_error(e).to_string())",
     "path-not-directory"),
    ("path-control-order", D, "if rel.starts_with('/') {", "if rel.starts_with('/') && !rel.contains('\\x1f') {",
     "path-absolute-before-control"),
    ("decl-file-problem-dropped", D, "if path_has_problem(repo_root, file) {", "if false {",
     "ps5j-classify-declared-backlog-backlog-abs-file"),
    ("decl-roadmap-problem-dropped", D, "if path_has_problem(repo_root, roadmap) || file == roadmap {",
     "if file == roadmap {", "ps5j-classify-declared-backlog-backlog-abs-roadmap"),
    ("decl-same-path-allowed", D, "|| file == roadmap", "", "ps5j-classify-declared-backlog-backlog-same"),
    ("decl-same-path-case-insensitive", D, "|| file == roadmap", "|| file.to_lowercase() == roadmap.to_lowercase()",
     "ps5j-classify-declared-backlog-backlog-file-vs-roadmap-differ-case"),
    ("path-listing-compare-lossy", D, "name.as_bytes() == part.as_bytes()",
     "name.to_string_lossy().to_lowercase() == part.to_lowercase()", "unit:a_listed_name_matches_only_byte_for_byte"),
    ("conflict-next-step", D, "move the path out of the protected area in the `backlog` key ",
     "move the path out of the protected area ", "unit:bk1_conflict_reports_the_next_step"),
]

# These are source-observably equivalent for the existing []-returning declaration reader.
EQUIVALENT = {
    "path-git-ascii-guard-dropped": "Neither reserved directory name can be the ASCII lowercase form of a non-ASCII input.",
    "decl-roadmap-type-before-file-path": "All refusals collapse to []; the standalone loader is BK2.",
}


def main():
    scratch, output = map(lambda arg: Path(arg).resolve(), sys.argv[1:3])
    selected = set(sys.argv[3:])
    available = {m[0] for m in MUTANTS}
    if selected - available:
        raise SystemExit(f"unknown mutants: {selected - available}")
    env = os.environ | {"TMPDIR": str(scratch), "CARGO_BUILD_JOBS": "4", "PYTHONDONTWRITEBYTECODE": "1"}
    os.environ.update(env)
    report = {}
    with tempfile.TemporaryDirectory(prefix="bk1-mutants-", dir=scratch) as dest:
        workspace = Path(dest) / "rust"
        shutil.copytree(RUST, workspace, symlinks=True,
                        ignore=shutil.ignore_patterns("target", "cases", "__pycache__", ".git"))
        os.environ["PARITY_RUST_TARGET"] = str(workspace / "target/debug")
        cargo = ["cargo", "build", "--locked", "-q", "-p", "workflow-core", "--bin", "workflow-core-parity-shim"]
        subprocess.run(cargo, cwd=workspace, env=env, check=True)

        def invoke(case):
            tests = parity.discover(PARITY / "cases" / case)
            status, detail, *_ = parity.run_case("check", tests[0])
            return status, detail

        chosen = [mutant for mutant in MUTANTS if not selected or mutant[0] in selected]

        def case_id(name):
            return name if name.startswith(("ps5j-", "unit:")) else f"bk1-{name}"

        def unit_command(name):
            return ["cargo", "test", "--locked", "-q", "-p", "workflow-core", "--lib", name[5:]]

        for case in sorted({case_id(entry[-1]) for entry in chosen}):
            if case.startswith("unit:"):
                subprocess.run(unit_command(case), cwd=workspace, env=env, check=True, capture_output=True)
            else:
                status, detail = invoke(case)
                if status not in {"PASS", "DIVERGED"}:
                    raise SystemExit(f"baseline failed for {case}: {status} {detail}")

        for label, src, old, new, case in chosen:
            case = case_id(case)
            test_cmd = unit_command(case) if case.startswith("unit:") else None
            path = workspace / "crates/workflow-core/src" / src
            source = path.read_text()
            if source.count(old) != 1:
                result = {"status": "invalid mutation", "matches": source.count(old)}
            else:
                path.write_text(source.replace(old, new))
                try:
                    build = subprocess.run(cargo, cwd=workspace, env=env, capture_output=True, text=True)
                    if build.returncode:
                        result = {"status": "build failed", "detail": build.stderr[-1000:]}
                    elif test_cmd:
                        run = subprocess.run(test_cmd, cwd=workspace, env=env, capture_output=True, text=True)
                        result = {"status": "killed" if "test result: FAILED" in run.stdout else "survived",
                                  "case": case}
                    else:
                        status, detail = invoke(case)
                        result = {"status": {"FAIL": "killed", "PASS": "survived", "DIVERGED": "survived"}.get(status, status),
                                  "case": case, "detail": detail}
                finally:
                    path.write_text(source)
            report[label] = result
            print(label, result["status"], result.get("case", ""), flush=True)
            output.write_text(json.dumps(report, indent=2) + "\n")

    print(f"{sum(r['status'] == 'killed' for r in report.values())}/{len(report)} killed")
    return any(r["status"] != "killed" for r in report.values())


if __name__ == "__main__":
    sys.exit(main())
