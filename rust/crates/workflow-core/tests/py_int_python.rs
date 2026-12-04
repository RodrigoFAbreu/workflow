//! `pyfmt::int_of_digits`, `is_digit` and `py_repr_code_points` against CPython
//! 3.14 over every code point (bounded: one Python process, 0x110000 iterations).
//! Skipped with a message under another Python or none (a failure when CI is "true").

use std::process::Command;

use workflow_core::pyfmt::{int_of_digits, is_digit, py_repr_code_points};

fn python_314() -> bool {
    Command::new("python3")
        .args([
            "-c",
            "import sys; sys.exit(0 if sys.version_info[:2]==(3,14) else 1)",
        ])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[test]
fn digits_and_int_agree_with_python_for_every_code_point() {
    if !python_314() {
        assert!(
            std::env::var("CI").as_deref() != Ok("true"),
            "CI is true but python3 is not 3.14"
        );
        eprintln!("SKIP: python3 is not 3.14");
        return;
    }
    let script = "
import sys
out = []
for cp in range(0x110000):
    ch = chr(cp)
    if not ch.isdigit():
        continue
    try:
        out.append('%d %d' % (cp, int(ch)))
    except ValueError:
        out.append('%d x' % cp)
sys.stdout.write('\\n'.join(out))
";
    let out = Command::new("python3")
        .args(["-c", script])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let mut seen = 0usize;
    for line in text.lines() {
        let (cp, want) = line.split_once(' ').unwrap();
        let c = char::from_u32(cp.parse().unwrap()).unwrap();
        assert!(is_digit(c), "U+{cp} isdigit");
        match (want, int_of_digits(&c.to_string())) {
            ("x", Err(m)) => assert!(m.starts_with("invalid literal for int() with base 10: ")),
            (v, Ok(got)) => assert_eq!(got, v, "U+{cp}"),
            (w, got) => panic!("U+{cp}: python {w}, rust {got:?}"),
        }
        seen += 1;
    }
    let rust_count = (0..0x110000u32)
        .filter_map(char::from_u32)
        .filter(|c| is_digit(*c))
        .count();
    assert_eq!(
        seen, rust_count,
        "no extra isdigit code points on the Rust side"
    );
}

#[test]
fn repr_of_code_points_matches_python_for_quotes_and_surrogates() {
    if !python_314() {
        eprintln!("SKIP: python3 is not 3.14");
        return;
    }
    let cases: [&[u32]; 6] = [
        &[0x61, 0xdcff],
        &[0x27, 0x61],
        &[0x27, 0x22, 0xdc80],
        &[0x22, 0xd800, 0x10, 0x7f, 0xe9, 0x2028],
        &[0x5c, 0x0a, 0x09, 0x0d, 0x1f600],
        &[],
    ];
    for units in cases {
        let list = units
            .iter()
            .map(|u| u.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let script = format!("import sys; sys.stdout.buffer.write(repr(''.join(map(chr,[{list}]))).encode('utf-8','backslashreplace'))");
        let out = Command::new("python3")
            .args(["-c", &script])
            .output()
            .unwrap();
        let want = String::from_utf8(out.stdout).unwrap();
        assert_eq!(py_repr_code_points(units), want, "{units:x?}");
    }
}
