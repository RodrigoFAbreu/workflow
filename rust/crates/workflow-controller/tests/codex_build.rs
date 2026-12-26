//! The digest of a Codex build where the parity cases cannot reach: an interpreter with an absolute
//! path, which a recorded digest would hold.

mod scratch_repo;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;

use scratch_repo::Folder;
use workflow_controller::codex_build::build_digest;

fn program(folder: &Folder, name: &str, text: &str) {
    let path = folder.write(name, text);
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// An install whose launcher names `interpreter`; gives the digest as a function of its state.
fn install(folder: &Folder, interpreter: &Path) -> impl Fn() -> Option<String> {
    let package = "lib/node_modules/@openai/codex";
    folder.write(&format!("{package}/package.json"), "{}");
    let shebang = format!("#!{}\n", interpreter.display());
    program(folder, &format!("{package}/bin/codex.js"), &shebang);
    let launcher = folder.path().join("codex");
    symlink(folder.path().join(package).join("bin/codex.js"), &launcher).unwrap();
    move || build_digest(&launcher, "")
}

#[test]
fn an_interpreter_inside_the_package_is_part_of_the_digest() {
    let folder = Folder::new();
    let inner = "lib/node_modules/@openai/codex/bin/node";
    program(&folder, inner, "inner");
    let digest = install(&folder, &folder.path().join(inner));
    let before = digest();
    assert!(before.is_some());
    program(&folder, inner, "inner 2");
    assert!(digest().is_some_and(|after| Some(after) != before));
}

#[test]
fn an_interpreter_outside_of_the_package_must_be_a_program() {
    let folder = Folder::new();
    program(&folder, "sys/node", "node");
    let node = folder.path().join("sys/node");
    let digest = install(&folder, &node);
    assert!(digest().is_some());
    fs::set_permissions(&node, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(digest(), None);
}
