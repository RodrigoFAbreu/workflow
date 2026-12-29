//! Port of `workflow_manager/retention_cleanup.py`: the preview of a retention cleanup.
//!
//! [`preflight`] checks every precondition in order and starts nothing but Git until the cheap
//! checks have passed; then the retention report runs once. [`select`] makes the plan and
//! [`preview_lines`] shows it with its digest. Only [`retention_run`](crate::retention_run)
//! applies a plan.

use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::time::Duration;

use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{path_text, py_normalize, str_units};
use workflow_platform::process::Interrupts;
use workflow_pyvalue::value::{dumps_with, DumpOptions, Value};

use crate::compatibility::{communicate, git_argv, git_env, Communicated, NotRun};
use crate::pyops::{shell_quoted, truthy};
use crate::retention::{
    self, at_least, holds, members, number_of, shown, string_of, Outcome as Fetched, PROGRAM,
    STEP_INCOMPLETE,
};
use crate::retention_alert::{
    aged, incomplete, plannable_id, Failure, ReleaseScript, ScriptError, ScriptState, AGE_KEY,
    CAUSE_INCOMPLETE, CAUSE_MODIFIED, CAUSE_NO_RELEASE, CAUSE_UNCHECKED, STEP_UNCHECKED,
};
use crate::retention_policy::{
    self as policy, adopt_command, digest_shown, PolicyState, State, DIRECTORY, POLICY_FILE,
    RECORD_FILE, THRESHOLDS,
};
use crate::source::is_strict_version;

pub use crate::retention_policy::Refusal;

/// Older engines can end in a traceback in the middle of a removal.
pub const CLEANUP_FROM: [u64; 3] = [2, 25, 5];
/// Items one run plans, at most.
pub const CAP: usize = 5;
/// The count and size rules.
pub const COUNTED: [&str; 2] = ["finished_items", FOLDERS];
/// What archiving and removing can lower.
pub const LOWERED: [&str; 3] = ["finished_items", FOLDERS, AGE_KEY];
pub const CLEANUP_MODES: [&str; 2] = ["cleanup", "both"];
pub const GIT_TIMEOUT: Duration = Duration::from_secs(30);
/// Interrupted removals named in a refusal.
pub const PROBLEM_LIMIT: usize = 5;

pub const REASON_TRACKED: &str = "Git tracks files under its review folder (the engine archives \
                                  untracked folders only)";
pub const REASON_ID: &str = "its id is not one the engine accepts";
pub const REASON_ARCHIVE: &str = "the index does not show that its archive is of this repository";
pub const BY_HAND: &str =
    "by hand, one item at a time: the Workflow's user-only `/archive-finished-item ID`; for an \
     item that is already archived, `python3 -I scripts/workflow_retention.py remove ID --apply` \
     alone";

const FOLDERS: &str = "finished_folder_mib";
const OPENING: &str = "run the retention cleanup ";

/// The sentence that confirms the plan with this digest.
pub fn sentence(plan_digest: &str) -> String {
    format!("Run the retention cleanup {}.", digest_shown(plan_digest))
}

/// Whether `text` names the plan: at least one sentence, after whitespace collapse and ignoring
/// case, and every one with this digest. Anything but a string is no confirmation.
pub fn confirmation_holds(text: &Value, plan_digest: &str) -> bool {
    policy::names(&policy::found_in(OPENING, text), plan_digest)
}

// ---------------------------------------------------------------------------
// The preflight
// ---------------------------------------------------------------------------

/// Why [`preflight`] cleared nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum Stop<E> {
    /// Nothing was written.
    Refusal(Refusal),
    /// What is no refusal: Ctrl-C, or an error of the caller's own closures.
    Raised(E),
}

fn refusal(cause: impl Into<String>, step: impl Into<String>) -> Refusal {
    Refusal {
        cause: cause.into(),
        step: step.into(),
    }
}

/// `git -C TARGET ARGS` with the Manager's own flags and environment, so that no configured hook
/// runs and Git writes nothing. `GIT_CONFIG_PARAMETERS`, which outranks `config`, is dropped.
fn git(
    target: &Path,
    args: &[&str],
    config: &[(OsString, OsString)],
    interrupts: &Interrupts,
) -> Result<Communicated, Stop<Failure>> {
    let env = git_env(target, config, true);
    let argv = git_argv(target, args);
    communicate(target, &argv, &env, None, GIT_TIMEOUT, interrupts).map_err(|error| match error {
        NotRun::Interrupted => Stop::Raised(Failure::Interrupted),
        NotRun::Exception(class) => Stop::Refusal(refusal(
            format!("retention cleanup: Git could not be asked ({class})"),
            "run `git status` in the repository and fix what it names, then run the command again",
        )),
    })
}

