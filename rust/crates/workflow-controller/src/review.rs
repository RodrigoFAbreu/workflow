//! Port of `controller/review.py`: the launch of the read-only reviewers and of the functional
//! tester.
//!
//! What is checked before and after a launch:
//!
//! - `policy`: the pinned constants;
//! - `verdict`: the stages, the manifest and the header of a verdict;
//! - `prompt`: the prompts and the changes file;
//! - `copy`: the copy of the worktree, and the end of a job's folder;
//! - `snapshot`: whether the real repository changed;
//! - `binary`, `command`: the program and its command line;
//! - `home`: the environment, the private home, the features and the servers;
//! - `compose`: the exchange with the command that composes the configuration;
//! - `effective`: the composed configuration;
//! - `credentials`: the way back of refreshed credentials.
//!
//! The launch:
//!
//! - `process`: a run with a time limit, of which nothing is left;
//! - `attempt`, `claude`, `rollouts`: one run and what it left;
//! - `harness`: the registered harnesses, and one run of Codex;
//! - `launch`: a review, with `outcome`, what its caller gets, and `retained`, what stays of it;
//! - `functional`, `tester`: the functional tester;
//! - `host`: what the rerun on the host and the check of a `claude` build start.

mod attempt;
mod binary;
mod claude;
pub(crate) mod command;
pub(crate) mod compose;
mod copy;
mod credentials;
pub(crate) mod effective;
pub(crate) mod functional;
mod harness;
mod home;
mod host;
mod launch;
mod outcome;
mod policy;
mod process;
mod prompt;
mod retained;
mod rollouts;
pub(crate) mod snapshot;
mod tester;
mod verdict;

pub use attempt::*;
pub use binary::{interpreter_dir, resolve_binary};
pub use claude::*;
pub use command::{argv, check_argv, required_overrides, Kind, Launch};
pub use compose::composing_run;
pub use copy::{build_copy, git_env, private_git_environ, settle_job_dir};
pub use credentials::{
    copy_back_credentials, CopyBack, CredentialPlace, CLAUDE_CREDENTIALS, CODEX_CREDENTIALS,
};
pub use effective::{
    check_effective, check_layers, effective_policy, flatten, lookup, origin, EffectivePlan,
};
pub(crate) use effective::{hashable, is_approved, sorted};
pub use functional::*;
pub use harness::{
    codex_attempt, compose_config, harness, ReviewHarness, CLAUDE, CODEX, HARNESSES,
};
pub use home::{
    build_home, check_features, check_home, check_mcp_list, check_outside_layers,
    child_environment, parse_features, removed_features, transient_home_file,
};
pub use host::*;
pub(crate) use launch::own_folder;
pub use launch::{launch_review, retry_changed_status, ReviewPlan, StateIdentity};
pub use outcome::LaunchResult;
pub(crate) use outcome::Settlement;
pub use policy::*;
pub use process::{answered, run_bounded, run_conversation, Bounds, OnSpawn};
pub use prompt::{
    build_local_prompt, build_prompt, changes_file_for, role_section_body, round_rule, PromptFacts,
    BRIEF_PRECEDENCE, BUNDLE_TEXT_RULE, CHANGES_FILE_MAX_BYTES, CHANGES_FILE_NAME, DEFAULT_BRIEF,
    LOCAL_VERDICT_SECTIONS, VERDICT_FORMAT_RULES,
};
pub use retained::{retain_pending_verdict, retain_verdict, retained_codex_homes, sweep_retained};
pub use rollouts::*;
pub use snapshot::{compare_snapshots, sha256_file, snapshot_repository};
pub use tester::{
    claude_selection_error, launch_functional, local_origin_refs, settle_functional,
    FunctionalPlan, Probe,
};
pub use verdict::{
    expected_headers, mismatch_note, parse_manifest, stage, verify_verdict, Fields, HeaderMismatch,
    Stage, VerdictCheck, HEADER_TABLE, STAGES, STATUSES,
};

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::errors::{ControllerError, ErrorKind};
use crate::functional_review;
use crate::runtime::Raised;
use crate::value::Value;

/// The name of the Claude harness's private configuration directory inside a job.
pub const CLAUDE_HOME_NAME: &str = "claude-home";

/// What a function of this module raises.
#[derive(Clone, Debug)]
pub enum ReviewError {
    Raised(Raised),
    /// Ctrl-C.
    Interrupted,
}

impl<E: Into<Raised>> From<E> for ReviewError {
    fn from(error: E) -> Self {
        Self::Raised(error.into())
    }
}

impl From<ReviewError> for functional_review::ReviewError {
    fn from(error: ReviewError) -> Self {
        match error {
            ReviewError::Raised(raised) => Self::Raised(raised),
            ReviewError::Interrupted => Self::Interrupted,
        }
    }
}

pub type Result<T, E = ReviewError> = std::result::Result<T, E>;

/// A refusal to launch, with its evidence.
pub fn refuse(message: impl Into<String>, evidence: Vec<(&str, Value)>) -> ReviewError {
    let evidence = evidence.into_iter().map(|(k, v)| (k.to_owned(), v));
    ControllerError::new(ErrorKind::ReviewLaunchRefusedError, message)
        .with_evidence(evidence.collect())
        .into()
}

/// Where the files of one review job live: `<runtime>/<area>/<job id>/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobLayout {
    pub runtime_root: PathBuf,
    pub job_id: OsString,
    /// `reviews`, or `functional` for the functional tester's sandbox.
    pub area: &'static str,
}

impl JobLayout {
    pub fn new(runtime_root: &Path, job_id: impl Into<OsString>) -> Self {
        Self {
            runtime_root: runtime_root.to_owned(),
            job_id: job_id.into(),
            area: "reviews",
        }
    }

    pub fn base(&self) -> PathBuf {
        self.runtime_root.join(self.area).join(&self.job_id)
    }

    pub fn tree(&self) -> PathBuf {
        self.base().join("tree")
    }

    pub fn home(&self) -> PathBuf {
        self.base().join("home")
    }

    pub fn tmp(&self) -> PathBuf {
        self.base().join("tmp")
    }

    pub fn codex_home(&self) -> PathBuf {
        self.base().join("codex-home")
    }

    pub fn claude_home(&self) -> PathBuf {
        self.base().join(CLAUDE_HOME_NAME)
    }

    pub fn verdict(&self) -> PathBuf {
        self.base().join("verdict.md")
    }

    /// The path of a file of the job below the runtime root.
    pub fn rel(&self, parts: &[&str]) -> PathBuf {
        let mut path = Path::new(self.area).join(&self.job_id);
        path.extend(parts);
        path
    }
}

/// How a bounded run ended and what it wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunResult {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub pid: i32,
    pub pgid: i32,
}
