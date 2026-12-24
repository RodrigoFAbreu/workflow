//! What the `c3-` parity cases cannot show about the package digest: modes and special files.
//! Mirrors `tests/test_buildinfo.py` together with them.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use workflow_controller::buildinfo::compute_package_digest;
use workflow_controller::identity::compute_tree_digest;

/// A new directory, removed at the end, a failed assertion included.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wc-c3-buildinfo-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Scratch(dir.canonicalize().unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `PackageDigestTest::test_stable_under_mode_changes`. The tree digest does see the mode.
#[test]
fn only_the_tree_digest_depends_on_the_mode() {
    let dir = Scratch::new();
    let file = dir.0.join("a.py");
    std::fs::write(&file, "A = 1\n").unwrap();
    let digests = |mode| {
        std::fs::set_permissions(&file, PermissionsExt::from_mode(mode)).unwrap();
        let package = compute_package_digest(&dir.0).unwrap();
        (package, compute_tree_digest(&dir.0).unwrap())
    };
    let (package, tree) = digests(0o644);
    let (package_755, tree_755) = digests(0o755);
    assert_eq!(package, package_755);
    assert_ne!(tree, tree_755);
}

#[test]
fn special_files_enter_neither_digest() {
    let dir = Scratch::new();
    std::fs::write(dir.0.join("a.py"), "A = 1\n").unwrap();
    let digests = || {
        let package = compute_package_digest(&dir.0).unwrap();
        (package, compute_tree_digest(&dir.0).unwrap())
    };
    let before = digests();
    let _socket = UnixListener::bind(dir.0.join("socket")).unwrap();
    assert_eq!(digests(), before);
}