/// `None` when the policy file and the adoption record are both at HEAD with exactly the bytes of
/// the working files, else the name of the first one that is not.
fn committed(target: &Path, interrupts: &Interrupts) -> Result<Option<String>, Stop<Failure>> {
    let files = [
        (policy::policy_path(target), POLICY_FILE),
        (policy::record_path(target), RECORD_FILE),
    ];
    for (path, name) in files {
        let relative = format!("{DIRECTORY}/{name}");
        let object = format!("HEAD:./{relative}");
        let (status, committed, _) = git(target, &["show", &object], &[], interrupts)?;
        let same = fs::read(path).is_ok_and(|working| working == committed);
        if status != 0 || !same {
            return Ok(Some(relative));
        }
    }
    Ok(None)
}

/// The settings that switch off every configured filter driver, whose clean or process command
/// `git status` can start. An empty command is no filter, and `required` would make Git fail on it.
fn filter_overrides(
    target: &Path,
    interrupts: &Interrupts,
) -> Result<Vec<(OsString, OsString)>, Stop<Failure>> {
    let names = ["config", "-z", "--name-only", "--get-regexp", r"^filter\."];
    let (status, stdout, _) = git(target, &names, &[], interrupts)?;
    if !matches!(status, 0 | 1) {
        return Err(Stop::Refusal(refusal(
            "retention cleanup: `git config` failed",
            "run `git config --list` in the repository and fix what it names, then run the \
             command again",
        )));
    }
    // In the order of Python's strings.
    let mut drivers = BTreeSet::new();
    for entry in stdout.split(|byte| *byte == 0) {
        let Some(rest) = entry.strip_prefix(b"filter.") else {
            continue;
        };
        if let Some(dot) = rest.iter().rposition(|byte| *byte == b'.') {
            drivers.insert((str_units(&rest[..dot]), &rest[..dot]));
        }
    }
    let mut pairs = Vec::new();
    for (_, driver) in drivers {
        for (key, value) in [
            (&b".clean"[..], ""),
            (b".smudge", ""),
            (b".process", ""),
            (b".required", "false"),
        ] {
            let name = [b"filter.", driver, key].concat();
            pairs.push((OsString::from_vec(name), value.into()));
        }
    }
    Ok(pairs)
}

/// Whether no tracked file is changed. A submodule's work tree is not looked at, because it reads
/// the submodule's own configuration; a submodule at another commit is a change.
fn clean_tree(target: &Path, interrupts: &Interrupts) -> Result<bool, Stop<Failure>> {
    let overrides = filter_overrides(target, interrupts)?;
    let args = [
        "status",
        "--porcelain",
        "-z",
        "--untracked-files=no",
        "--ignore-submodules=dirty",
    ];
    let (status, stdout, _) = git(target, &args, &overrides, interrupts)?;
    if status != 0 {
        return Err(Stop::Refusal(refusal(
            "retention cleanup: `git status` failed",
            "run `git status` in the repository and fix what it names, then run the command again",
        )));
    }
    Ok(stdout.is_empty())
}

/// The refusal of a policy that is not adopted.
fn policy_refusal(state: &PolicyState, target: &Path) -> Result<Refusal, Failure> {
    let step = policy::step_for(state.state, target)?;
    let Some(words) = state.state.words() else {
        return Ok(refusal(
            format!(
                "retention cleanup: no retention policy is adopted (there is no \
                 {DIRECTORY}/{POLICY_FILE})"
            ),
            step,
        ));
    };
    let mut cause = format!("retention policy: {} ({words})", state.state);
    if let Some(problem) = state.problems.first() {
        if state.state == State::Invalid {
            cause.push_str(&format!(": {problem}"));
        }
    }
    Ok(refusal(cause, step))
}

/// What a run needs. The release's own copy of the script lasts as long as this value.
#[derive(Debug)]
pub struct Cleared<R> {
    pub state: PolicyState,
    pub report: Value,
    pub script: ReleaseScript<R>,
}

