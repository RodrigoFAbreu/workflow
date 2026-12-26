//! Port of `controller/claude_build.py`: the record of the Claude builds that an operator verified for
//! the functional tester, `<runtime root>/verified-claude-builds.json`, and the live probes that
//! verify one.
//!
//! The functional launch admits the built-in builds and the digests of this record. The tester cannot
//! write the runtime root, and the operator's own session is trusted, so the record has no signature.
//! It must be a regular file of this user that nobody else can write, and it is never read or written
//! through a link. A record that cannot be trusted counts as empty, and the caller is told why.
//!
//! - `verify`: the verification of a build. The caller gives in what starts `claude`.
//! - `stream`: the events that a run prints;
//! - `watch`: what sees an effect on the host during a run.

use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;

use crate::build_record::{self, BuildRecord};
use crate::functional_review::digest_at;
use crate::runtime::{self, Raised};
use crate::value::Value;

mod stream;
mod verify;
mod watch;

pub use crate::build_record::Builds;
pub(crate) use stream::events;
pub use stream::{bash_calls, init_tools, tool_result_text, BashCall};
pub use verify::{
    short_tmp, verify_build, BuildNotVerified, Claude, Job, Launch, ProbeResult, Verification,
    Verify, VerifyError, PROBE_EFFORT, PROBE_MODEL, PROBE_NAMES, PROBE_TIMEOUT_SECONDS,
    SANDBOX_FAILED, SCRATCH_AREA,
};

/// The record's name in the runtime root.
pub const RECORD_NAME: &str = "verified-claude-builds.json";
pub const SCHEMA_VERSION: i64 = build_record::SCHEMA_VERSION;

const RECORD: BuildRecord = BuildRecord {
    name: RECORD_NAME,
    lock: runtime::BUILDS_LOCK_NAME,
};

/// The recorded builds, and why a record that exists was ignored. An ignored record is empty.
pub fn read_verified(runtime_root: &Path) -> Result<(Builds, Option<String>), Raised> {
    RECORD.read(runtime_root)
}

/// The digests of [`read_verified`], and why a record was ignored.
pub fn recorded_digests(runtime_root: &Path) -> Result<(Vec<String>, Option<String>), Raised> {
    let (builds, note) = read_verified(runtime_root)?;
    let digests = builds.into_iter().map(|(digest, _)| digest).collect();
    Ok((digests, note))
}

/// Adds `digest` to the record under the record's lock, so that no concurrent run loses an entry. A
/// record that is a link is an `OSError`, and nothing is written. One that cannot be trusted is
/// replaced by one that holds only the new entry.
pub fn record_verified(
    runtime_root: &Path,
    digest: &str,
    entry: Vec<(String, Value)>,
) -> Result<PathBuf, Raised> {
    RECORD.add(runtime_root, digest, entry)
}

/// The sha256 of the file that `path` resolves to; `None` when it cannot be read.
pub fn file_digest(path: &Path) -> Result<Option<String>, WorkflowError> {
    digest_at(path)
}
