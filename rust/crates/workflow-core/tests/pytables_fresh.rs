//! `src/pytables.rs` must be exactly what `tools/gen_py_tables.py` prints
//! under Python 3.14 (the reference version). Skipped with a message under
//! another Python or none.

use std::path::Path;
use std::process::Command;

#[test]
fn committed_tables_equal_the_generator_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let version = Command::new("python3")
        .args(["-c", "import sys; print('%d.%d' % sys.version_info[:2])"])
        .output();
    let Ok(version) = version else {
        eprintln!("SKIP: python3 not runnable");
        return;
    };
    if String::from_utf8_lossy(&version.stdout).trim() != "3.14" {
        eprintln!("SKIP: python3 is not 3.14");
        return;
    }
    let out = Command::new("python3")
        .arg(root.join("tools/gen_py_tables.py"))
        .output()
        .expect("generator runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let committed = std::fs::read(root.join("src/pytables.rs")).unwrap();
    assert!(
        committed == out.stdout,
        "src/pytables.rs is stale; run tools/gen_py_tables.py > src/pytables.rs"
    );
}
