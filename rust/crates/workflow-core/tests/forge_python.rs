//! The forge slice's Python behaviours against the real Python 3.14:
//! - `pyfmt::datetime::fromisoformat` (and `forge::check_time`) against `datetime.fromisoformat` over a
//!   generated corpus (the documented forms, their boundaries, and random strings over the
//!   characters the C parser treats specially);
//! - `py_upper` against `str.upper()` for every code point;
//! - `CS_PATH` against `os.confstr("CS_PATH")`.
//!
//! Skipped with a message (a failure when CI is "true", like the other Python-gated tests)
//! when python3 is not 3.14. The Python is the frozen `scripts/` (`tests/frozen/mod.rs`).

mod frozen;

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;
use workflow_core::forge::{check_time, CS_PATH};
use workflow_core::pyfmt::datetime::{fromisoformat, Parsed};

fn skip(reason: &str) {
    assert!(
        std::env::var("CI").as_deref() != Ok("true"),
        "CI is true but: {reason}"
    );
    eprintln!("SKIP: {reason}");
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

fn python(script: &str, input: &[u8]) -> Vec<u8> {
    let mut child = Command::new("python3")
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    out.stdout
}

const PY_ISO: &str = r#"
import json, sys
from datetime import datetime, timezone
import workflow_forge as f
FIRST = datetime(1, 1, 1, tzinfo=timezone.utc)
def us(m):
    d = m - FIRST
    return (d.days * 86400 + d.seconds) * 1000000 + d.microseconds
out = []
for t in json.load(sys.stdin):
    try:
        m = datetime.fromisoformat(t)
        r = "N" if m.tzinfo is None else str(us(m))
    except ValueError:
        r = "I"
    c = f._check_time(t)
    out.append([r, None if c is None else us(c)])
print(json.dumps(out))
"#;

/// A tiny deterministic generator (xorshift).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[(self.next() % items.len() as u64) as usize]
    }
}

fn corpus() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let dates = [
        "2026-01-02",
        "20260102",
        "2026-W01",
        "2026W01",
        "2026-W01-3",
        "2026W013",
        "2026-W53",
        "2020-W53",
        "2015-W53-7",
        "2026-W00",
        "2026-W01-0",
        "2026-W01-8",
        "0001-01-01",
        "9999-12-31",
        "0000-01-01",
        "2024-02-29",
        "2023-02-29",
        "2026-00-10",
        "2026-13-01",
        "2026-01-00",
        "2026-01-32",
        "2026-1-02",
        "2026/01/02",
        "202601-02",
        "2026-0102",
        "9999-W52-5",
        "9999-W52-6",
        "0001-W01-1",
        "2026-W01-",
        "2026W1",
        "2026-12-31",
        "2004-W53-7",
    ];
    let seps = [
        "T",
        " ",
        "t",
        "x",
        "1",
        "-",
        "\u{e9}",
        "\u{2028}",
        "\u{1f600}",
        "\u{0}",
        "Z",
        ":",
    ];
    let times = [
        "",
        "00",
        "0000",
        "000000",
        "00:00",
        "00:00:00",
        "23:59:59",
        "23:59:59.999999",
        "23:59:59.9999999",
        "12:34:56.7",
        "12:34:56,7",
        "12:34:56.",
        "12:34.5",
        "12.5",
        "123456789",
        "1234567",
        "24:00",
        "24:00:00",
        "24:00:00.000001",
        "24:01",
        "25:00",
        "12:60",
        "12:00:60",
        "1",
        "12:3",
        "12:34:5",
        "12::34",
        "12:34:",
        "1234:56",
        "12:3456",
        "12:34:56:78",
        "\u{0}",
        "12:34\u{0}",
        "12:34:56.123456789012",
    ];
    let zones = [
        "",
        "Z",
        "+00:00",
        "-00:00",
        "+01:00",
        "-01:00",
        "+0100",
        "+01",
        "+23:59:59.999999",
        "-23:59:59.999999",
        "+24:00",
        "-24:00",
        "+00:99",
        "+99:99",
        "+05:30:15",
        "+05:30:15.5",
        "+",
        "-",
        "Z0",
        "ZZ",
        "+01:00Z",
        "z",
        "+1",
        "+01:0",
        "+01:00:",
        "Z\u{0}x",
    ];
    for d in dates {
        out.push(d.to_string());
        for s in seps {
            for t in times {
                for z in ["", "Z", "+01:00", "-05:30"] {
                    out.push(format!("{d}{s}{t}{z}"));
                }
            }
        }
        for z in zones {
            out.push(format!("{d}T12:00{z}"));
            out.push(format!("{d}T{z}"));
        }
    }
    for edge in [
        "0001-01-01T00:00:00+00:00",
        "0001-01-01T00:00:00.000001+00:00",
        "0001-01-01T00:00:00-00:00:00.000001",
        "0001-01-01T00:00:00+00:00:00.000001",
        "0001-01-01T05:00:00+05:00",
        "0001-01-01T05:00:00+04:59",
        "9999-12-31T23:59:59.999999+00:00",
        "9999-12-31T23:59:59.999999-00:00:00.000001",
        "9999-12-31T23:59:59.999999Z",
        "9999-12-31T24:00:00+00:00",
        "2026-01-31T24:00Z",
        "2026-12-31T24:00Z",
        "2026-02-28T24:00Z",
        "2024-02-28T24:00Z",
        "2026-01-00T24:00Z",
        "2026-04-31T24:00Z",
        "2026-W01-1T24:00Z",
        "short",
        "abcdefg",
        "2026-01",
        "2026-01-",
        "2026-W01-2T10",
        "2026-W01-23",
        "2026-W01-234",
        "2026W0123",
        "2026W01234",
        "2026W012345",
        "2026W0123456",
        "\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}",
        "2026-01-02\u{e9}",
        "2026-01-02T12:00\u{e9}",
        "\u{ff12}\u{ff10}\u{ff12}\u{ff16}-01-02",
    ] {
        out.push(edge.to_string());
    }
    let atoms = [
        "0", "1", "2", "3", "5", "9", "-", "+", ":", ".", ",", "W", "T", "Z", " ", "\u{0}",
        "\u{e9}", "12", "00", "2026", "-W", "24", "59", "60",
    ];
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..60_000 {
        let n = 3 + rng.next() % 12;
        let mut s = String::new();
        for _ in 0..n {
            s.push_str(rng.pick(&atoms));
        }
        out.push(s);
    }
    // Random tails after well-formed dates exercise the time and offset parser.
    for _ in 0..40_000 {
        let mut s = rng.pick(&dates).to_string();
        s.push_str(rng.pick(&seps));
        let n = rng.next() % 10;
        for _ in 0..n {
            s.push_str(rng.pick(&atoms));
        }
        out.push(s);
    }
    out
}

