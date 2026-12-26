//! Sentences that must not stand in the Manager's sources.

use std::fs;
use std::path::Path;

const GONE: [&str; 5] = [
    "not enforced by this release: nothing runs unattended, and retention-cleanup still needs its per-plan --confirm",
    "prune is not run unattended yet",
    "nothing runs unattended",
    "after an engine call started",
    "stopped after it started",
];

/// The text as one line, with the parts of a continued string literal joined.
fn flat(text: &str) -> String {
    let mut parts = text.split("\\\n");
    let mut joined = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        joined.push_str(part.trim_start());
    }
    joined.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn scan(folder: &Path, found: &mut Vec<String>, files: &mut usize) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            scan(&path, found, files);
        } else if path.extension().is_some_and(|e| e == "rs") {
            *files += 1;
            let text = flat(&fs::read_to_string(&path).unwrap());
            for sentence in GONE {
                if text.contains(sentence) {
                    found.push(format!("{}: {sentence}", path.display()));
                }
            }
        }
    }
}

#[test]
fn the_sources_hold_none_of_the_sentences() {
    let (mut found, mut files) = (Vec::new(), 0);
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    scan(&sources, &mut found, &mut files);
    assert!(files > 40, "{files}");
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn a_continued_literal_is_read_as_one() {
    assert_eq!(
        flat("\"nothing runs \\\n    unattended\""),
        "\"nothing runs unattended\""
    );
}
