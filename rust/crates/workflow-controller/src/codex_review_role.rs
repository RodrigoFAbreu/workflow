//! Port of `controller/codex_review_role.py`: the read-only run of a local review role as a Codex worker.
//!
//! [`run_review`] copies what the reviewer in place reads (the bundle, its changes file and the previous
//! feedback) into a private clone, runs Codex there and hands the verdict to
//! [`crate::review_recorder`]. The reviewer returns only the body of a verdict. The header comes from the
//! recorder, so that the model, the round and the identity are facts and not the reviewer's claim.
//! Nothing comes back from the clone. Every run ends in one [`Ending`], and the clone is removed.
//!
//! - `inputs`: which files the reviewer gets, and the copy of them;
//! - `verdict`: the reading of the final message and the file that is recorded;
//! - `after_check`: whether the clone is as it was before the run;
//! - `streams`: a result without the final message, for what the caller stores;
//! - `run`: the run;
//! - `recovery`: the ending of a job that was interrupted.

mod after_check;
mod inputs;
mod recovery;
mod run;
mod streams;
mod verdict;

pub use after_check::after_check;
pub use inputs::{
    collect_inputs, copy_inputs, input_paths, Copied, Input, InputError, InputManifest,
    InputRefused, Paths,
};
pub use recovery::{recover, CodexReviewRecoveryError, RecoverError, RecoveryPath};
pub use run::{run_review, Launch, OnProgress, ReviewJob, MAX_VERDICT_BYTES};
pub use streams::{without_message, without_message_streams};
pub use verdict::{compose_verdict, parse_verdict, Verdict, REVIEW_SCOPES};

use std::ffi::OsStr;
use std::path::Path;

use crate::codex_worker_sandbox::WorkerLayout;
use crate::runtime::{raw_text, remove_tree};
use crate::value::Value;
use crate::worker::WorkerResult;

/// The largest number of files, their largest total size and the largest size of one.
pub(crate) const MAX_INPUT_PATHS: usize = 2000;
pub(crate) const MAX_INPUT_BYTES: usize = 64 << 20;
pub(crate) const MAX_INPUT_FILE_BYTES: usize = 8 << 20;

const CREDENTIAL_NAMES: [&[u8]; 6] = [
    b"auth.json",
    b".env",
    b"id_rsa",
    b"id_ed25519",
    b".claude.json",
    b".credentials.json",
];
const CREDENTIAL_FOLDERS: [&[u8]; 3] = [b".ssh", b".aws", b".codex"];

/// Whether a relative path is named like a file that holds a credential.
pub(crate) fn is_credential_name(rel: &[u8]) -> bool {
    let mut folders: Vec<&[u8]> = rel.split(|byte| *byte == b'/').collect();
    let name = folders.pop().unwrap_or_default();
    CREDENTIAL_NAMES.contains(&name)
        || name.starts_with(b".env.")
        || name.ends_with(b".pem")
        || name.ends_with(b".key")
        || folders
            .iter()
            .any(|folder| CREDENTIAL_FOLDERS.contains(folder))
        || (folders.last() == Some(&&b".claude"[..])
            && name.starts_with(b"settings")
            && name.ends_with(b".json"))
}

/// Whether the data has the first line of an armoured private key:
/// `-----BEGIN(?: [A-Z0-9]+)* PRIVATE KEY-----`.
pub(crate) fn has_private_key(data: &[u8]) -> bool {
    has_key_line(data, b"-----BEGIN")
}

/// [`has_private_key`] for a line that starts with `start`.
pub(crate) fn has_key_line(data: &[u8], start: &[u8]) -> bool {
    let is_label = |byte: &u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b' ';
    let mut rest = data;
    while let Some(at) = rest.windows(start.len()).position(|part| part == start) {
        rest = &rest[at + start.len()..];
        let end = rest.iter().position(|byte| !is_label(byte));
        let (label, after) = rest.split_at(end.unwrap_or(rest.len()));
        let words = label.strip_suffix(b" PRIVATE KEY");
        let is_words = |words: &[u8]| {
            let mut words = words.split(|byte| *byte == b' ');
            words.next() == Some(b"") && words.all(|word| !word.is_empty())
        };
        if after.starts_with(b"-----") && words.is_some_and(is_words) {
            return true;
        }
    }
    false
}

/// Why an input or a verdict was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cause {
    SpecialFile,
    Submodule,
    CredentialInput,
    PathEscape,
    InputOverBound,
    VerdictOverBound,
    VerdictUnparsed,
    CredentialInVerdict,
    ReadOnlyViolated,
}

/// Every cause, in Python's order.
pub const CAUSES: [Cause; 9] = [
    Cause::SpecialFile,
    Cause::Submodule,
    Cause::CredentialInput,
    Cause::PathEscape,
    Cause::InputOverBound,
    Cause::VerdictOverBound,
    Cause::VerdictUnparsed,
    Cause::CredentialInVerdict,
    Cause::ReadOnlyViolated,
];