/// `None` when the adopted `state` authorises an unattended cleanup, else why not. Only
/// [`PolicyState::unattended`] is asked for the authority, never the policy.
pub fn unattended_refusal(state: &PolicyState, target: &Path) -> Option<Refusal> {
    const NOT: &str = "retention cleanup: --unattended is not authorised";
    let again = adopt_command(target);
    let declared = state.policy.as_ref().and_then(|p| p.get("unattended"));
    if declared.is_none() {
        return Some(refusal(
            format!("{NOT}: the adopted policy has no unattended key"),
            format!(
                "add the unattended key to {DIRECTORY}/{POLICY_FILE}, commit it, then run {again} \
                 and adopt it with the unattended sentence"
            ),
        ));
    }
    let Some(authorised) = &state.unattended else {
        return Some(refusal(
            format!("{NOT}: the adoption does not hold the unattended sentence"),
            format!(
                "run {again} and adopt the policy again with the unattended sentence it prints"
            ),
        ));
    };
    if !cleans(authorised) {
        return Some(refusal(
            format!("{NOT}: unattended.cleanup is false"),
            format!(
                "set unattended.cleanup to true in {DIRECTORY}/{POLICY_FILE}, commit it, then run \
                 {again} and adopt it with the unattended sentence"
            ),
        ));
    }
    None
}

/// Whether the authorised unattended settings allow a cleanup.
pub(crate) fn cleans(unattended: &Value) -> bool {
    unattended.get("cleanup").is_some_and(truthy)
}

