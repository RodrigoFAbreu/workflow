//! Markers of files for "did it change" checks: `_state_file_digest` and `_path_marker`.

use std::path::Path;

use crate::constants::DEFAULT_STATE_PATH;
use crate::errors::WorkflowError;
use crate::pyfmt::conv::refuse_nul_path;
use crate::pyfmt::os::{py_is_dir, py_join, py_normalize, read_bytes};
use crate::state_io::sha256_hex;

/// `_state_file_digest(repo_root)` (line 20507): the SHA-256 of the state file's bytes, `None`
/// when it cannot be read (`except OSError`). Plain file read.
/// A path with a NUL is a `ValueError`, which that `except` does not catch.
pub fn state_file_digest(repo_root: &Path) -> Result<Option<String>, WorkflowError> {
    let full = py_join(repo_root, Path::new(DEFAULT_STATE_PATH));
    refuse_nul_path(&full, None)?;
    Ok(read_bytes(&full).ok().map(|bytes| sha256_hex(&bytes)))
}

/// `_path_marker(path)` (line 20557): `directory` for a directory, the SHA-256 of a regular
/// file's bytes, `absent` when opening it fails with `FileNotFoundError` (ENOENT), `unreadable`
/// for any other `OSError`; a path with a NUL is a `ValueError` (not an `OSError`). Plain file
/// read.
pub fn path_marker(path: &Path) -> Result<String, WorkflowError> {
    if py_is_dir(path) {
        return Ok("directory".to_string());
    }
    let normal = py_normalize(path);
    refuse_nul_path(&normal, None)?;
    Ok(match read_bytes(&normal) {
        Ok(bytes) => sha256_hex(&bytes),
        Err(fail) if fail.err.raw_os_error() == Some(2) => "absent".to_string(),
        Err(_) => "unreadable".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers() {
        let dir = std::env::temp_dir().join(format!("wf-markers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(path_marker(&dir).unwrap(), "directory");
        assert_eq!(path_marker(&dir.join("missing")).unwrap(), "absent");
        std::fs::write(dir.join("f"), b"abc").unwrap();
        assert_eq!(
            path_marker(&dir.join("f")).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(path_marker(&dir.join("f").join("x")).unwrap(), "unreadable");
        assert_eq!(state_file_digest(&dir).unwrap(), None);
        assert_eq!(
            path_marker(Path::new("a\0b")).unwrap_err().frame_text(),
            "ValueError: embedded null byte"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