impl Cause {
    pub fn name(self) -> &'static str {
        match self {
            Cause::SpecialFile => "special_file",
            Cause::Submodule => "submodule",
            Cause::CredentialInput => "credential_input",
            Cause::PathEscape => "path_escape",
            Cause::InputOverBound => "input_over_bound",
            Cause::VerdictOverBound => "verdict_over_bound",
            Cause::VerdictUnparsed => "verdict_unparsed",
            Cause::CredentialInVerdict => "credential_in_verdict",
            Cause::ReadOnlyViolated => "read_only_violated",
        }
    }
}

/// The codes of an [`Ending`].
pub const NOT_STARTED: &str = "CodexReviewNotStarted";
pub const WORKER_FAILED: &str = "CodexReviewWorkerFailed";
pub const REFUSED: &str = "CodexReviewRefused";
pub const STATE_IDENTITY_CHANGED: &str = "ReviewStateIdentityChanged";
pub const RELEASE_CHANGED: &str = "workflow_release_changed";
pub const RECORD_REFUSED: &str = "CodexReviewRecordRefused";
pub const RECORD_PENDING: &str = "CodexReviewRecordPending";
pub const RECORDED: &str = "CodexReviewRecorded";
pub const NOT_RECORDED: &str = "CodexReviewNotRecorded";
pub const RECORD_INTERRUPTED: &str = "CodexReviewRecordInterrupted";
pub const OPERATOR_ABANDONED: &str = "OperatorAbandoned";

/// The stages of the `codex_review` block of a job's record, in order.
const PREPARING: &str = "preparing";
const RECORDING: &str = "recording";
const RECORDED_STAGE: &str = "recorded";
pub const STAGES_IN_ORDER: [&str; 3] = [PREPARING, RECORDING, RECORDED_STAGE];

/// How a run ended.
#[derive(Clone, Debug)]
pub struct Ending {
    pub code: &'static str,
    /// The reason within the code, or `None`. It can come from the Workflow or from a record, so any
    /// value may stand here.
    pub cause: Value,
    /// The result of the worker, when Codex ran.
    pub worker: Option<WorkerResult>,
    pub evidence: Vec<(String, Value)>,
}

/// Removes the clone of the job. A failure is not an error: its text goes into the evidence.
fn remove_clone(runtime_root: &Path, job_id: &str) -> Option<String> {
    let layout = WorkerLayout::new(runtime_root, job_id);
    let removed = remove_tree(layout.runtime_root(), layout.rel(&["tree"]), &[]);
    let error = removed.err()?;
    Some(format!("{}: {error}", error.class_name()))
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// A path as a text for evidence and messages.
pub(crate) fn shown(path: impl AsRef<OsStr>) -> String {
    raw_text(Path::new(path.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_key_lines() {
        for (text, expected) in [
            ("-----BEGIN PRIVATE KEY-----", true),
            ("x-----BEGIN OPENSSH PRIVATE KEY-----\n", true),
            ("-----BEGIN A B2 PRIVATE KEY-----", true),
            ("-----BEGIN PRIVATE KEY PRIVATE KEY-----", true),
            ("-----BEGIN-----BEGIN PRIVATE KEY-----", true),
            ("-----BEGIN PRIVATE KEY----", false),
            ("-----BEGIN PRIVATE KEY", false),
            ("----BEGIN PRIVATE KEY-----", false),
            ("-----BEGIN  PRIVATE KEY-----", false),
            ("-----BEGIN A  PRIVATE KEY-----", false),
            ("-----BEGINA PRIVATE KEY-----", false),
            ("-----BEGIN openssh PRIVATE KEY-----", false),
            ("-----BEGIN\nPRIVATE KEY-----", false),
            ("-----BEGIN PUBLIC KEY-----", false),
            ("", false),
        ] {
            assert_eq!(has_private_key(text.as_bytes()), expected, "{text:?}");
        }
    }

    #[test]
    fn credential_names() {
        for (name, expected) in [
            ("a/auth.json", true),
            (".env", true),
            (".env.local", true),
            (".environment", false),
            ("a/id_rsa", true),
            ("a/id_rsa.pub", false),
            ("a/server.pem", true),
            (".key", true),
            ("a.key/b", false),
            (".ssh/config", true),
            ("a/.codex/b/c", true),
            (".codex", false),
            (".claude/settings.local.json", true),
            (".claude/settings.txt", false),
            ("a/.claude/b/settings.json", false),
            ("settings.json", false),
        ] {
            assert_eq!(is_credential_name(name.as_bytes()), expected, "{name}");
        }
    }
}
