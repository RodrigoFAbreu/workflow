//! A scratch directory for unit tests that is removed when it goes out of scope, a failed
//! assertion included: `/tmp` is a RAM file system, so a test never leaves one behind.

use std::fs;
use std::ops::Deref;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// A directory under the system temp directory, removed on drop (modes restored first, so a
/// test that left a directory unreadable still cleans up).
#[derive(Debug)]
pub struct TestDir(PathBuf);

impl TestDir {
    /// `<temp>/wc-<tag>-<pid>`, empty.
    pub fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wc-{tag}-{}", std::process::id()));
        remove_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        TestDir(dir)
    }
}

impl Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

fn remove_all(dir: &Path) {
    fn open_up(p: &Path) {
        if let Ok(m) = fs::symlink_metadata(p) {
            if m.is_dir() {
                let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o755));
                if let Ok(entries) = fs::read_dir(p) {
                    for e in entries.flatten() {
                        open_up(&e.path());
                    }
                }
            }
        }
    }
    open_up(dir);
    let _ = fs::remove_dir_all(dir);
}

impl Drop for TestDir {
    fn drop(&mut self) {
        remove_all(&self.0);
    }
}