/// Check every precondition in order, the first refusal winning. That the repository is managed
/// is the caller's to check. Nothing but Git starts before the report. `open_script` gives the
/// release's copy of the script; `record_refusal` words the refusal of an unreadable `version`.
pub fn preflight<R, E: From<Failure>>(
    target: &Path,
    version: &Value,
    script_state: impl FnOnce() -> Result<ScriptState, Failure>,
    open_script: impl FnOnce() -> Result<ReleaseScript<R>, ScriptError>,
    record_refusal: Option<&dyn Fn() -> Result<Refusal, E>>,
    unattended: bool,
    interrupts: &Interrupts,
) -> Result<Cleared<R>, Stop<E>> {
    let target = &py_normalize(target);
    let quoted = shell_quoted(&path_text(target));
    let refuse = |cause: String, step: String| Err(Stop::Refusal(Refusal { cause, step }));
    let raised = |failure: Failure| Stop::Raised(E::from(failure));
    let stopped = |stop: Stop<Failure>| match stop {
        Stop::Refusal(refusal) => Stop::Refusal(refusal),
        Stop::Raised(failure) => raised(failure),
    };

    // 2. The policy is adopted, with a mode that allows cleanup.
    let state = policy::load(target);
    if state.state != State::Adopted {
        let found = policy_refusal(&state, target).map_err(raised)?;
        return Err(Stop::Refusal(found));
    }
    if !CLEANUP_MODES.contains(&state.mode.as_str()) {
        return refuse(
            format!(
                "retention cleanup: the adopted mode is {}, which does not allow cleanup",
                state.mode
            ),
            format!(
                "set mode to \"cleanup\" or \"both\" in {DIRECTORY}/{POLICY_FILE}, then run {}",
                adopt_command(target)
            ),
        );
    }
    // 2b. The adoption authorises an unattended run.
    if unattended {
        if let Some(found) = unattended_refusal(&state, target) {
            return Err(Stop::Refusal(found));
        }
    }
    // 3. Both files are at HEAD, unchanged.
    if let Some(missing) = committed(target, interrupts).map_err(stopped)? {
        return refuse(
            format!(
                "retention cleanup: {missing} is not committed at HEAD with the bytes that were \
                 adopted"
            ),
            format!(
                "commit {DIRECTORY}/{POLICY_FILE} and {DIRECTORY}/{RECORD_FILE}, then run the \
                 command again"
            ),
        );
    }
    // 4. No tracked file is changed.
    if !clean_tree(target, interrupts).map_err(stopped)? {
        return refuse(
            "retention cleanup: a tracked file is changed".to_owned(),
            "commit or restore the change, or run the command from a clean checkout".to_owned(),
        );
    }
    // 5. The release is one that can be trusted with a removal.
    let release = match version {
        Value::Str(text) if is_strict_version(text) => text,
        _ => {
            if let Some(record_refusal) = record_refusal {
                let found = record_refusal().map_err(Stop::Raised)?;
                return Err(Stop::Refusal(found));
            }
            return refuse(
                "retention cleanup: the installation record names no release that can be read"
                    .to_owned(),
                format!("{PROGRAM} --release-version X.Y.Z update {quoted}"),
            );
        }
    };
    if !at_least(version, CLEANUP_FROM).map_err(|error| raised(error.into()))? {
        let needed = CLEANUP_FROM.map(|part| part.to_string()).join(".");
        return refuse(
            format!(
                "retention cleanup: the installed Workflow release {release} is older than \
                 {needed} (an older engine can end in a traceback in the middle of a removal)"
            ),
            format!("{PROGRAM} update {quoted}"),
        );
    }
    // 6. The installed script is the release's own.
    let flag = match script_state() {
        Err(Failure::Exception(_)) => ScriptState::Unchecked,
        flag => flag.map_err(raised)?,
    };
    let (cause, step) = match flag {
        ScriptState::Ok => ("", String::new()),
        ScriptState::NoRelease => (
            CAUSE_NO_RELEASE,
            format!("{PROGRAM} --release-version X.Y.Z update {quoted}"),
        ),
        ScriptState::Unchecked => (CAUSE_UNCHECKED, STEP_UNCHECKED.to_owned()),
        ScriptState::Modified => (CAUSE_MODIFIED, format!("{PROGRAM} update {quoted} --force")),
    };
    if flag != ScriptState::Ok {
        return refuse(format!("retention cleanup: {cause}"), step);
    }
    // The script finds the archive store by HOME alone: no argument of the Manager's names one.
    // An empty HOME is the root folder there.
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    if home.is_some_and(|home| !Path::new(&home).is_absolute()) {
        return refuse(
            "retention cleanup: HOME is not an absolute path".to_owned(),
            "set HOME to the absolute path of your home folder, then run the command again"
                .to_owned(),
        );
    }
    // 7. The report.
    let script = match open_script() {
        Ok(script) => script,
        Err(ScriptError::Refused(found)) => {
            return refuse(format!("retention cleanup: {}", found.cause), found.step)
        }
        Err(ScriptError::Stopped(failure)) => return Err(raised(failure)),
    };
    let fetched = retention::fetch(target, script.path(), retention::TIMEOUT, interrupts);
    let report = match fetched.map_err(|error| raised(error.into()))? {
        Fetched::Report(report) => report,
        Fetched::Refusal(found) => return refuse(found.cause, found.step),
    };
    // 8. It is complete, and no removal was interrupted.
    if incomplete(&report) {
        return refuse(
            format!("retention cleanup: {CAUSE_INCOMPLETE}"),
            STEP_INCOMPLETE.to_owned(),
        );
    }
    let interrupted = members(&report, "removing");
    if !interrupted.is_empty() {
        let named: Vec<String> = interrupted.iter().take(PROBLEM_LIMIT).map(shown).collect();
        let more = match interrupted.len().saturating_sub(PROBLEM_LIMIT) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        return refuse(
            format!(
                "retention cleanup: a removal was interrupted ({}{more})",
                named.join(", ")
            ),
            "finish it with the user-only `python3 -I scripts/workflow_retention.py remove ID \
             --apply` in the repository, then run the command again"
                .to_owned(),
        );
    }
    Ok(Cleared {
        state,
        report,
        script,
    })
}

// ---------------------------------------------------------------------------
// The selection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    ArchiveThenRemove,
    /// It is archived already.
    RemoveOnly,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Action::ArchiveThenRemove => "archive then remove",
            Action::RemoveOnly => "remove only",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub work_item_id: String,
    pub action: Action,
    pub bytes: u64,
}

/// Where a run of the plan leaves the thresholds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Settled,
    Capped,
    Exhausted,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Settled => "settled",
            Outcome::Capped => "cap",
            Outcome::Exhausted => "exhausted",
        }
    }
}

