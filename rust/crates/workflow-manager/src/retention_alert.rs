//! Port of `workflow_manager/retention_alert.py`: the retention alert of `verify` and `doctor`.
//!
//! [`evaluate`] is pure. [`assess`] is the one gate: it reads the policy first and neither starts
//! anything nor asks about the script unless the policy is alerting. The script that runs is the
//! release's own copy, and only when the repository's is the same ([`release_script`]).

use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::datetime::{fromisoformat, Parsed};
use workflow_core::pyfmt::os::{path_text, py_is_symlink, py_join, py_normalize, py_realpath};
use workflow_platform::process::Interrupts;
use workflow_pyvalue::value::Value;

use crate::install::{self, InstallError};
use crate::installation::{Installation, InstallationError};
use crate::pyops::shell_quoted;
use crate::release::{Release, ReleaseError};
use crate::retention::{
    self, at_least, holds, members, next_step, next_step_for, number_of, query_failure, string_of,
    FetchError, NotAvailable, Outcome, EXECUTED, PROGRAM, PRUNE_FROM, SCRIPT, STEP_INCOMPLETE,
    STEP_RUN_DIRECTLY,
};
use crate::retention_policy::{self, PolicyState, State, THRESHOLDS};

pub const ALERT_MODES: [&str; 2] = ["notify", "both"];
pub const AGE_KEY: &str = "finished_max_age_days";
pub const DAY: u64 = 86400;
pub const RESERVED_IDS: [&str; 2] = ["runtime", "archive"];

pub const CAUSE_INCOMPLETE: &str = "the retention report is incomplete (the numbers are lower \
                                    bounds)";
pub const CAUSE_MODIFIED: &str =
    "the installed scripts/workflow_retention.py does not match the release";
pub const CAUSE_UNCHECKED: &str = "the installed release cannot be checked";
pub const CAUSE_NO_RELEASE: &str = "the installation record names no release";
pub const STEP_UNCHECKED: &str = "run the command again with the network, or with \
                                  WORKFLOW_MANAGER_RELEASE_SOURCE set to a mirror";
const STEP_LINK: &str = "put the release's file or folder in its place, then run the command again";

/// What passes, or is caught by, the `except Exception` boundaries here.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// Ctrl-C, which no boundary turns into text.
    Interrupted,
    /// A Python exception, by the name of its class.
    Exception(&'static str),
    /// A refusal of the port's own domain, where Python raises nothing: no boundary takes it.
    Refused(WorkflowError),
}

impl From<WorkflowError> for Failure {
    fn from(error: WorkflowError) -> Self {
        if error.is_a("KeyboardInterrupt") {
            Failure::Interrupted
        } else if error.is_domain_refusal() {
            Failure::Refused(error)
        } else {
            Failure::Exception(error.class())
        }
    }
}

impl From<InstallationError> for Failure {
    fn from(error: InstallationError) -> Self {
        Failure::Exception(match error {
            InstallationError::Corrupt(_) => "CorruptInstallationError",
            InstallationError::UnsupportedSchema(_) => "UnsupportedInstallationSchemaError",
            InstallationError::NotInstalled(_) => "NotInstalledError",
            InstallationError::Python(error) => return error.into(),
        })
    }
}

impl From<ReleaseError> for Failure {
    fn from(error: ReleaseError) -> Self {
        match error {
            ReleaseError::Integrity(_) => Failure::Exception("ReleaseIntegrityError"),
            ReleaseError::Python(error) => error.into(),
        }
    }
}

impl From<InstallError> for Failure {
    fn from(error: InstallError) -> Self {
        Failure::Exception(match error {
            InstallError::Install(_) => "InstallError",
            InstallError::AlreadyManaged(_) => "AlreadyManagedError",
            InstallError::NotManaged(_) => "NotManagedError",
            InstallError::TargetNotFound(_) => "TargetNotFoundError",
            InstallError::NotAGitRepository(_) => "NotAGitRepositoryError",
            InstallError::UnknownProfile(_) => "UnknownProfileError",
            InstallError::Collision { .. } => "CollisionError",
            InstallError::Drift { .. } => "DriftError",
            InstallError::Installation(error) => return error.into(),
            InstallError::Release(error) => return error.into(),
            InstallError::Python(error) => return error.into(),
            InstallError::Interrupted => return Failure::Interrupted,
        })
    }
}

