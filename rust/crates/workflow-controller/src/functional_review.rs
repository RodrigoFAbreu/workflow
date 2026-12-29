//! Port of `controller/functional_review.py`: the texts and records of the independent functional
//! tester, which runs every flow of a written checklist before a milestone is accepted.
//!
//! - `checklist`: the reader of the checklist, over `matchers` and `shapes`;
//! - `results`: the validator of the tester's `RESULTS.json`, and the logs;
//! - `documents`: the evidence input, the outcome and the findings text;
//! - `prompt`: the sandbox's limits and writable locations, and the tester's prompt;
//! - `host_commands`: the commands that a checklist declares for the host;
//! - `host_rerun`: their run, in a private clone and a PID namespace;
//! - `settings`: what the tester's sandbox may write and read, and the flags of its launch;
//! - `probe`: the checks of the host and of the `claude` build, and the probe of the enforcement;
//!   `programs` runs what they need;
//! - `candidate`: what the tester is handed, read from the real repository, over `git`;
//! - `walk`: whether a clone still is the candidate;
//! - `sandbox`: the folder that a tester runs in, with its `short_tmp` and the `launchers` of the
//!   stand-ins;
//! - `stops`: the text of each stop.
//!
//! `flow_ids` has no caller and is left out.

use crate::errors::ControllerError;
use crate::runtime::{evidence, Raised};
use crate::value::Value;
use workflow_core::errors::WorkflowError;

mod candidate;
mod checklist;
mod documents;
pub(crate) mod git;
mod host_commands;
pub(crate) mod host_rerun;
mod launchers;
pub(crate) mod matchers;
mod probe;
mod programs;
mod prompt;
mod results;
mod sandbox;
mod settings;
mod shapes;
mod short_tmp;
mod stops;
mod walk;

pub use candidate::{
    candidate_flows, candidate_setup, capture_candidate, Candidate, Manifest, ManifestEntry,
    CHECKLIST_PATH,
};
pub use checklist::{
    checklist_section, read_flows, Flow, ReadFile, Section, EMPTY_NAME, EVIDENCE_NAMES,
    FLOW_SHAPES, LABEL_RULE, NEAR_MISS_HEADINGS, SECTION_TITLE, UNREAD_FLOW_FIX, UNREAD_FLOW_SHAPE,
};
pub use documents::{
    as_mapping, defect_entries, environment_entries, evidence_input, findings_text, outcome_of,
    run_ref, Run,
};
pub(crate) use git::git;
pub use host_commands::{
    host_command_body, host_commands, host_setup, HOST_RERUN_AREA, HOST_SETUP_AREA,
};
pub use host_rerun::{
    host_launcher, host_rerun, host_rerun_env, host_script, FileState, HostCommand, HostRerun, Ran,
    RerunReport, RunOnHost, Snapshot, TakeSnapshot, HOST_RERUN, HOST_SCRIPT_START,
    HOST_SUMMARY_PREFIX, UNSHARE_FLAGS,
};
pub use launchers::{
    launcher_script, read_fake_calls, write_launchers, Interpreter, FAKE_PROGRAMS,
};
pub use matchers::{NEVER_FLOWS, QUALIFIERS};
pub(crate) use probe::digest_at;
pub use probe::{
    host_probe, identity_check, is_native_executable, judge_probe, launch_refusal, probe_command,
    probe_prompt, result_event_text, static_probe, tester_message_excerpt, Identity, ProbeTargets,
    MAX_TESTER_MESSAGE, PROBE_EXPECTED, REQUIRED_PROGRAMS, UNAVAILABLE_MARKER,
    VERIFIED_NATIVE_BUILDS,
};
pub(crate) use programs::timed_out;
pub use programs::{host_python, run_check, which, Host, RunCheck, Which};
pub use prompt::{
    derive_writable_locations, sandbox_limits_note, tester_prompt, PromptFacts, RefusedPattern,
    SANDBOX_LIMITS, SHARED_SANDBOX_LIMITS,
};
pub use results::{
    bounded_summary, complete_entries, git_blob_id, log_excerpt, not_run_log, not_run_log_name,
    not_run_summary, sha256_bytes, sha256_file, validate_results, Entry, LOG_EXCERPT_CHARS,
    MAX_RESULTS_BYTES, RESULTS_FILE, SUMMARY_LIMIT,
};
pub(crate) use results::{digest_of, open_regular};
pub use sandbox::{
    build_sandbox, clone_candidate, kept_sandboxes, remove_sandbox, sweep_kept, Sandbox,
    SandboxPlan, SANDBOX_AREA,
};
pub(crate) use sandbox::{check_fresh_clone, make_private_dir, ITEM};
pub use settings::{
    assert_writes_not_below_denies, exclude_writable_links, make_writable_links, read_denies,
    tester_flags, tester_settings, Filesystem, RunPlaces, JOB_HOME_PRIVATE, TESTER_TOOLS,
};
pub(crate) use shapes::cut;
pub(crate) use short_tmp::short_dir;
pub use short_tmp::{
    longest_socket_path, make_short_tmp, remove_short_tmp, short_tmp_roots, SOCKET_NAME_LENGTH,
    SOCKET_PATH_LIMIT, TMP_PREFIX, TMP_RECORD,
};
pub use stops::{
    gate_text, host_rerun_text, no_block_remedy, step_applies, StopFacts, JOB_COMMAND,
    MANUAL_REMEDY, NO_BLOCK_REASON, NO_SETUP_REASON, OUTCOME_BREACH, OUTCOME_ERROR,
    OUTCOME_INTERRUPTED, OUTCOME_INVALID, OUTCOME_LIMIT, OUTCOME_REFUSED, OUTCOME_STALE,
    OUTCOME_TIMEOUT, OUTCOME_UNAVAILABLE, OUTCOME_UNBOUND, SETTING_AUTOMATED, SETTING_HOST_RERUN,
};
pub use walk::{
    bound_differences, git_dir_differences, git_dir_state, refs_of, walk_differences, Links, Refs,
    Seen, Tree, MAX_DIFFERENCES,
};

