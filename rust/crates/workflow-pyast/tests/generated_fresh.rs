//! `src/generated/` must be exactly what `rust/codegen/gen_pyast_tables.py`
//! writes under the reference interpreter, and the vendored grammar files must
//! match their pins in `grammar/PINS.sha256`. Skipped without CPython 3.14
//! (and a failure when CI is "true").

mod common;

use std::process::Command;

use common::{crate_dir, reference_python, skip};

#[test]
fn generated_tables_are_fresh_and_vendored_files_pinned() {
    if !reference_python() {
        skip("python3 is not CPython 3.14 with Unicode 16.0.0");
        return;
    }
    let generator = crate_dir().join("../../codegen/gen_pyast_tables.py");
    let out = Command::new("python3")
        .arg("-I")
        .arg(&generator)
        .arg("--check")
        .output()
        .expect("generator runs");
    assert!(
        out.status.success(),
        "gen_pyast_tables.py --check failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