impl From<FetchError> for Failure {
    fn from(error: FetchError) -> Self {
        match error {
            FetchError::Interrupted => Failure::Interrupted,
            FetchError::Python(error) => error.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Reached,
    Within,
    Unknown,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Reached => "reached",
            Status::Within => "within",
            Status::Unknown => "unknown",
        }
    }
}

/// One threshold of the policy against the report (`Result` in Python).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measured {
    /// A [`THRESHOLDS`] key.
    pub key: &'static str,
    pub status: Status,
    /// Bytes for `finished_folder_mib`; `None` without a report.
    pub value: Option<u64>,
    /// The policy's number (MiB for `finished_folder_mib`).
    pub limit: u64,
    /// The report was incomplete.
    pub lower_bound: bool,
    /// `finished_max_age_days` only: examined items with no usable age.
    pub unknown_age: u64,
}

pub fn alerting(state: &PolicyState) -> bool {
    state.state == State::Adopted && ALERT_MODES.contains(&state.mode.as_str())
}

pub fn incomplete(report: &Value) -> bool {
    let entries = members(report, "not_finished").iter();
    let failed = entries.filter_map(query_failure).next().is_some();
    report.get("complete") != Some(&Value::Bool(true))
        || !members(report, "read_errors").is_empty()
        || failed
}

/// A report timestamp as microseconds, or `None` when it is not of the exact form
/// `YYYY-MM-DDTHH:MM:SSZ` naming a date and time that exist.
pub fn moment(value: &Value) -> Option<i128> {
    let Value::Str(text) = value else {
        return None;
    };
    match fromisoformat(text) {
        Parsed::Aware(instant) if retention_policy::is_timestamp(value) => Some(instant),
        _ => None,
    }
}

/// `(old, unknown)` for the age threshold: the finished items with a review folder that are not
/// among the newest. One is old when it is more than `days` days older than the report; `old`
/// holds their ids in report order.
pub fn aged(report: &Value, days: u64) -> (Vec<&str>, u64) {
    let id = |entry| string_of(entry, "work_item_id");
    let newest: Vec<&str> = members(report, "kept_recent").iter().map(id).collect();
    let examined = members(report, "finished")
        .iter()
        .filter(|entry| holds(entry, "review_folder", "present") && !newest.contains(&id(entry)));
    let time = |value: Option<&Value>| value.and_then(moment);
    let now = time(report.get("generated_at"));
    let (mut old, mut unknown) = (Vec::new(), 0);
    for entry in examined {
        match (now, time(entry.get("last_transition"))) {
            (Some(now), Some(then)) => {
                if now - then > i128::from(days) * i128::from(DAY) * 1_000_000 {
                    old.push(id(entry));
                }
            }
            _ => unknown += 1,
        }
    }
    (old, unknown)
}

/// Whether the engine accepts the id; the alert's step and the cleanup's plan share this rule.
pub fn plannable_id(identifier: &str) -> bool {
    let start = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let bytes = identifier.as_bytes();
    bytes.len() <= 64
        && bytes.first().is_some_and(|b| start(*b))
        && bytes.iter().all(|b| start(*b) || matches!(b, b'_' | b'-'))
        && !RESERVED_IDS.contains(&identifier)
}

fn measured(key: &str, report: &Value) -> u64 {
    let total = |key| {
        let totals = report.get("totals");
        totals.map_or(0, |totals| number_of(totals, key))
    };
    match key {
        "finished_items" => members(report, "finished")
            .iter()
            .filter(|entry| holds(entry, "review_folder", "present"))
            .count() as u64,
        "finished_folder_mib" => total("finished_folder_bytes"),
        "archives" => total("archives"),
        _ => total("prunable"),
    }
}