/// The action, the fact and the row that the step acts at.
pub const ACTION_ID: &str = "functional.evidence.external";
pub const SATISFIED_BY: &str = "functional_evidence";
pub const ROW: &str = "38e";
/// The kind of the step's job records, and of the results that it records.
pub const JOB_KIND: &str = "functional_test";
pub const RESULT_KIND: &str = "functional_evidence";

/// How many tester failures end as findings before the step stops.
pub const ROUND_BOUND: u32 = 3;

pub const RECORDED: &str = "recorded";
pub const FINDINGS: &str = "findings";
pub const ENVIRONMENT_LIMITED: &str = "environment_limited";
pub const UNCHANGED: &str = "unchanged";
pub const OUTCOMES: [&str; 4] = [RECORDED, FINDINGS, ENVIRONMENT_LIMITED, UNCHANGED];

pub const GATE_FLOWS_NOT_RUNNABLE: &str = "flows_not_runnable";
pub const GATE_TESTED_BYTES_UNBOUND: &str = "tested_bytes_unbound";
pub const GATE_CHECKLIST_UNRECOGNISED: &str = "checklist_unrecognised";
pub const GATE_TESTER_UNAVAILABLE: &str = "functional_tester_unavailable";
pub const GATE_RESULTS_INVALID: &str = "results_invalid";
pub const GATE_ISOLATION_BREACH: &str = "isolation_breach";
pub const GATE_RECORDING_REFUSED: &str = "recording_refused";
pub const GATE_ROUNDS_EXHAUSTED: &str = "functional_rounds_exhausted";
pub const GATE_UNCHANGED: &str = "functional_unchanged";
/// The codes of the step's stops; the last one is no fault.
pub const GATES: [&str; 9] = [
    GATE_FLOWS_NOT_RUNNABLE,
    GATE_TESTED_BYTES_UNBOUND,
    GATE_CHECKLIST_UNRECOGNISED,
    GATE_TESTER_UNAVAILABLE,
    GATE_RESULTS_INVALID,
    GATE_ISOLATION_BREACH,
    GATE_RECORDING_REFUSED,
    GATE_ROUNDS_EXHAUSTED,
    GATE_UNCHANGED,
];
pub const FAULT_GATES: &[&str] = GATES.split_at(8).0;