#[test]
fn fromisoformat_and_check_time_equal_python() {
    if !python_314() {
        skip("python3 is not 3.14");
        return;
    }
    let Some(scripts) = frozen::scripts() else {
        skip("the frozen scripts/ is unavailable");
        return;
    };
    let inputs = corpus();
    let scripts = scripts.display().to_string();
    let script = format!(
        "import sys; sys.dont_write_bytecode = True; sys.path.insert(0, {scripts:?})\n{PY_ISO}"
    );
    let out = python(&script, &serde_json::to_vec(&inputs).unwrap());
    let answers: Vec<Value> = serde_json::from_slice(&out).unwrap();
    assert_eq!(answers.len(), inputs.len());
    let mut kinds = [0usize; 3];
    for (text, want) in inputs.iter().zip(&answers) {
        let got = match fromisoformat(text) {
            Parsed::Invalid => {
                kinds[0] += 1;
                "I".to_string()
            }
            Parsed::Naive => {
                kinds[1] += 1;
                "N".to_string()
            }
            Parsed::Aware(m) => {
                kinds[2] += 1;
                m.to_string()
            }
        };
        assert_eq!(got, want[0].as_str().unwrap(), "fromisoformat({text:?})");
        let checked = check_time(&Value::String(text.clone())).map(|m| m.to_string());
        let want_checked = want[1].as_i64().map(|m| m.to_string());
        assert_eq!(checked, want_checked, "_check_time({text:?})");
    }
    eprintln!(
        "fromisoformat corpus: {} inputs, invalid/naive/aware {kinds:?}",
        inputs.len()
    );
    // the corpus reaches all three outcomes in quantity
    assert!(kinds.iter().all(|k| *k > 1000), "{kinds:?}");
}

#[test]
fn py_upper_equals_python_for_every_code_point() {
    if !python_314() {
        skip("python3 is not 3.14");
        return;
    }
    let script = r#"
import sys
for cp in range(0x110000):
    if 0xD800 <= cp < 0xE000:
        continue
    sys.stdout.write("%x %s\n" % (cp, chr(cp).upper().encode("utf-8").hex()))
"#;
    let out = python(script, b"");
    let text = String::from_utf8(out).unwrap();
    let mut n = 0;
    for line in text.lines() {
        let (cp, hex) = line.split_once(' ').unwrap();
        let c = char::from_u32(u32::from_str_radix(cp, 16).unwrap()).unwrap();
        let want: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        assert_eq!(
            workflow_core::pyfmt::py_upper(&c.to_string()).as_bytes(),
            &want[..],
            "U+{cp}"
        );
        n += 1;
    }
    assert!(n > 1_000_000);
}

#[test]
fn cs_path_is_python_s_confstr() {
    if !python_314() {
        skip("python3 is not 3.14");
        return;
    }
    let out = python(
        "import os, sys; sys.stdout.write(os.confstr('CS_PATH'))",
        b"",
    );
    assert_eq!(String::from_utf8(out).unwrap(), CS_PATH);
}
