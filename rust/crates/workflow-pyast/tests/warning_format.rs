//! `Warning::format` against CPython 3.14.10's `warnings.formatwarning(...,
//! line="")` for the warnings a parse emits. Skipped without the reference
//! interpreter (and a failure when CI is "true").

mod common;

use std::process::Command;

use common::{reference_python, skip};
use workflow_pyast::{parse, Options};

#[test]
fn warning_text_matches_formatwarning() {
    if !reference_python() {
        skip("python3 is not CPython 3.14.10 with Unicode 16.0.0");
        return;
    }
    let source = "x = '\\d'\ny = 1if 1 else 2\nz = b'\\777'\n";
    for filename in ["pkg/mod.py", "/abs/path/é.py", "<unknown>"] {
        let parsed = parse(source, filename, Options::default()).expect("parses");
        let got: String = parsed.warnings.iter().map(|w| w.format(filename)).collect();
        let script = "import ast, sys, warnings\n\
            src, fn = sys.argv[1], sys.argv[2]\n\
            with warnings.catch_warnings(record=True) as ws:\n\
            \x20   warnings.simplefilter('always')\n\
            \x20   ast.parse(src, filename=fn)\n\
            sys.stdout.write(''.join(warnings.formatwarning(w.message, w.category, w.filename, w.lineno, line='') for w in ws))\n";
        let out = Command::new("python3")
            .args(["-I", "-c", script, source, filename])
            .output()
            .expect("python3 runs");
        assert!(out.status.success());
        assert_eq!(got, String::from_utf8(out.stdout).expect("utf-8"));
        assert_eq!(parsed.warnings.len(), 3);
    }
}
