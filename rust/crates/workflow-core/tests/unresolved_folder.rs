//! A program that would start in a folder that cannot be resolved. One test only: it deletes the working
//! directory of this process.

#![cfg(unix)]

mod scene;

use std::path::Path;

use scene::Scene;
use serde_json::json;
use workflow_core::forge::{DefaultRun, GhRunner};
use workflow_core::git::{probe, GitRunner, SystemGit, Timeout};

const NO_FOLDER: &str = "FileNotFoundError: [Errno 2] No such file or directory";
const NUL_IN_FOLDER: &str = "ValueError: lstat: embedded null character in path";
const NUL: &str = "ValueError: embedded null byte";

fn asked(git: &dyn GitRunner, folder: &Path, args: &[&str]) -> String {
    match probe(git, folder, args) {
        Ok(done) => format!("status {}", done.status),
        Err(error) => format!("{}: {error}", error.class_name()),
    }
}

fn gh(folder: &str) -> String {
    let argv = [json!("/bin/true")];
    match DefaultRun.run_for(Path::new(folder), &argv, Timeout::Int(60)) {
        Ok(_) => "ran".to_owned(),
        Err(error) => format!("{}: {}", error.class_name(), error.message()),
    }
}

#[test]
fn a_folder_that_cannot_be_resolved_is_an_error() {
    let scene = Scene::new("unresolved-folder", &[]);
    let main = scene.at("main");
    let host = SystemGit::default();
    let given = SystemGit::with_program("git");
    let of = |git: &SystemGit, folder: &str, args: &[&str]| asked(git, Path::new(folder), args);

    for folder in ["a\0b", "/a\0b"] {
        assert_eq!(of(&host, folder, &["version"]), NUL_IN_FOLDER);
        assert_eq!(of(&host, folder, &["\0"]), NUL_IN_FOLDER);
        assert_eq!(gh(folder), NUL_IN_FOLDER);
        assert_eq!(of(&given, folder, &["version"]), NUL);
    }
    assert_eq!(asked(&host, &main, &["a\0b"]), NUL);
    let missing = scene.at("missing");
    let named = format!("{NO_FOLDER}: '{}'", missing.display());
    assert_eq!(asked(&host, &missing, &["version"]), named);
    assert_eq!(asked(&host, &missing, &["a\0b"]), NUL);

    let gone = scene.at("gone");
    std::fs::create_dir(&gone).unwrap();
    std::env::set_current_dir(&gone).unwrap();
    std::fs::remove_dir(&gone).unwrap();
    for folder in [".", "x", "a\0b"] {
        assert_eq!(of(&host, folder, &["version"]), NO_FOLDER, "{folder:?}");
    }
    assert_eq!(of(&host, ".", &["\0"]), NO_FOLDER);
    assert_eq!(of(&host, "/a\0b", &["version"]), NUL_IN_FOLDER);
    let refused = "ForgeUnavailableError: gh could not run: [Errno 2] No such file or directory";
    assert_eq!(gh("."), refused);
    assert_eq!(asked(&host, &main, &["version"]), "status 0");
    assert_eq!(of(&given, ".", &["version"]), "status 0");
    std::env::set_current_dir(&main).unwrap();
}
