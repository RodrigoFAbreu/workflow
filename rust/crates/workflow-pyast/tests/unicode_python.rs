//! The Unicode functions against CPython 3.14's `unicodedata` (Unicode 16.0.0),
//! over what `tools/oracle.py unicode` writes: NFKC of every code point and of
//! seeded mixed strings, and `\N{...}` name lookup for every character name, the
//! aliases, the algorithmic families and spelling variants. Skipped without the
//! reference interpreter (and a failure when CI is "true").

mod common;

use std::collections::HashMap;

use common::{crate_dir, reference_python, run_python, skip};
use workflow_pyast::unicode::{lookup_name, nfkc};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

fn text(s: &str) -> String {
    String::from_utf8(unhex(s)).expect("utf-8")
}

#[test]
fn unicode_functions_match_unicodedata() {
    if !reference_python() {
        skip("python3 is not CPython 3.14 with Unicode 16.0.0");
        return;
    }
    let seed = std::env::var("PYAST_SEED").unwrap_or_else(|_| "0".to_owned());
    let data = run_python(
        &crate_dir().join("tools/oracle.py"),
        &["unicode", "--seed", &seed],
    );
    let data = String::from_utf8(data).expect("utf-8");
    let mut changed: HashMap<u32, String> = HashMap::new();
    let mut failures: Vec<String> = Vec::new();
    let (mut strings, mut names) = (0, 0);
    for line in data.lines() {
        let parts: Vec<&str> = line.split(' ').collect();
        match parts[0] {
            "N" => {
                changed.insert(
                    u32::from_str_radix(parts[1], 16).expect("hex"),
                    text(parts[2]),
                );
            }
            "S" => {
                strings += 1;
                let (input, want) = (text(parts[1]), text(parts[2]));
                let got = nfkc(&input);
                if got != want {
                    failures.push(format!("nfkc({input:?}) = {got:?}, want {want:?}"));
                }
            }
            "L" => {
                names += 1;
                let name = unhex(parts[1]);
                let want = if parts[2] == "-" {
                    None
                } else {
                    Some(u32::from_str_radix(parts[2], 16).expect("hex"))
                };
                let got = lookup_name(&name);
                if got != want {
                    failures.push(format!(
                        "lookup({:?}) = {got:?}, want {want:?}",
                        String::from_utf8_lossy(&name)
                    ));
                }
            }
            other => panic!("unknown oracle line {other}"),
        }
    }
    for cp in (0..0x11_0000u32).filter(|cp| !(0xD800..0xE000).contains(cp)) {
        let c = char::from_u32(cp).expect("scalar value").to_string();
        let want = changed.get(&cp).cloned().unwrap_or_else(|| c.clone());
        let got = nfkc(&c);
        if got != want {
            failures.push(format!("nfkc(U+{cp:04X}) = {got:?}, want {want:?}"));
        }
    }
    for f in failures.iter().take(20) {
        eprintln!("{f}");
    }
    assert!(failures.is_empty(), "{} differences", failures.len());
    assert!(
        strings >= 20000 && names >= 400_000,
        "oracle output too small"
    );
}
