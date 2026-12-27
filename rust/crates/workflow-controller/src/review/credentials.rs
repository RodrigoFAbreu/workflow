//! The way back of the credentials that a run refreshed in its private home.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{py_join, read_bytes};
use workflow_core::pyjson::{LoadsBytesError, LoadsError};

use super::snapshot::sha256_file;
use super::{JobLayout, Result, CLAUDE_HOME_NAME};
use crate::runtime::{builds_lock, replace_external_file};
use crate::value::{loads_bytes, Value};

/// Where a harness keeps its credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CredentialPlace {
    /// The private home below the folder of the job.
    pub home_name: &'static str,
    /// The file, in the private home and in the operator's.
    pub file: &'static str,
    /// The lock below the runtime root that orders the reviews of one harness.
    pub lock: &'static str,
}

pub const CODEX_CREDENTIALS: CredentialPlace = CredentialPlace {
    home_name: "codex-home",
    file: "auth.json",
    lock: "reviews/codex-auth.lock",
};
pub const CLAUDE_CREDENTIALS: CredentialPlace = CredentialPlace {
    home_name: CLAUDE_HOME_NAME,
    file: ".credentials.json",
    lock: "reviews/claude-auth.lock",
};

/// What [`copy_back_credentials`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyBack {
    /// The run did not refresh them.
    Unchanged,
    Copied,
    /// The operator's file is not the one that was copied; it stays.
    OperatorChanged,
    /// The run left no credentials in the file.
    Invalid,
    /// The run left no file, or the operator's could not be replaced.
    Missing,
}

impl CopyBack {
    pub const fn as_str(self) -> &'static str {
        match self {
            CopyBack::Unchanged => "unchanged",
            CopyBack::Copied => "copied",
            CopyBack::OperatorChanged => "operator-changed",
            CopyBack::Invalid => "invalid",
            CopyBack::Missing => "missing",
        }
    }
}

/// Whether the file is a JSON object that is not empty. One that only the port's reader refuses (D-006,
/// D-011) counts, because the operator would lose the refreshed credentials.
fn is_credentials(data: &[u8]) -> bool {
    match loads_bytes(data) {
        Ok(value) => matches!(value, Value::Dict(items) if !items.is_empty()),
        Err(LoadsBytesError::Loads(LoadsError::OutOfDomain(_))) => {
            // A NUL or a mark of UTF-16 or UTF-32 may come first.
            let skipped =
                |byte: &&u8| !matches!(**byte, 0 | 0xfe | 0xff | b' ' | b'\t' | b'\r' | b'\n');
            let mut text = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data).iter();
            text.find(skipped) == Some(&b'{')
        }
        Err(_) => false,
    }
}

/// Copies the credentials of the private home over the operator's, under the harness's lock and only
/// when the run changed them, they are still credentials, and the operator's file still has
/// `captured_digest`. The replacement is atomic and keeps the mode.
pub fn copy_back_credentials(
    layout: &JobLayout,
    operator_home: &Path,
    captured_digest: &str,
    place: &CredentialPlace,
) -> Result<CopyBack> {
    let mine = layout.base().join(place.home_name).join(place.file);
    let theirs = py_join(operator_home, Path::new(place.file));
    let _lock = builds_lock(&layout.runtime_root, place.lock)?;
    let Ok(data) = read_bytes(&mine) else {
        return Ok(CopyBack::Missing);
    };
    if sha256_hex(&data) == captured_digest {
        return Ok(CopyBack::Unchanged);
    }
    if !is_credentials(&data) {
        return Ok(CopyBack::Invalid);
    }
    if sha256_file(&theirs).as_deref() != Some(captured_digest) {
        return Ok(CopyBack::OperatorChanged);
    }
    let Ok(info) = std::fs::metadata(&theirs) else {
        return Ok(CopyBack::Missing);
    };
    match replace_external_file(&theirs, &data, info.permissions().mode() & 0o777) {
        Ok(()) => Ok(CopyBack::Copied),
        Err(error) if error.is_a("OSError") => Ok(CopyBack::Missing),
        Err(error) => Err(error.into()),
    }
}
