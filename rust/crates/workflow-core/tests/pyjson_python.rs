//! `pyjson::loads` against the real `json.loads` of Python 3.14: every prefix
//! of a few documents plus single-byte mutations must give the same class and
//! text. Skipped, loudly, without Python 3.14.

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;
use workflow_core::pyjson::{loads, LoadsError};

const PY: &str = r#"
import json, sys
out = []
for t in json.load(sys.stdin):
    try:
        v = json.loads(t)
        try:
            out.append(["ok", json.dumps(v, ensure_ascii=True, separators=(",", ":"))])
        except Exception:
            out.append(["ok", ""])
    except json.JSONDecodeError as e:
        out.append(["JSONDecodeError", str(e)])
    except ValueError as e:
        out.append(["ValueError", str(e)])
    except RecursionError as e:
        out.append(["RecursionError", ""])
print(json.dumps(out))
"#;

/// The value keeps the token `-0` (D-008 canonicalises it when writing); Python's int is `0`.
fn canon(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        let prev_digit = i > 0 && b[i - 1].is_ascii_digit();
        let next = b.get(i + 2).copied().unwrap_or(b' ');
        if b[i] == b'-'
            && b.get(i + 1) == Some(&b'0')
            && !prev_digit
            && !next.is_ascii_digit()
            && next != b'.'
        {
            out.push('0');
            i += 2;
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    out
}

/// `ensure_ascii=True`: everything outside space..`~` becomes lowercase `\uXXXX` (UTF-16 units).
fn ascii(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if (' '..='~').contains(&c) || c < ' ' {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for u in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    out
}

fn corpus() -> Vec<String> {
    let docs = [
        "{\"work_items\": {\"a\": {\"checkpoints\": {\"c1\": {\"status\": \"COMPLETE\"}}}, \"b\": [1, -2, true, false, null]}}\n",
        "[\"x\\u00e9\\ud83d\\ude00\\n\\\"\\/\", \"\\u12\", 12345678901234567890]",
        "{\"k\":\n  [1,\n   2 ],\n \"é\": \"ü\" }",
        "  [ -0 , 0 , -1 , 10 ]  ",
        "[1.5, 2e3, NaN, -Infinity, Infinity]",
        "{\"a\":1,}",
        "[1,2,]",
        "01",
        "-",
        "nul",
        "\"\\x\"",
        "\"abc\ndef\"",
        "\u{feff}{}",
        // Named vectors: trailing and missing commas, bad escapes, control
        // characters, a BOM, empty and whitespace-only input, and multi-line
        // documents so that line and column differ from the char offset.
        "{\"a\": 1,\n \"b\": 2,\n}",
        "[1,\n 2,\n 3,\n]",
        "{\"a\": 1\n \"b\": 2}",
        "[1 2]",
        "[1,, 2]",
        "{\"a\" 1}",
        "{\"a\": }",
        "{,}",
        "[,]",
        "{\"a\":1}}",
        "{\"a\": \"\\q\"}",
        "{\"a\": \"\\u12G4\"}",
        "{\"a\": \"\\ud800\\u12\"}",
        "{\"a\": \"line\nbreak\"}",
        "{\"a\": \"tab\there\"}",
        "{\"a\": \"nul\u{0}x\"}",
        "{\"a\": \"unterminated",
        "\u{feff}[1]",
        "\u{feff}",
        "",
        " ",
        "\n\n\t \r\n",
        "{\"a\":\n\n   [1,\n   2,,]}",
        "{\"dup\": 1, \"x\": 2, \"dup\": 3}",
        "{\"é\": \"ü\n\", \"z\": [ ]}",
        "[1, 2, 3",
        "{\"a\": [1, 2",
        "{\"a\"",
        "{\"a\":",
        "{\"a\": 1",
        "{\"a\": 1,",
        "[",
        "{",
        "[[[",
        "tru",
        "-",
        "-x",
        "1e",
        "1.",
        ".5",
        "+1",
        "0x10",
        "\u{0}",
        "'a'",
    ];
    let mut out = Vec::new();
    for d in docs {
        let chars: Vec<char> = d.chars().collect();
        for n in 0..=chars.len() {
            out.push(chars[..n].iter().collect());
        }
        for i in 0..chars.len() {
            for rep in [
                '"', '\\', ',', ':', '}', ']', '{', '[', ' ', '0', '-', 'u', '\n', 'x', '\u{1}',
            ] {
                let mut c = chars.clone();
                c[i] = rep;
                out.push(c.iter().collect());
                let mut c = chars.clone();
                c.insert(i, rep);
                out.push(c.iter().collect());
            }
        }
    }
    // Deeper than the state reader accepts: Python keeps scanning, so a later
    // syntax error or a truncation is still a JSONDecodeError.
    out.push(format!("{}x", "[".repeat(200)));
    out.push("[".repeat(200));
    out.push(format!("{}1", "[".repeat(200)));
    out.push(format!("{}1{}", "[".repeat(200), "]".repeat(199)));
    out.push(format!("{}1{}", "[".repeat(200), "]".repeat(200)));
    out.push(format!("{}1{}x", "[".repeat(200), "]".repeat(200)));
    out.push(format!("{}1,]", "[".repeat(150)));
    out.push(format!("{}\"a\": x", "{\"k\": ".repeat(150)));
    out.push(format!(
        "{}\"a\": 1{}",
        "{\"k\": ".repeat(130),
        "}".repeat(130)
    ));
    out.push("1".repeat(4300));
    out.push("1".repeat(4301));
    out.push(format!("[{}, x", "1".repeat(4301)));
    out.push(format!("[x, {}", "1".repeat(4301)));
    out.push(format!("-{}", "7".repeat(4300)));
    out.sort();
    out.dedup();
    out
}

#[test]
fn loads_matches_json_loads() {
    let version = Command::new("python3")
        .args(["-c", "import sys; print('%d.%d' % sys.version_info[:2])"])
        .output();
    match version {
        Ok(v) if String::from_utf8_lossy(&v.stdout).trim() == "3.14" => {}
        _ => {
            eprintln!("SKIP: python3 is not 3.14");
            return;
        }
    }
    let texts = corpus();
    let mut child = Command::new("python3")
        .args(["-c", PY])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("python runs");
    let input = serde_json::to_vec(&texts).unwrap();
    child.stdin.take().unwrap().write_all(&input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let want: Vec<Vec<String>> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(want.len(), texts.len());
    let mut bad = Vec::new();
    let mut compared = 0;
    for (t, w) in texts.iter().zip(&want) {
        let got: Result<Value, LoadsError> = loads(t);
        let ok = match (&got, w[0].as_str()) {
            (Ok(v), "ok") => {
                // Same value, same key order (duplicates: first position, last value).
                // Python's compact dumps against the value's own compact text: no
                // second parse, so a deep document needs no recursion limit.
                if canon(&ascii(&v.to_string())) == canon(&w[1]) {
                    true
                } else {
                    bad.push(format!("{t:?}\n  rust {v}\n  py   {}", w[1]));
                    false
                }
            }
            // Python accepts, the state reader refuses (D-007).
            (Err(LoadsError::OutOfDomain(_)), "ok") => true,
            (Err(LoadsError::OutOfDomain(_)), "RecursionError") => true,
            (Err(e), class) => e.class_name() == class && e.message() == w[1],
            _ => false,
        };
        if matches!(got, Err(LoadsError::Decode(_) | LoadsError::Value(_))) {
            compared += 1;
        }
        if !ok {
            bad.push(format!("{t:?}\n  rust {got:?}\n  py   {w:?}"));
        }
    }
    assert!(compared > 1000, "only {compared} error texts compared");
    assert!(
        bad.is_empty(),
        "{} mismatches, first:\n{}",
        bad.len(),
        bad.iter().take(8).cloned().collect::<Vec<_>>().join("\n")
    );
}

const PY_BYTES: &str = r#"
import json, sys, base64
out = []
for b in json.load(sys.stdin):
    raw = base64.b64decode(b)
    try:
        v = json.loads(raw)
        out.append(["ok", json.dumps(v, ensure_ascii=True)])
    except json.JSONDecodeError as e:
        out.append(["JSONDecodeError", str(e)])
    except UnicodeDecodeError as e:
        out.append(["UnicodeDecodeError", str(e)])
    except ValueError as e:
        out.append(["ValueError", str(e)])
print(json.dumps(out))
"#;

/// `json.loads(bytes)`: the encoding detection, one BOM stripped by `utf-8-sig`
/// (a second one stays in the text), `surrogatepass`, strict UTF-8 errors.
#[test]
fn loads_bytes_matches_json_loads() {
    use workflow_core::pyjson::{loads_bytes, LoadsBytesError};
    match Command::new("python3")
        .args(["-c", "import sys; print('%d.%d' % sys.version_info[:2])"])
        .output()
    {
        Ok(v) if String::from_utf8_lossy(&v.stdout).trim() == "3.14" => {}
        _ => {
            eprintln!("SKIP: python3 is not 3.14");
            return;
        }
    }
    let bom: &[u8] = b"\xef\xbb\xbf";
    let cases: Vec<Vec<u8>> = vec![
        [bom, b"1"].concat(),
        [bom, bom, b"1"].concat(),
        [bom, bom].concat(),
        bom.to_vec(),
        [bom, b"{\"a\": [1, 2]}"].concat(),
        [bom, b"{\"a\": [1, 2,]}"].concat(),
        [bom, b" \n"].concat(),
        b"".to_vec(),
        b" ".to_vec(),
        b"{}".to_vec(),
        b"{\"a\": 1".to_vec(),
        b"\xff{}".to_vec(),
        b"{\"a\": \"\xc3\"}".to_vec(),
        b"{\"a\": \"\xe2\x82\"}".to_vec(),
        b"[\"\xed\xa0\x80\"]".to_vec(),
        b"[\"\xed\xbf\xbf\"]".to_vec(),
        b"[\"\xf0\x9f\x98\x80\"]".to_vec(),
        b"[\"\xc0\x80\"]".to_vec(),
        b"[\"\xf4\x90\x80\x80\"]".to_vec(),
    ];
    let enc: Vec<String> = cases.iter().map(|c| b64(c)).collect();
    let mut child = Command::new("python3")
        .args(["-c", PY_BYTES])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&enc).unwrap())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let want: Vec<Vec<String>> = serde_json::from_slice(&out.stdout).unwrap();
    let mut bad = Vec::new();
    for (raw, w) in cases.iter().zip(&want) {
        let got = loads_bytes(raw);
        let ok = match (&got, w[0].as_str()) {
            (Ok(_), "ok") => true,
            // Python accepts an encoded surrogate; the reader refuses it (DIV-LONE-SURROGATE).
            (Err(LoadsBytesError::Loads(LoadsError::OutOfDomain(_))), "ok") => true,
            (Err(LoadsBytesError::Loads(e)), class) => {
                e.class_name() == class && e.message() == w[1]
            }
            (Err(LoadsBytesError::Unicode(e)), "UnicodeDecodeError") => e.to_string() == w[1],
            _ => false,
        };
        if !ok {
            bad.push(format!("{raw:?}\n  rust {got:?}\n  py   {w:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

fn b64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for ch in b.chunks(3) {
        let n = (u32::from(ch[0]) << 16)
            | (u32::from(*ch.get(1).unwrap_or(&0)) << 8)
            | u32::from(*ch.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= ch.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}
