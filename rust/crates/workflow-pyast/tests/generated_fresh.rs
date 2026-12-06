//! `src/generated/` must be exactly what the generators write, the vendored
//! grammar files must match their pins (`grammar/PINS.sha256`), the parser's
//! structure must be the one of CPython's `Parser/parser.c`
//! (`grammar/parser_c_rules.txt`, checked by `gen_pyast_parser.py`), and every
//! AST kind must have the reference interpreter's `_fields` and
//! `_attributes`. Skipped without CPython 3.14.10 (and a failure when CI is
//! "true").

mod common;

use std::process::Command;

use common::{crate_dir, reference_python, run_python, skip};
use workflow_pyast::ast::Kind;
use workflow_pyast::generated::ast::ALL_KINDS;

fn check(generator: &str) {
    let path = crate_dir().join("../../codegen").join(generator);
    let out = Command::new("python3")
        .arg("-I")
        .arg(&path)
        .arg("--check")
        .output()
        .expect("generator runs");
    assert!(
        out.status.success(),
        "{generator} --check failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn generated_tables_are_fresh_and_vendored_files_pinned() {
    if !reference_python() {
        skip("python3 is not CPython 3.14.10 with Unicode 16.0.0");
        return;
    }
    check("gen_pyast_tables.py");
}

#[test]
fn generated_parser_is_fresh_and_matches_parser_c() {
    if !reference_python() {
        skip("python3 is not CPython 3.14.10 with Unicode 16.0.0");
        return;
    }
    check("gen_pyast_parser.py");
}

#[test]
fn ast_kinds_have_the_reference_fields() {
    if !reference_python() {
        skip("python3 is not CPython 3.14.10 with Unicode 16.0.0");
        return;
    }
    let script = crate_dir().join("../../codegen/pyast_ast_fields.py");
    let want = String::from_utf8(run_python(&script, &[])).expect("utf-8");
    let mut got = String::new();
    for k in ALL_KINDS {
        let k: Kind = k;
        let fields: Vec<&str> = k.fields().iter().map(|f| f.name).collect();
        got += &format!("{} {} {}\n", k.name(), fields.join(","), k.located());
    }
    assert_eq!(got, want);
}
