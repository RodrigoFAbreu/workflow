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
        json.loads(t)
        out.append(["ok", ""])
    except json.JSONDecodeError as e:
        out.append(["JSONDecodeError", str(e)])
    except ValueError as e:
        out.append(["ValueError", str(e)])
    except RecursionError as e:
        out.append(["RecursionError", ""])
print(json.dumps(out))
"#;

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
            (Ok(_), "ok") => true,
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
