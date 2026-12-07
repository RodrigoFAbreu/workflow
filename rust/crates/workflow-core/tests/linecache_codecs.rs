//! Step 5g: `src/linecache_codecs.rs` against the running interpreter's `codecs.lookup`
//! (`rust/codegen/gen_linecache_codecs.py --print`). Skipped with a message when `python3` is
//! absent.

use std::path::PathBuf;
use std::process::Command;

#[test]
fn codec_names_are_the_generated_ones() {
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let script = crate_dir.join("../../codegen/gen_linecache_codecs.py");
    let out = match Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(&script)
        .arg("--print")
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            eprintln!("skipped: python3 not runnable: {e}");
            return;
        }
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let committed = std::fs::read(crate_dir.join("src/linecache_codecs.rs")).unwrap();
    assert!(
        out.stdout == committed,
        "linecache_codecs.rs is stale: rerun gen_linecache_codecs.py --write"
    );
}
