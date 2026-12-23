//! Shared by the tests that compare this crate with CPython 3.14: the interpreter and a seeded
//! generator.

use std::io::Write;
use std::process::{Command, Stdio};

/// False (the test is skipped, loudly) without Python 3.14; a failure when CI is "true".
pub fn available() -> bool {
    let found = Command::new("python3")
        .args([
            "-c",
            "import sys; sys.exit(0 if sys.version_info[:2] == (3, 14) else 1)",
        ])
        .status()
        .is_ok_and(|status| status.success());
    if !found {
        assert!(
            std::env::var("CI").as_deref() != Ok("true"),
            "CI is true but python3 is not 3.14"
        );
        eprintln!("SKIP: python3 is not 3.14");
    }
    found
}

/// Run `script` in one Python process: `cases` is its `CASES`, and it fills the list `out` with one
/// answer for each.
pub fn answers(script: &str, cases: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let script = format!(
        "import json, sys\nCASES = json.load(sys.stdin)\nout = []\n{script}\nprint(json.dumps(out))"
    );
    let mut child = Command::new("python3")
        .args(["-c", &script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("python3 starts");
    let input = serde_json::to_vec(cases).unwrap();
    child.stdin.take().unwrap().write_all(&input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "the Python script failed");
    let answers: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(answers.len(), cases.len());
    answers
}

/// Fail with the first few differences.
pub fn report(compared: usize, differences: &[String]) {
    eprintln!("compared {compared} values with Python");
    assert!(
        differences.is_empty(),
        "{} of {compared} differ, first:\n{}",
        differences.len(),
        differences[..differences.len().min(8)].join("\n")
    );
}

/// SplitMix64 with a fixed seed: the same cases in every run.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number below `n`.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    /// `text` with one to three characters replaced, inserted, removed, or cut off.
    #[allow(dead_code)] // not every test file mutates text
    pub fn mutate(&mut self, text: &str, alphabet: &[char]) -> String {
        let mut chars: Vec<char> = text.chars().collect();
        for _ in 0..=self.below(3) {
            let at = self.below(chars.len() + 1);
            let c = *self.pick(alphabet);
            match self.below(8) {
                0 => chars.truncate(at),
                1 | 2 if at < chars.len() => {
                    chars.remove(at);
                }
                3 | 4 if at < chars.len() => chars[at] = c,
                _ => chars.insert(at, c),
            }
        }
        chars.into_iter().collect()
    }
}