/// Numbers by their [`LOWERED`] key. They can go below zero, and beyond 64 bits.
pub type Numbers = Vec<(&'static str, i128)>;

fn number(numbers: &Numbers, key: &str) -> Option<i128> {
    let found = numbers.iter().find(|(known, _)| *known == key);
    found.map(|(_, number)| *number)
}

fn lower(numbers: &mut Numbers, key: &str, by: i128) {
    for (known, number) in numbers {
        if *known == key {
            *number -= by;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub repository: String,
    pub policy_digest: String,
    pub mode: String,
    /// The policy's thresholds that a cleanup can lower.
    pub thresholds: Numbers,
    /// What was measured: bytes for the folders.
    pub before: Numbers,
    pub after: Numbers,
    /// The keys at or above their limit before the run.
    pub reached: Vec<&'static str>,
    /// Finished items with a review folder.
    pub candidates: usize,
    pub items: Vec<Item>,
    /// Each id as shown, with the reason.
    pub skipped: Vec<(String, &'static str)>,
    /// `None` when there is nothing to do.
    pub outcome: Option<Outcome>,
    /// Examined items with no usable last transition; for the age threshold only.
    pub unknown_age: u64,
    /// The ids that the unattended `keep_recent` holds back beyond the engine's own.
    pub kept: Vec<String>,
    /// The policy's unattended `keep_recent`, which counts the engine's; 0 when not applied.
    pub keep_recent: u64,
    pub engine_keep: u64,
}

/// The age threshold counts old items and is reached at one: its number is a duration.
fn limit(key: &str, threshold: i128) -> i128 {
    match key {
        AGE_KEY => 1,
        FOLDERS => threshold << 20,
        _ => threshold,
    }
}

fn at_limit(numbers: &Numbers, thresholds: &Numbers, keys: &[&'static str]) -> Vec<&'static str> {
    let reached = |key: &&'static str| {
        let threshold = number(thresholds, key);
        threshold.is_some_and(|t| number(numbers, key).is_some_and(|n| n >= limit(key, t)))
    };
    keys.iter().copied().filter(reached).collect()
}

/// Why an entry may not be planned.
fn ineligible(report: &Value, entry: &Value) -> Option<&'static str> {
    if !plannable_id(id(entry)) {
        return Some(REASON_ID);
    }
    let folder = entry.get("review_folder").unwrap_or(&Value::None);
    if number_of(folder, "tracked_files") > 0 {
        return Some(REASON_TRACKED);
    }
    // One item that the engine refuses would stop the run before the others.
    let elsewhere = |archive: &&Value| {
        string_of(archive, "work_item_id") == id(entry) && string_of(archive, "item") != "finished"
    };
    members(report, "archives")
        .iter()
        .find(elsewhere)
        .map(|_| REASON_ARCHIVE)
}

fn id(entry: &Value) -> &str {
    string_of(entry, "work_item_id")
}

fn folder_bytes(entry: &Value) -> u64 {
    let folder = entry.get("review_folder");
    folder.map_or(0, |folder| number_of(folder, "bytes"))
}

/// The thresholds of a valid policy that a cleanup can lower.
fn lowered(state: &PolicyState) -> Numbers {
    let policy = state.policy.as_ref();
    let set = policy.and_then(|policy| policy.get("thresholds"));
    let threshold = |key: &'static str| match set?.get(key)? {
        // A valid policy has no other number: this one is never reached.
        Value::Int(digits) => Some((key, digits.parse().unwrap_or(i64::MAX).into())),
        _ => None,
    };
    LOWERED.into_iter().filter_map(threshold).collect()
}

/// The plan for an adopted policy and a complete report, for the preview, the confirmed run and
/// the unattended one. When the state authorises an unattended cleanup, the newest entries that
/// the policy's `keep_recent` holds back are never planned; they still count.
pub fn select(state: &PolicyState, report: &Value) -> Plan {
    let thresholds = lowered(state);
    let finished = members(report, "finished");
    let authorised = state.unattended.as_ref().filter(|found| cleans(found));
    let (keep_recent, engine_keep) = authorised.map_or((0, 0), |found| {
        let own = number_of(found, "keep_recent");
        (own, number_of(report, "keep_recent"))
    });
    let extra = usize::try_from(keep_recent.saturating_sub(engine_keep)).unwrap_or(usize::MAX);
    let kept: Vec<&str> = finished.iter().take(extra).map(id).collect();

    // The report lists the newest first; the oldest are cleaned first.
    let candidates: Vec<&Value> = finished
        .iter()
        .rev()
        .filter(|entry| holds(entry, "review_folder", "present"))
        .collect();
    let totals = report.get("totals").unwrap_or(&Value::None);
    let mut before: Numbers = vec![
        ("finished_items", candidates.len() as i128),
        (FOLDERS, number_of(totals, "finished_folder_bytes").into()),
    ];
    let (mut old, mut unknown_age) = (HashSet::new(), 0);
    if let Some(days) = number(&thresholds, AGE_KEY) {
        let (ids, unknown) = aged(report, u64::try_from(days).unwrap_or(0));
        before.push((AGE_KEY, ids.len() as i128));
        old = ids.into_iter().collect();
        unknown_age = unknown;
    }
    let reached = at_limit(&before, &thresholds, &LOWERED);
    let mut plan = Plan {
        repository: string_of(report, "repository").to_owned(),
        policy_digest: state.digest.clone().unwrap_or_default(),
        mode: state.mode.clone(),
        after: before.clone(),
        thresholds,
        before,
        reached,
        candidates: candidates.len(),
        items: Vec::new(),
        skipped: Vec::new(),
        outcome: None,
        unknown_age,
        kept: kept.iter().map(|id| (*id).to_owned()).collect(),
        keep_recent,
        engine_keep,
    };
    if plan.reached.is_empty() {
        return plan;
    }

    let mut eligible = Vec::new();
    for entry in candidates {
        let own = id(entry);
        if kept.contains(&own) {
            continue;
        }
        match ineligible(report, entry) {
            None => eligible.push(entry),
            Some(REASON_ID) => {
                let named = shown(&Value::Str(own.to_owned()));
                plan.skipped.push((named, REASON_ID));
            }
            Some(reason) => plan.skipped.push((own.to_owned(), reason)),
        }
    }
    let is_old = |entry: &Value| old.contains(id(entry));
    let mut old_left = eligible.iter().filter(|entry| is_old(entry)).count();
    for entry in &eligible {
        if plan.items.len() == CAP {
            break;
        }
        let counted = !at_limit(&plan.after, &plan.thresholds, &COUNTED).is_empty();
        if !counted && old_left == 0 {
            break;
        }
        if !counted && !is_old(entry) {
            // The age rule alone passes over a young item, or one of unknown age.
            continue;
        }
        let action = if holds(entry, "archive", "present") {
            Action::RemoveOnly
        } else {
            Action::ArchiveThenRemove
        };
        let bytes = folder_bytes(entry);
        plan.items.push(Item {
            work_item_id: id(entry).to_owned(),
            action,
            bytes,
        });
        lower(&mut plan.after, "finished_items", 1);
        lower(&mut plan.after, FOLDERS, bytes.into());
        if is_old(entry) {
            old_left -= 1;
            lower(&mut plan.after, AGE_KEY, 1);
        }
    }
    plan.outcome = Some(
        if at_limit(&plan.after, &plan.thresholds, &LOWERED).is_empty() {
            Outcome::Settled
        } else {
            let planned = |entry: &Value| plan.items.iter().any(|i| i.work_item_id == id(entry));
            let more: Vec<&Value> = eligible.into_iter().filter(|e| !planned(e)).collect();
            let counted = !at_limit(&plan.after, &plan.thresholds, &COUNTED).is_empty();
            let can_plan = !more.is_empty() && (counted || more.into_iter().any(is_old));
            if plan.items.len() == CAP && can_plan {
                Outcome::Capped
            } else {
                Outcome::Exhausted
            }
        },
    );
    plan
}

// ---------------------------------------------------------------------------
// The digest and the preview
// ---------------------------------------------------------------------------

/// The sha256 of the repository, the policy's digest and each item's id and action, in order.
pub fn plan_digest(plan: &Plan) -> String {
    let text = |text: &str| Value::Str(text.to_owned());
    let item =
        |item: &Item| Value::List(vec![text(&item.work_item_id), text(item.action.as_str())]);
    let body = Value::Dict(vec![
        ("repository".to_owned(), text(&plan.repository)),
        ("policy".to_owned(), text(&plan.policy_digest)),
        (
            "items".to_owned(),
            Value::List(plan.items.iter().map(item).collect()),
        ),
    ]);
    let data = dumps_with(&body, &DumpOptions::COMPACT_SORTED).expect("only a number can fail");
    sha256_hex(data.as_bytes())
}

/// Python's `bytes // 2**20`, which rounds down below zero too.
fn mib(bytes: i128) -> i128 {
    bytes >> 20
}

fn label(key: &str) -> &'static str {
    let named = THRESHOLDS.iter().find(|(known, ..)| *known == key);
    named.map_or("", |(_, _, label)| label)
}

fn age_label(plan: &Plan) -> String {
    let days = number(&plan.thresholds, AGE_KEY).unwrap_or_default();
    format!("finished older than {days} days")
}

/// A measured number with its limit. The limit of the age threshold is in its label.
pub(crate) fn measured(key: &str, numbers: &Numbers, plan: &Plan) -> String {
    let limit = number(&plan.thresholds, key).unwrap_or_default();
    match key {
        AGE_KEY => plain(key, numbers, plan),
        FOLDERS => format!("{} (limit {limit} MiB)", plain(key, numbers, plan)),
        _ => format!("{} (limit {limit})", plain(key, numbers, plan)),
    }
}

/// A measured number without its limit.
fn plain(key: &str, numbers: &Numbers, plan: &Plan) -> String {
    let value = number(numbers, key).unwrap_or_default();
    match key {
        AGE_KEY => format!("{} {value}", age_label(plan)),
        FOLDERS => format!("{} {} MiB", label(key), mib(value)),
        _ => format!("{} {value}", label(key)),
    }
}

fn names(keys: &[&str], plan: &Plan) -> String {
    let name = |key: &&str| match *key {
        AGE_KEY => age_label(plan),
        key => label(key).to_owned(),
    };
    keys.iter().map(name).collect::<Vec<_>>().join(" and ")
}

fn age_note(plan: &Plan) -> Option<String> {
    let note = number(&plan.thresholds, AGE_KEY).is_some() && plan.unknown_age > 0;
    note.then(|| {
        format!(
            "  age not known: {} finished items with no usable last transition are never planned \
             by the age rule",
            plan.unknown_age
        )
    })
}

/// What `retention-cleanup` prints. `extra` goes before the `next:` line, or after everything
/// when there is nothing to do.
pub fn preview_lines(plan: &Plan, target: &Path, extra: &[String]) -> Vec<String> {
    let set = || plan.thresholds.iter().map(|(key, _)| *key);
    let Some(outcome) = plan.outcome else {
        let mut lines = Vec::new();
        if plan.thresholds.is_empty() {
            lines.push(
                "retention cleanup: nothing to do (the policy sets no threshold that cleanup can \
                 lower)"
                    .to_owned(),
            );
        } else {
            let part = |key: &'static str| {
                let value = number(&plan.before, key).unwrap_or_default();
                let limit = number(&plan.thresholds, key).unwrap_or_default();
                match key {
                    AGE_KEY => plain(key, &plan.before, plan),
                    FOLDERS => format!("{} {} of {limit} MiB", label(key), mib(value)),
                    _ => format!("{} {value} of {limit}", label(key)),
                }
            };
            let parts = set().map(part).collect::<Vec<_>>().join(", ");
            lines.push(format!("retention cleanup: nothing to do ({parts})"));
            lines.extend(age_note(plan));
        }
        lines.extend_from_slice(extra);
        return lines;
    };
    let digest = plan_digest(plan);
    let reached = plan.reached.iter();
    let reached = reached.map(|key| measured(key, &plan.before, plan));
    let mut lines = vec![
        format!(
            "retention cleanup: preview (nothing was written; mode {}, policy {}, plan {})",
            plan.mode,
            digest_shown(&plan.policy_digest),
            digest_shown(&digest)
        ),
        format!(
            "  thresholds reached: {}",
            reached.collect::<Vec<_>>().join(", ")
        ),
        format!(
            "  would clean {} of {} finished items with a review folder, oldest first, at most \
             {CAP} per run:",
            plan.items.len(),
            plan.candidates
        ),
    ];
    for (index, item) in plan.items.iter().enumerate() {
        let archived = match item.action {
            Action::ArchiveThenRemove => "",
            Action::RemoveOnly => " (already archived)",
        };
        lines.push(format!(
            "    {}. {}: {} MiB, {}{archived}",
            index + 1,
            item.work_item_id,
            mib(item.bytes.into()),
            item.action.as_str()
        ));
    }
    if !plan.kept.is_empty() {
        lines.push(format!(
            "  keep: the {} newest finished items stay (the policy's unattended keep_recent; the \
             engine keeps {}, so {} more here)",
            plan.keep_recent,
            plan.engine_keep,
            plan.keep_recent.saturating_sub(plan.engine_keep)
        ));
    }
    for (named, reason) in &plan.skipped {
        lines.push(format!("  skipped: {named}: {reason}"));
    }
    lines.extend(age_note(plan));
    let left = names(&at_limit(&plan.after, &plan.thresholds, &LOWERED), plan);
    let verdict = match outcome {
        Outcome::Settled => "below every limit".to_owned(),
        Outcome::Capped => {
            format!("{left} still reached; stopped at the cap of {CAP} per run; run it again")
        }
        Outcome::Exhausted => {
            let skipped: Vec<&str> = plan.skipped.iter().map(|(id, _)| id.as_str()).collect();
            let skipped = match skipped.is_empty() {
                true => String::new(),
                false => format!(" (skipped: {})", skipped.join(", ")),
            };
            format!(
                "{left} still reached; no further item is eligible{skipped}; running it again \
                 will not help"
            )
        }
    };
    let after = set().map(|key| plain(key, &plan.after, plan));
    let after = after.collect::<Vec<_>>().join(", ");
    lines.push(format!("  after this run: {after}: {verdict}"));
    lines.extend_from_slice(extra);
    lines.push(format!(
        "  next: {PROGRAM} retention-cleanup {} --confirm \"{}\"",
        shell_quoted(&path_text(target)),
        sentence(&digest)
    ));
    lines.push(format!("  {BY_HAND}"));
    lines
}

#[cfg(test)]
mod tests {
    use workflow_pyvalue::value::loads;

    use super::*;
    use crate::retention::validate;
    use crate::retention_prune::{self, Limits};

    /// A report of four finished items, oldest last: one with an archive, one with an archive that
    /// the engine does not show as this repository's, one with none, and one with only an archive.
    fn report(class: &str) -> Value {
        let item = |id: &str, folder: bool, present: bool, readable: bool| {
            format!(
                r#"{{"work_item_id":"{id}","last_transition":"2026-01-01T00:00:00Z",
                "review_folder":{{"present":{folder},"tracked_files":0,"bytes":10}},
                "archive":{{"present":{present},"readable":{readable}}}}}"#
            )
        };
        let archive = |id: &str, class: &str| {
            format!(
                r#"{{"name":"{id}.tar.zst","work_item_id":"{id}","bytes":3,"age_days":90,
                "modified":"2026-01-01T00:00:00Z","prunable":false,"item":"{class}"}}"#
            )
        };
        let finished = [
            item("only-archive", false, true, true),
            item("none", true, false, true),
            item("elsewhere", true, false, false),
            item("archived", true, true, true),
        ];
        let archives = [
            archive("only-archive", "finished"),
            archive("elsewhere", class),
            archive("older", class),
        ];
        let text = format!(
            r#"{{"complete":true,"read_errors":[],"repository":"owner/app","archive_dir":"/a/app",
            "ttl_days":30,"keep_recent":3,"finished":[{}],"kept_recent":[],"not_finished":[],
            "removing":[],"archives":[{}],"index_problem":"index.jsonl is not usable",
            "totals":{{"finished":4,"finished_folder_bytes":30,"archives":3,"prunable":0}}}}"#,
            finished.join(","),
            archives.join(",")
        );
        loads(&text).unwrap()
    }

    #[test]
    fn a_cleanup_passes_over_an_archive_that_is_not_shown_as_this_repositorys() {
        let mut state = PolicyState::new(State::Adopted);
        state.policy = Some(loads(r#"{"thresholds":{"finished_items":1}}"#).unwrap());
        for class in ["foreign", "unproven", "a-later-class"] {
            let report = report(class);
            validate(&report).unwrap();
            let plan = select(&state, &report);
            let planned = plan
                .items
                .iter()
                .map(|i| (i.work_item_id.as_str(), i.action));
            let expected = [
                ("archived", Action::RemoveOnly),
                ("none", Action::ArchiveThenRemove),
            ];
            assert_eq!(planned.collect::<Vec<_>>(), expected, "{class}");
            assert_eq!(plan.skipped, [("elsewhere".to_owned(), REASON_ARCHIVE)]);
            assert_eq!(plan.outcome, Some(Outcome::Exhausted));

            let limits = Limits {
                ttl_days: 30,
                cap: 5,
            };
            let plan = retention_prune::select(&report, limits, "").unwrap();
            let pruned = plan.entries.iter().map(|entry| entry.id.as_str());
            assert_eq!(pruned.collect::<Vec<_>>(), ["only-archive"], "{class}");
            assert_eq!(plan.skipped, []);
        }
    }
}