pub const STATUS_PASSED: &str = "passed";
pub const STATUS_FAILED: &str = "failed";
pub const STATUSES: [&str; 2] = [STATUS_PASSED, STATUS_FAILED];
pub const REASON_DEFECT: &str = "defect";
pub const REASON_ENVIRONMENT: &str = "environment";
pub const REASONS: [&str; 2] = [REASON_DEFECT, REASON_ENVIRONMENT];

/// Why a flow has no entry of the tester's.
pub const CAUSE_TIMEOUT: &str = "timeout";
pub const CAUSE_LEFT_OUT: &str = "left_out";

/// The cause of a tester that is unavailable.
pub const UNAVAILABLE_NO_BINARY: &str = "no_binary";
pub const UNAVAILABLE_ROLE_REFUSED: &str = "role_refused";
pub const UNAVAILABLE_ENFORCEMENT: &str = "enforcement";
pub const UNAVAILABLE_CLONE_MISMATCH: &str = "clone_mismatch";

/// The system's folders on the tester's `PATH`, after the sandbox's own.
pub const SYSTEM_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

pub const FLOW_ID_PREFIX: &str = "flow-";

/// The refusals that the Python module defines itself, each a subclass of `ControllerError`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefusalKind {
    /// No flow of the checklist can be recognised, or not all of them. No tester starts.
    ChecklistUnrecognised,
    /// The tester's results cannot be used. Nothing is recorded.
    ResultsInvalid,
    /// What must confine the tester is missing or does not work. No tester starts.
    TesterUnavailable,
}

impl RefusalKind {
    /// The Python class.
    pub const fn class_name(self) -> &'static str {
        match self {
            RefusalKind::ChecklistUnrecognised => "ChecklistUnrecognised",
            RefusalKind::ResultsInvalid => "ResultsInvalid",
            RefusalKind::TesterUnavailable => "TesterUnavailable",
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            RefusalKind::ChecklistUnrecognised => GATE_CHECKLIST_UNRECOGNISED,
            RefusalKind::ResultsInvalid => GATE_RESULTS_INVALID,
            RefusalKind::TesterUnavailable => GATE_TESTER_UNAVAILABLE,
        }
    }
}

/// A refusal of this module with its message and evidence.
#[derive(Clone, Debug)]
pub struct Refusal {
    pub kind: RefusalKind,
    pub message: String,
    pub evidence: Vec<(String, Value)>,
}

impl Refusal {
    /// A value of the evidence.
    pub fn fact(&self, name: &str) -> Option<&Value> {
        let mut facts = self.evidence.iter();
        facts.find(|(key, _)| key == name).map(|(_, value)| value)
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

/// What a function of this module raises.
#[derive(Clone, Debug)]
pub enum ReviewError {
    Refused(Refusal),
    /// Any other exception, such as one of the reader of a linked checklist.
    Raised(Raised),
    /// Ctrl-C.
    Interrupted,
}

impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReviewError::Refused(refusal) => refusal.fmt(f),
            ReviewError::Raised(raised) => raised.fmt(f),
            ReviewError::Interrupted => f.write_str("interrupted"),
        }
    }
}

impl std::error::Error for ReviewError {}

impl From<Refusal> for ReviewError {
    fn from(refusal: Refusal) -> Self {
        ReviewError::Refused(refusal)
    }
}

impl From<WorkflowError> for ReviewError {
    fn from(error: WorkflowError) -> Self {
        ReviewError::Raised(error.into())
    }
}

impl From<Raised> for ReviewError {
    fn from(raised: Raised) -> Self {
        ReviewError::Raised(raised)
    }
}

impl From<ControllerError> for ReviewError {
    fn from(error: ControllerError) -> Self {
        ReviewError::Raised(error.into())
    }
}

/// The refusal of a tester that is unavailable, with its cause first in the evidence.
pub fn unavailable(cause: &str, message: String, facts: Vec<(&str, Value)>) -> Refusal {
    let cause = std::iter::once(("cause", string(cause)));
    Refusal {
        kind: RefusalKind::TesterUnavailable,
        message,
        evidence: evidence(cause.chain(facts).collect()),
    }
}

pub type Result<T, E = ReviewError> = std::result::Result<T, E>;

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}