/// One [`Measured`] per threshold that the adopted policy sets, in [`THRESHOLDS`] order; none
/// unless the policy is alerting. An incomplete report gives lower bounds: at or above the limit
/// is still reached, below it is unknown, never within.
pub fn evaluate(state: &PolicyState, report: Option<&Value>) -> Vec<Measured> {
    if !alerting(state) {
        return Vec::new();
    }
    let policy = state.policy.as_ref();
    let Some(thresholds) = policy.and_then(|policy| policy.get("thresholds")) else {
        return Vec::new();
    };
    let lower_bound = report.is_none_or(incomplete);
    let mut results = Vec::new();
    for (key, ..) in THRESHOLDS {
        if thresholds.get(key).is_none() {
            continue;
        }
        let limit = number_of(thresholds, key);
        let mut result = Measured {
            key,
            status: Status::Unknown,
            value: None,
            limit,
            lower_bound,
            unknown_age: 0,
        };
        if let Some(report) = report {
            // The age threshold counts old items and is reached at one.
            let (value, bound) = if key == AGE_KEY {
                let (old, unknown) = aged(report, limit);
                result.unknown_age = unknown;
                (old.len() as u64, 1)
            } else if key == "finished_folder_mib" {
                (measured(key, report), limit.saturating_mul(1 << 20))
            } else {
                (measured(key, report), limit)
            };
            result.value = Some(value);
            if value >= bound {
                result.status = Status::Reached;
            } else if !lower_bound {
                result.status = Status::Within;
            }
        }
        results.push(result);
    }
    results
}

// ---------------------------------------------------------------------------
// Is the installed script the release's?
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptState {
    Ok,
    Modified,
    Unchecked,
    NoRelease,
}

impl ScriptState {
    pub fn as_str(self) -> &'static str {
        match self {
            ScriptState::Ok => "ok",
            ScriptState::Modified => "modified",
            ScriptState::Unchecked => "unchecked",
            ScriptState::NoRelease => "no_release",
        }
    }
}

fn lexists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// [`ScriptState::Ok`] only when the release's manifest lists the file `path`, the installation
/// record lists it as managed and [`install::drift`] reports nothing for it. A release without it
/// and a tree without it are `Ok` too.
pub fn script_state(target: &Path, release: &Release, path: &str) -> Result<ScriptState, Failure> {
    let target = &py_normalize(target);
    let installation = Installation::read(target)?;
    let installable = release.installable(&installation.profile)?;
    let named = Value::Str(path.to_owned());
    let in_manifest = installable.iter().any(|a| a.target_path == named);
    let listed = installation.managed.iter().any(|(known, _)| known == path);
    let present = lexists(&py_join(target, Path::new(path)));
    if !in_manifest && !listed && !present {
        return Ok(ScriptState::Ok);
    }
    if !(in_manifest && listed) {
        return Ok(ScriptState::Modified);
    }
    if install::drift(target, release)?
        .iter()
        .any(|d| d.path == path)
    {
        return Ok(ScriptState::Modified);
    }
    Ok(ScriptState::Ok)
}

/// The cause and the step of a script state that keeps the script from running.
pub fn state_refusal(flag: ScriptState, target: &Path) -> Option<NotAvailable> {
    (flag != ScriptState::Ok).then(|| refused(flag, target))
}

/// [`state_refusal`] of a state that is not `Ok`.
fn refused(flag: ScriptState, target: &Path) -> NotAvailable {
    let quoted = shell_quoted(&path_text(target));
    let (cause, step) = match flag {
        ScriptState::NoRelease => (
            CAUSE_NO_RELEASE,
            format!(
                "{PROGRAM} --release-version X.Y.Z update {quoted} ({PROGRAM} releases lists them)"
            ),
        ),
        ScriptState::Unchecked => (CAUSE_UNCHECKED, STEP_UNCHECKED.to_owned()),
        ScriptState::Ok | ScriptState::Modified => {
            (CAUSE_MODIFIED, format!("{PROGRAM} update {quoted} --force"))
        }
    };
    NotAvailable {
        cause: cause.to_owned(),
        step,
    }
}

