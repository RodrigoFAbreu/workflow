//! The Manager names no checkout of the upstream repository and no home folder of a machine.

use std::fs;
use std::path::Path;

fn sources(folder: &Path, found: &mut Vec<(String, String)>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = fs::read_to_string(&path).unwrap();
            found.push((path.display().to_string(), text));
        }
    }
}

#[test]
fn no_source_names_the_upstream_checkout() {
    let mut found = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    assert!(!found.is_empty());
    let home = std::env::var("HOME").ok().filter(|h| h.len() > 1);
    for (name, text) in found {
        assert!(!text.to_lowercase().contains("repflow"), "{name}");
        if let Some(home) = &home {
            assert!(!text.contains(home.as_str()), "{name}");
        }
    }
}
