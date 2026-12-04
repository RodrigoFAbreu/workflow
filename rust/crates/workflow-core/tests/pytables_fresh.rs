//! `src/pytables.rs` must be exactly what `tools/gen_py_tables.py` prints
//! under Python 3.14 (the reference version). Skipped with a message under
//! another Python or none.

use std::path::Path;
use std::process::Command;

/// A skip, or a failure when CI is "true": a gated test must not pass silently there.
fn skip(reason: &str) {
    assert!(
        std::env::var("CI").as_deref() != Ok("true"),
        "CI is true but: {reason}"
    );
    eprintln!("SKIP: {reason}");
}

#[test]
fn committed_tables_equal_the_generator_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let version = Command::new("python3")
        .args(["-c", "import sys; print('%d.%d' % sys.version_info[:2])"])
        .output();
    let Ok(version) = version else {
        skip("python3 not runnable");
        return;
    };
    if String::from_utf8_lossy(&version.stdout).trim() != "3.14" {
        skip("python3 is not 3.14");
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

fn python_314() -> bool {
    Command::new("python3")
        .args([
            "-c",
            "import sys; sys.exit(sys.version_info[:2] != (3, 14))",
        ])
        .status()
        .is_ok_and(|s| s.success())
}

/// `py_lower` over every code point, and over strings that exercise the final-sigma rule,
/// against `str.lower()` of Python 3.14.
#[test]
fn py_lower_equals_python_for_every_code_point_and_sigma_contexts() {
    if !python_314() {
        skip("python3 is not 3.14");
        return;
    }
    let script = r#"
import sys
for cp in range(0x110000):
    if 0xD800 <= cp < 0xE000:
        continue
    c = chr(cp)
    sys.stdout.write("%x %s\n" % (cp, c.lower().encode("utf-8").hex()))
"#;
    let out = Command::new("python3")
        .args(["-c", script])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let mut n = 0;
    for line in text.lines() {
        let (cp, hex) = line.split_once(' ').unwrap();
        let c = char::from_u32(u32::from_str_radix(cp, 16).unwrap()).unwrap();
        let want: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        // a lone Σ lowers to σ; the sigma rule needs context
        assert_eq!(
            workflow_core::pyfmt::py_lower(&c.to_string()).into_bytes(),
            want,
            "U+{cp}"
        );
        n += 1;
    }
    assert_eq!(n, 0x110000 - 0x800);

    let samples = [
        "ΑΣ",
        "ΑΣ Β",
        "Σ",
        "ΑΣΑ",
        "Α.Σ",
        "Α.Σ.Α",
        "ΑΣ.",
        "ΑΣ.Α",
        "a\u{301}Σ",
        "ΑΣ\u{301}",
        "ΑΣ\u{301}Β",
        "1Σ",
        "ΣΣ",
        "ΑΣΣ",
        "İSTANBUL",
        "K\u{212a}",
        "ǅ",
        "ẞ",
        "Ω\u{2126}",
        "AΣ'a",
        "AΣ'",
        "ªΣ",
        "Aª Σ",
        "ΑΣ\u{ad}Β",
    ];
    let py = "import sys,json; print(json.dumps([s.lower() for s in json.load(sys.stdin)], ensure_ascii=False))";
    let mut child = Command::new("python3")
        .args(["-c", py])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        child.stdin.as_mut().unwrap(),
        serde_json::to_string(&samples).unwrap().as_bytes(),
    )
    .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let want: Vec<String> = serde_json::from_slice(&out.stdout).unwrap();
    for (s, w) in samples.iter().zip(want) {
        assert_eq!(workflow_core::pyfmt::py_lower(s), w, "{s:?}");
    }
}