/// The installed release's own copy of the retention script. It owns the release, so the copy
/// lasts as long as this value does, and every run of the script must borrow from it.
#[derive(Debug)]
pub struct ReleaseScript<R> {
    path: PathBuf,
    _release: R,
}

impl<R> ReleaseScript<R> {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Why no script may run.
#[derive(Clone, Debug, PartialEq)]
pub enum ScriptError {
    /// `ScriptRefused`: the cause and the one step to take.
    Refused(NotAvailable),
    /// What passes the boundary: Ctrl-C, or a refusal of the port's domain.
    Stopped(Failure),
}

/// The installed release's own copy of the retention script, or why none may run. It is given
/// only when the repository's files are that release's ([`EXECUTED`]); no file of the repository
/// is ever started. `release_of` gives the installed release, and `installed` is the version the
/// installation record holds.
pub fn release_script<R: Deref<Target = Release>>(
    target: &Path,
    installed: &Value,
    release_of: impl FnOnce() -> Result<R, Failure>,
) -> Result<ReleaseScript<R>, ScriptError> {
    let target = &py_normalize(target);
    checked_copy(target, installed, release_of).map_err(|error| match error {
        ScriptError::Stopped(Failure::Exception(_)) => {
            ScriptError::Refused(refused(ScriptState::Unchecked, target))
        }
        other => other,
    })
}

fn checked_copy<R: Deref<Target = Release>>(
    target: &Path,
    installed: &Value,
    release_of: impl FnOnce() -> Result<R, Failure>,
) -> Result<ReleaseScript<R>, ScriptError> {
    let at = |path: &str| py_join(target, Path::new(path));
    if !lexists(&at(SCRIPT)) {
        return Err(ScriptError::Refused(retention::no_script_note(target)));
    }
    let [script, imported] = EXECUTED;
    for path in ["scripts", script, imported] {
        if py_is_symlink(&at(path)) {
            return Err(ScriptError::Refused(NotAvailable {
                cause: format!("{path} is a link, not the release's own"),
                step: STEP_LINK.to_owned(),
            }));
        }
    }
    if *installed == Value::None {
        let found = refused(ScriptState::NoRelease, target);
        return Err(ScriptError::Refused(found));
    }
    let stopped = ScriptError::Stopped;
    let release = release_of().map_err(stopped)?;
    for path in EXECUTED {
        if script_state(target, &release, path).map_err(stopped)? != ScriptState::Ok {
            let found = refused(ScriptState::Modified, target);
            return Err(ScriptError::Refused(NotAvailable {
                cause: found.cause.replace(SCRIPT, path),
                step: found.step,
            }));
        }
    }
    let path = location(&release).map_err(stopped)?;
    Ok(ReleaseScript {
        path,
        _release: release,
    })
}

/// Where the release itself holds the script.
fn location(release: &Release) -> Result<PathBuf, Failure> {
    let named = Value::Str(SCRIPT.to_owned());
    let artifacts = release.artifacts()?;
    let found = artifacts.iter().find(|a| a.target_path == named);
    let found = found.ok_or(Failure::Exception("StopIteration"))?;
    let Value::Str(location) = &found.location else {
        return Err(Failure::Exception("TypeError"));
    };
    Ok(py_realpath(&py_join(&release.root, Path::new(location)))?)
}

/// The report, from the script that `open_script` gives ([`release_script`]).
pub fn checked_fetch<R>(
    target: &Path,
    open_script: impl FnOnce() -> Result<ReleaseScript<R>, ScriptError>,
    interrupts: &Interrupts,
) -> Result<Outcome, Failure> {
    let script = match open_script() {
        Ok(script) => script,
        Err(ScriptError::Refused(refusal)) => return Ok(Outcome::Refusal(refusal)),
        Err(ScriptError::Stopped(failure)) => return Err(failure),
    };
    let found = retention::fetch(target, script.path(), retention::TIMEOUT, interrupts)?;
    Ok(found)
}

// ---------------------------------------------------------------------------
// What is printed
// ---------------------------------------------------------------------------

pub(crate) fn not_evaluated_lines(found: &NotAvailable) -> Vec<String> {
    vec![
        format!("retention alert: not evaluated: {}", found.cause),
        format!("  next: {}", found.step),
    ]
}

fn prune_step(version: &Value, target: &Path) -> Result<String, WorkflowError> {
    if !at_least(version, PRUNE_FROM)? {
        let target = shell_quoted(&path_text(target));
        return Ok(format!(
            "this Workflow release has no `prune` command; {PROGRAM} update {target}"
        ));
    }
    Ok(format!(
        "in the repository, run `python3 -I {SCRIPT} report` to list the prunable archives, then \
         `python3 -I {SCRIPT} prune ID --apply` for each"
    ))
}

/// The step for the age threshold: the oldest old item with a plannable id for which the script
/// has a command. Without one the answer is `nothing to archive`, never a young item.
fn age_step(
    report: &Value,
    days: u64,
    version: &Value,
    target: &Path,
) -> Result<String, WorkflowError> {
    let (old, _) = aged(report, days);
    let candidates: Vec<&Value> = members(report, "finished")
        .iter()
        .rev()
        .filter(|entry| {
            let id = string_of(entry, "work_item_id");
            old.contains(&id) && plannable_id(id)
        })
        .collect();
    let removing = members(report, "removing");
    for entry in &candidates {
        let step = next_step_for(&[entry], removing, version, target)?;
        if !step.starts_with("nothing to archive") {
            return Ok(step);
        }
    }
    next_step_for(&candidates, removing, version, target)
}

/// What to do about one reached threshold.
pub(crate) fn step(
    result: &Measured,
    report: &Value,
    version: &Value,
    target: &Path,
) -> Result<String, WorkflowError> {
    if result.key == AGE_KEY {
        return age_step(report, result.limit, version, target);
    }
    if matches!(result.key, "finished_items" | "finished_folder_mib") {
        return next_step(report, version, target);
    }
    if result.key == "prunable_archives" || measured("prunable_archives", report) > 0 {
        return prune_step(version, target);
    }
    let observed = if incomplete(report) {
        "no prunable archive was observed (the report is incomplete)"
    } else {
        "none can be pruned"
    };
    Ok(format!(
        "no archive is past the time to live yet, so {observed}: raise thresholds.archives in the \
         policy if the store is meant to be this large, then adopt it again ({})",
        retention_policy::adopt_command(target)
    ))
}

/// The measured number and the limit, as printed.
fn shown(result: &Measured) -> (String, String) {
    let prefix = if result.lower_bound { "at least " } else { "" };
    let value = result.value.unwrap_or_default();
    let limit = result.limit;
    if result.key == AGE_KEY {
        return (format!("{prefix}{value} items"), format!("{limit} days"));
    }
    let (value, unit) = match result.key {
        "finished_folder_mib" => (value >> 20, " MiB"),
        _ => (value, ""),
    };
    (format!("{prefix}{value}{unit}"), format!("{limit}{unit}"))
}

/// The lines for the results of a report: none when every threshold is within.
pub fn render(
    state: &PolicyState,
    results: &[Measured],
    report: &Value,
    version: &Value,
    target: &Path,
) -> Result<Vec<String>, WorkflowError> {
    let reached: Vec<&Measured> = results
        .iter()
        .filter(|r| r.status == Status::Reached)
        .collect();
    if reached.is_empty() {
        if results.iter().any(|r| r.status == Status::Unknown) {
            return Ok(not_evaluated_lines(&NotAvailable {
                cause: CAUSE_INCOMPLETE.to_owned(),
                step: STEP_INCOMPLETE.to_owned(),
            }));
        }
        return Ok(Vec::new());
    }
    let digest = state.digest.as_deref().unwrap_or_default();
    let mut lines = vec![format!(
        "retention alert: {} of {} thresholds reached (mode {}, policy {})",
        reached.len(),
        results.len(),
        state.mode,
        retention_policy::digest_shown(digest)
    )];
    for result in results.iter().filter(|r| r.status != Status::Within) {
        let done = result.status == Status::Reached;
        let text = if done {
            "reached"
        } else {
            "not known (the report is incomplete)"
        };
        if result.key == AGE_KEY {
            let label = format!("finished older than {} days", result.limit);
            if !done {
                lines.push(format!("  {label}: {text}"));
                continue;
            }
            let mut value = shown(result).0;
            if result.unknown_age > 0 {
                value.push_str(&format!(
                    ", {} more with no usable last transition (not counted)",
                    result.unknown_age
                ));
            }
            lines.push(format!("  {label}: {value}: {text}"));
            continue;
        }
        let named = THRESHOLDS.iter().find(|(key, ..)| *key == result.key);
        let label = named.map_or(result.key, |(_, _, label)| label);
        let (value, limit) = shown(result);
        lines.push(format!("  {label}: {value}, limit {limit}: {text}"));
    }
    let mut steps: Vec<String> = Vec::new();
    for result in reached {
        let step = step(result, report, version, target)?;
        if !steps.contains(&step) {
            steps.push(step);
        }
    }
    if incomplete(report) && !steps.iter().any(|s| s == STEP_INCOMPLETE) {
        steps.push(STEP_INCOMPLETE.to_owned());
    }
    lines.push(format!("  next: {}", steps.join("; ")));
    Ok(lines)
}

/// What the alert decided. A policy that is not alerting has neither a reason nor results.
#[derive(Clone, Debug, PartialEq)]
pub struct Assessment {
    pub state: PolicyState,
    /// Why nothing was evaluated.
    pub not_evaluated: Option<NotAvailable>,
    pub results: Vec<Measured>,
    pub report: Option<Value>,
}

impl Assessment {
    fn new(state: PolicyState) -> Assessment {
        Assessment {
            state,
            not_evaluated: None,
            results: Vec::new(),
            report: None,
        }
    }
}

/// The one assessment that the text and the JSON alert both render. `script_state` and `outcome`
/// are called only for an alerting policy, `outcome` only when the script may run; a caller that
/// has a report already returns it from `outcome`. One boundary turns an exception into a reason.
pub fn assess(
    target: &Path,
    script_state: impl FnOnce() -> Result<ScriptState, Failure>,
    outcome: impl FnOnce() -> Result<Outcome, Failure>,
) -> Result<Assessment, Failure> {
    let mut found = Assessment::new(retention_policy::load(target));
    if !alerting(&found.state) {
        return Ok(found);
    }
    let fetched = script_state().and_then(|flag| match state_refusal(flag, target) {
        Some(refusal) => Ok(Outcome::Refusal(refusal)),
        None => outcome(),
    });
    match fetched {
        Ok(Outcome::Report(report)) => {
            found.results = evaluate(&found.state, Some(&report));
            found.report = Some(report);
        }
        Ok(Outcome::Refusal(refusal)) => found.not_evaluated = Some(refusal),
        Err(Failure::Exception(class)) => {
            found.not_evaluated = Some(NotAvailable {
                cause: class.to_owned(),
                step: STEP_RUN_DIRECTLY.to_owned(),
            });
        }
        Err(passed) => return Err(passed),
    }
    Ok(found)
}

/// The alert's lines: none unless the policy is alerting, and then none when every threshold is
/// within. The arguments are those of [`assess`].
pub fn alert_lines(
    target: &Path,
    version: &Value,
    script_state: impl FnOnce() -> Result<ScriptState, Failure>,
    outcome: impl FnOnce() -> Result<Outcome, Failure>,
) -> Result<Vec<String>, Failure> {
    let found = assess(target, script_state, outcome)?;
    if let Some(reason) = &found.not_evaluated {
        return Ok(not_evaluated_lines(reason));
    }
    let Some(report) = &found.report else {
        return Ok(Vec::new());
    };
    match render(&found.state, &found.results, report, version, target).map_err(Failure::from) {
        Ok(lines) => Ok(lines),
        Err(Failure::Exception(class)) => Ok(not_evaluated_lines(&NotAvailable {
            cause: class.to_owned(),
            step: STEP_RUN_DIRECTLY.to_owned(),
        })),
        Err(passed) => Err(passed),
    }
}
