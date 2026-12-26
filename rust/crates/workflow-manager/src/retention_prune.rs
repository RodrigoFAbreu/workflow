//! Port of `workflow_manager/retention_prune.py`: the unattended prune.
//!
//! [`select`] names the archives that the policy has aged out, from a fresh report, and starts
//! nothing. [`run_phase`] has the engine's dry run agree with that selection and then deletes them
//! one by one. The first failure ends it.

use std::collections::{BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::py_realpath;
use workflow_core::pyfmt::splitlines;
use workflow_platform::process::Interrupts;
use workflow_pyvalue::value::{dumps_with, DumpOptions, Value};

use crate::pyops::{iterate, truthy, type_error};
use crate::retention::{
    self, launch_script, number_of, shown, string_of, FetchError, LaunchError, Outcome as Fetched,
    PROGRAM, STEP_INCOMPLETE,
};
use crate::retention_alert::{incomplete, plannable_id};
use crate::retention_policy::PolicyState;
use crate::retention_run::{
    clean, document, engine_refusal, policy_holds, ObserverError, Verdict, CALL_TIMEOUT,
};
use crate::retention_unattended::prunes;

const FINISHED: &str = "finished";
const KIND: &str = "retention-prune";

// Why an old archive of a finished item is left alone.
pub const FOLDER_PRESENT: &str = "review-folder-present";
pub const REMOVAL_INTERRUPTED: &str = "removal-interrupted";
pub const UNACCEPTABLE_ID: &str = "unacceptable-id";
pub const AGE_NOT_KNOWN: &str = "age-not-known";

/// What the adopted `unattended` object allows a prune.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub ttl_days: u64,
    /// Archives one run deletes, at most.
    pub cap: u64,
}

impl Limits {
    pub fn of(unattended: &Value) -> Limits {
        Limits {
            ttl_days: number_of(unattended, "ttl_days"),
            cap: number_of(unattended, "prune_max_per_run"),
        }
    }
}

/// An id that [`select`] took. Nothing else makes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedId(String);

impl PlannedId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: PlannedId,
    /// Decimal digits: the report may give any number.
    pub age_days: String,
    pub modified: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrunePlan {
    pub repository: String,
    pub policy_digest: String,
    pub limits: Limits,
    /// The oldest first, at most the cap.
    pub entries: Vec<Entry>,
    /// Each id as shown, with the reason.
    pub skipped: Vec<(String, &'static str)>,
    /// Archives beyond the cap.
    pub capped: usize,
}

impl PrunePlan {
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| entry.id.as_str())
    }
}

/// `age > ttl` for canonical decimal digits.
fn older(age: &str, ttl: u64) -> bool {
    !age.starts_with('-') && age.parse::<u64>().map_or(true, |age| age > ttl)
}

/// `value or ()`, as the items a loop gets.
fn listed(report: &Value, key: &str) -> Result<Vec<Value>, WorkflowError> {
    match report.get(key).filter(|value| truthy(value)) {
        Some(value) => iterate(value),
        None => Ok(Vec::new()),
    }
}

/// `item_id in (removing or ())`
fn is_removing(removing: Option<&Value>, item_id: &str) -> Result<bool, WorkflowError> {
    match removing.filter(|value| truthy(value)) {
        None => Ok(false),
        Some(Value::Str(text)) => Ok(text.contains(item_id)),
        Some(Value::List(items)) => Ok(items.contains(&Value::Str(item_id.to_owned()))),
        Some(found @ Value::Dict(_)) => Ok(found.get(item_id).is_some()),
        Some(other) => Err(type_error(format!(
            "argument of type '{}' is not a container or iterable",
            other.type_name()
        ))),
    }
}

/// Whether the item's review folder may still exist. Without an entry that says otherwise, it
/// does.
fn folder_present(report: &Value, item_id: &str) -> Result<bool, WorkflowError> {
    let wanted = Value::Str(item_id.to_owned());
    let mut found = false;
    for entry in listed(report, "finished")? {
        if entry.get("work_item_id") != Some(&wanted) {
            continue;
        }
        found = true;
        let present = entry.get("review_folder").and_then(|f| f.get("present"));
        if !matches!(present, Some(Value::Bool(false))) {
            return Ok(true);
        }
    }
    Ok(!found)
}

/// The archives to delete: of class `finished`, older than the ttl by `age_days` (the report's
/// own `prunable` was computed with another ttl), with the review folder gone, no removal
/// interrupted and an id that the engine accepts.
pub fn select(
    report: &Value,
    limits: Limits,
    policy_digest: &str,
) -> Result<PrunePlan, WorkflowError> {
    let removing = report.get("removing");
    let (mut chosen, mut skipped, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
    for archive in listed(report, "archives")? {
        if archive.get("item") != Some(&Value::Str(FINISHED.to_owned())) {
            continue;
        }
        let age_days = match archive.get("age_days") {
            Some(Value::Int(digits)) if older(digits, limits.ttl_days) => digits.clone(),
            _ => continue,
        };
        let Some(Value::Str(id)) = archive.get("work_item_id") else {
            skipped.push(("?".to_owned(), UNACCEPTABLE_ID));
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let modified = match archive.get("modified") {
            Some(Value::Str(modified)) => Some(modified.clone()),
            _ => None,
        };
        let reason = match modified {
            _ if !plannable_id(id) => UNACCEPTABLE_ID,
            None => AGE_NOT_KNOWN,
            Some(_) if is_removing(removing, id)? => REMOVAL_INTERRUPTED,
            Some(_) if folder_present(report, id)? => FOLDER_PRESENT,
            Some(modified) => {
                chosen.push(Entry {
                    id: PlannedId(id.clone()),
                    age_days,
                    modified,
                });
                continue;
            }
        };
        skipped.push((id.clone(), reason));
    }
    chosen.sort_by(|a, b| (&a.modified, &a.id.0).cmp(&(&b.modified, &b.id.0)));
    let cap = usize::try_from(limits.cap).unwrap_or(usize::MAX);
    let capped = chosen.len().saturating_sub(cap);
    chosen.truncate(cap);
    Ok(PrunePlan {
        repository: string_of(report, "repository").to_owned(),
        policy_digest: policy_digest.to_owned(),
        limits,
        entries: chosen,
        skipped,
        capped,
    })
}

/// The sha256 of the repository, the policy's digest, the ttl and the ids in order.
pub fn prune_digest(plan: &PrunePlan) -> String {
    let text = |text: &str| Value::Str(text.to_owned());
    let body = Value::Dict(vec![
        ("repository".to_owned(), text(&plan.repository)),
        ("policy".to_owned(), text(&plan.policy_digest)),
        (
            "ttl_days".to_owned(),
            Value::Int(plan.limits.ttl_days.to_string()),
        ),
        (
            "ids".to_owned(),
            Value::List(plan.ids().map(text).collect()),
        ),
    ]);
    let data = dumps_with(&body, &DumpOptions::COMPACT_SORTED).expect("only a number can fail");
    sha256_hex(data.as_bytes())
}

// ---------------------------------------------------------------------------
// The two calls
// ---------------------------------------------------------------------------

/// The two ways the script's `prune` is called. An apply has one id by its type.
#[derive(Clone, Copy, Debug)]
pub enum Form<'a> {
    /// Every planned id: there is at least one.
    DryRun(&'a Entry, &'a [Entry]),
    Apply(&'a PlannedId),
}

impl<'a> Form<'a> {
    /// `None` for a plan without an entry: `prune` without an id would mean every archive.
    pub fn dry_run(plan: &'a PrunePlan) -> Option<Form<'a>> {
        let (first, rest) = plan.entries.split_first()?;
        Some(Form::DryRun(first, rest))
    }

    pub fn ids(self) -> Vec<&'a str> {
        match self {
            Form::DryRun(first, rest) => {
                let all = std::iter::once(first).chain(rest);
                all.map(|entry| entry.id.as_str()).collect()
            }
            Form::Apply(id) => vec![id.as_str()],
        }
    }

    /// The call, for a person.
    fn what(self) -> String {
        match self {
            Form::DryRun(..) => "dry run".to_owned(),
            Form::Apply(id) => format!("apply for {}", id.as_str()),
        }
    }

    /// The word for this form in the calls of a [`PruneResult`].
    pub fn as_str(self) -> &'static str {
        match self {
            Form::DryRun(..) => "prune",
            Form::Apply(_) => "apply",
        }
    }
}

/// The script's arguments. They always carry the ttl and never name an archive store.
pub fn argv_for(form: Form, ttl_days: u64, root: &OsStr) -> Vec<OsString> {
    let mut words = vec![OsString::from("prune")];
    words.extend(form.ids().into_iter().map(OsString::from));
    if matches!(form, Form::Apply(_)) {
        words.push("--apply".into());
    }
    words.extend(["--json", "--ttl-days"].map(OsString::from));
    words.push(ttl_days.to_string().into());
    words.push("--repo-root".into());
    words.push(root.to_owned());
    words
}

/// What the engine's document says that was not asked for. A dry run must list exactly the
/// planned ids, in any order, and an apply must have removed exactly its id.
pub fn difference(document: &Value, form: Form, ttl_days: u64) -> Option<String> {
    if !matches!(document, Value::Dict(_)) {
        return Some("the engine's output is not one JSON object".to_owned());
    }
    let member = |key: &str| document.get(key).unwrap_or(&Value::None);
    let is = |value: &Value, wanted: &str| matches!(value, Value::Str(text) if text == wanted);
    if !is(member("kind"), KIND) {
        let kind = shown(member("kind"));
        return Some(format!("the engine's output has kind {kind}, not {KIND}"));
    }
    let mode = match form {
        Form::DryRun(..) => "dry-run",
        Form::Apply(_) => "apply",
    };
    if !is(member("mode"), mode) {
        let found = shown(member("mode"));
        return Some(format!("the engine's output has mode {found}, not {mode}"));
    }
    let ttl = member("ttl_days");
    if !matches!(ttl, Value::Int(digits) if *digits == ttl_days.to_string()) {
        let ttl = shown(ttl);
        return Some(format!("the engine's ttl_days is {ttl}, not {ttl_days}"));
    }
    let removed = member("result").get("removed").unwrap_or(&Value::None);
    match form {
        Form::Apply(id) => {
            let id = id.as_str();
            let same = *removed == Value::List(vec![Value::Str(id.to_owned())]);
            (!same).then(|| {
                let removed = shown(removed);
                format!("the engine removed {removed}, not exactly [{id}]")
            })
        }
        Form::DryRun(..) => {
            if *removed != Value::List(Vec::new()) {
                let removed = shown(removed);
                return Some(format!(
                    "the engine's dry run reports removed {removed}, not []"
                ));
            }
            match member("archives") {
                Value::List(archives) => not_as_planned(archives, form),
                _ => Some("the engine's dry run lists no archives".to_owned()),
            }
        }
    }
}

/// What differs between the archives of a dry run and the planned ids.
fn not_as_planned(archives: &[Value], form: Form) -> Option<String> {
    let mut listed = BTreeSet::new();
    let mut twice = false;
    for entry in archives {
        let Some(Value::Str(id)) = entry.get("work_item_id") else {
            return Some("the engine's dry run lists an entry without a work item id".to_owned());
        };
        let class = entry.get("item").unwrap_or(&Value::None);
        if !matches!(class, Value::Str(class) if class == FINISHED) {
            return Some(format!(
                "the engine's dry run lists {id} as {}, not {FINISHED}",
                shown(class)
            ));
        }
        twice |= !listed.insert(id.as_str());
    }
    if twice {
        return Some("the engine's dry run lists an id twice".to_owned());
    }
    let planned: BTreeSet<&str> = form.ids().into_iter().collect();
    if listed == planned {
        return None;
    }
    let named = |a: &BTreeSet<&str>, b: &BTreeSet<&str>, words: &str| {
        let ids: Vec<&str> = a.difference(b).copied().collect();
        (!ids.is_empty()).then(|| format!("{words} {}", ids.join(", ")))
    };
    let parts: Vec<String> = [
        named(&planned, &listed, "it did not list"),
        named(&listed, &planned, "it also listed"),
    ]
    .into_iter()
    .flatten()
    .collect();
    Some(format!(
        "the engine's dry run differs from the plan: {}",
        parts.join("; ")
    ))
}

// ---------------------------------------------------------------------------
// The phase
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    NothingToPrune,
    Done,
    Stopped,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::NothingToPrune => "nothing-to-prune",
            Outcome::Done => "done",
            Outcome::Stopped => "stopped",
        }
    }
}

/// Where the phase is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The check of the policy, before every call.
    Policy,
    Prune,
}

impl Step {
    pub fn as_str(self) -> &'static str {
        match self {
            Step::Policy => "policy",
            Step::Prune => "prune",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// The archive is deleted.
    Done,
    Stopped,
    NotAttempted,
}

impl Progress {
    pub fn as_str(self) -> &'static str {
        match self {
            Progress::Done => "done",
            Progress::Stopped => "stopped",
            Progress::NotAttempted => "not-attempted",
        }
    }
}

/// How far the phase came with a planned archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Archive {
    pub id: PlannedId,
    pub result: Progress,
    pub engine_code: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stopped {
    pub step: Step,
    pub item_id: Option<String>,
    pub engine_code: Option<String>,
    pub error: String,
    pub next_step: String,
}

/// How the phase ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PruneResult {
    pub outcome: Outcome,
    pub plan: Option<PrunePlan>,
    /// Of a plan with an entry.
    pub digest: Option<String>,
    pub results: Vec<Archive>,
    pub stop: Option<Stopped>,
    /// Whether an apply was issued, even if its script did not start.
    pub apply_attempted: bool,
    /// Why the observer failed.
    pub audit_error: Option<String>,
    /// Each call's form and ids, in the order issued.
    pub calls: Vec<(&'static str, Vec<String>)>,
}

impl PruneResult {
    pub fn done(&self) -> usize {
        let done = |archive: &&Archive| archive.result == Progress::Done;
        self.results.iter().filter(done).count()
    }
}

/// What an [`Observer`] is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event<'a> {
    pub step: Step,
    pub item_id: Option<&'a str>,
    pub result: Verdict,
    pub engine_code: Option<&'a str>,
    pub text: Option<&'a str>,
    pub plan_digest: Option<&'a str>,
}

/// When it fails at the start or after an apply, no further call is made.
pub type Observer<'a> = dyn FnMut(&Event) -> Result<(), ObserverError> + 'a;

pub struct Settings<'a> {
    pub observer: Option<&'a mut Observer<'a>>,
    /// Where the observer writes, for the report.
    pub audit_where: &'a str,
    /// For one call.
    pub timeout: Duration,
}

impl Default for Settings<'_> {
    fn default() -> Self {
        Settings {
            observer: None,
            audit_where: "",
            timeout: CALL_TIMEOUT,
        }
    }
}

const INTERRUPTED: &str = "interrupted";

fn prune_still_allowed(state: &PolicyState) -> bool {
    state.unattended.as_ref().is_some_and(prunes)
}

/// Why a call did not do what was asked.
enum Halt {
    Failed {
        text: String,
        engine_code: Option<String>,
        next_step: Option<String>,
    },
    Interrupted,
}

impl From<String> for Halt {
    fn from(text: String) -> Halt {
        Halt::Failed {
            text,
            engine_code: None,
            next_step: None,
        }
    }
}

struct Phase<'a, 's> {
    target: &'a Path,
    root: PathBuf,
    policy_digest: &'a str,
    script: &'a Path,
    settings: Settings<'s>,
    emit: &'a mut dyn FnMut(&str) -> Result<(), WorkflowError>,
    interrupts: &'a Interrupts,
    result: PruneResult,
}

/// Prune what the adopted policy with this digest has aged out. `script` is the release's copy
/// that the preflight cleared. A failure of the engine, the policy or the audit file is the
/// result's `stop`; an error is one of `emit`, or of a report that no check foresaw, and nothing
/// is called after it.
pub fn run_phase(
    target: &Path,
    limits: Limits,
    policy_digest: &str,
    script: &Path,
    settings: Settings,
    emit: &mut dyn FnMut(&str) -> Result<(), WorkflowError>,
    interrupts: &Interrupts,
) -> Result<PruneResult, WorkflowError> {
    let mut phase = Phase {
        target,
        root: py_realpath(target)?,
        policy_digest,
        script,
        settings,
        emit,
        interrupts,
        result: PruneResult {
            outcome: Outcome::NothingToPrune,
            plan: None,
            digest: None,
            results: Vec::new(),
            stop: None,
            apply_attempted: false,
            audit_error: None,
            calls: Vec::new(),
        },
    };
    phase.run(limits)?;
    Ok(phase.result)
}

type Emitted = Result<(), WorkflowError>;

impl Phase<'_, '_> {
    fn run(&mut self, limits: Limits) -> Emitted {
        if self.policy_stops(None)? {
            return Ok(());
        }
        let fetched = retention::fetch(
            self.target,
            self.script,
            retention::TIMEOUT,
            self.interrupts,
        );
        let report = match fetched {
            Ok(Fetched::Report(report)) => report,
            Ok(Fetched::Refusal(found)) => {
                self.note(Step::Prune, None, Verdict::Refused, None, &found.cause)?;
                let text = format!("the fresh report is not available ({})", found.cause);
                return self.stop(Step::Prune, None, &text, None, Some(found.step));
            }
            Err(FetchError::Interrupted) => return self.interrupted(Step::Prune, None),
            Err(FetchError::Python(error)) => return Err(error),
        };
        if incomplete(&report) {
            let text = "the fresh report is incomplete";
            self.note(Step::Prune, None, Verdict::Refused, None, text)?;
            let next = Some(STEP_INCOMPLETE.to_owned());
            return self.stop(Step::Prune, None, text, None, next);
        }
        let plan = select(&report, limits, self.policy_digest)?;
        self.result.plan = Some(plan.clone());
        let Some(dry_run) = Form::dry_run(&plan) else {
            return Ok(());
        };
        self.result.digest = Some(prune_digest(&plan));
        let waiting = |entry: &Entry| Archive {
            id: entry.id.clone(),
            result: Progress::NotAttempted,
            engine_code: None,
            error: None,
        };
        self.result.results = plan.entries.iter().map(waiting).collect();
        if let Err(failed) = self.tell(Step::Prune, None, Verdict::Started, None, None) {
            let next = self.after_audit_failure(&failed);
            let text = format!(
                "the audit file cannot be written ({}); no prune call was made",
                failed.cause
            );
            self.result.audit_error = Some(failed.cause);
            return self.stop(Step::Prune, None, &text, None, Some(next));
        }

        if self.policy_stops(None)? {
            return Ok(());
        }
        match self.call(dry_run, limits.ttl_days) {
            Ok(()) => {}
            Err(Halt::Interrupted) => return self.interrupted(Step::Prune, None),
            Err(Halt::Failed {
                text,
                engine_code: code,
                next_step,
            }) => {
                self.note(Step::Prune, None, Verdict::Refused, code.as_deref(), &text)?;
                return self.stop(Step::Prune, None, &text, code, next_step);
            }
        }
        for (index, entry) in plan.entries.iter().enumerate() {
            if self.apply(index, &entry.id, limits.ttl_days)? == Applied::Stopped {
                return Ok(());
            }
        }
        self.result.outcome = Outcome::Done;
        Ok(())
    }

    /// One archive: the policy, the apply and its audit line.
    fn apply(
        &mut self,
        index: usize,
        planned: &PlannedId,
        ttl_days: u64,
    ) -> Result<Applied, WorkflowError> {
        let id = planned.as_str();
        if self.policy_stops(Some(id))? {
            return Ok(Applied::Stopped);
        }
        self.result.apply_attempted = true;
        match self.call(Form::Apply(planned), ttl_days) {
            Ok(()) => {}
            Err(Halt::Interrupted) => {
                self.interrupted(Step::Prune, Some(id))?;
                return Ok(Applied::Stopped);
            }
            Err(Halt::Failed {
                text,
                engine_code: code,
                next_step,
            }) => {
                let verdict = Verdict::Failed;
                self.note(Step::Prune, Some(id), verdict, code.as_deref(), &text)?;
                let text = format!("{id}: {text}");
                self.stop(Step::Prune, Some(id), &text, code, next_step)?;
                return Ok(Applied::Stopped);
            }
        }
        self.result.results[index].result = Progress::Done;
        // No check for a Ctrl-C before the line: the archive is gone.
        if let Err(failed) = self.tell(Step::Prune, Some(id), Verdict::Ok, None, None) {
            let next = self.after_audit_failure(&failed);
            (self.emit)(&format!(
                "  {id}: pruned, but its audit line could not be written"
            ))?;
            let text = format!(
                "the audit line for {id} could not be written ({}); the apply had succeeded; no \
                 further call was made; the audit file is {}",
                failed.cause, self.settings.audit_where
            );
            self.result.audit_error = Some(failed.cause);
            self.stop(Step::Prune, Some(id), &text, None, Some(next))?;
            return Ok(Applied::Stopped);
        }
        (self.emit)(&format!("  {id}: pruned"))?;
        Ok(Applied::Done)
    }

    /// Whether the phase ends here because of the policy, or of a Ctrl-C seen after reading it.
    fn policy_stops(&mut self, item_id: Option<&str>) -> Result<bool, WorkflowError> {
        let digest = self.policy_digest;
        let unchanged = policy_holds(self.target, digest, true, Some(&prune_still_allowed));
        if self.interrupts.check().is_err() {
            self.interrupted(Step::Policy, item_id)?;
            return Ok(true);
        }
        if unchanged {
            return Ok(false);
        }
        let text = "retention prune: the policy changed during the run";
        self.note(Step::Policy, item_id, Verdict::Stopped, None, text)?;
        let next = format!(
            "check the policy with {PROGRAM} adopt-retention-policy and run the preview again"
        );
        let text = "the policy changed during the run (or no longer allows prune); nothing \
                    further was called";
        self.stop(Step::Policy, item_id, text, None, Some(next))?;
        Ok(true)
    }

    fn interrupted(&mut self, step: Step, item_id: Option<&str>) -> Emitted {
        self.note(step, item_id, Verdict::Interrupted, None, INTERRUPTED)?;
        let text = match (step, item_id) {
            (Step::Prune, Some(id)) => format!("{id}: {INTERRUPTED}"),
            _ => INTERRUPTED.to_owned(),
        };
        self.stop(step, item_id, &text, None, None)
    }

    fn tell(
        &mut self,
        step: Step,
        item_id: Option<&str>,
        result: Verdict,
        engine_code: Option<&str>,
        text: Option<&str>,
    ) -> Result<(), ObserverError> {
        let Some(observer) = &mut self.settings.observer else {
            return Ok(());
        };
        observer(&Event {
            step,
            item_id,
            result,
            engine_code,
            text,
            plan_digest: self.result.digest.as_deref(),
        })
    }

    /// The audit line of a stop. The phase is ending already, so a failure is only said.
    fn note(
        &mut self,
        step: Step,
        item_id: Option<&str>,
        result: Verdict,
        engine_code: Option<&str>,
        text: &str,
    ) -> Emitted {
        let Err(failed) = self.tell(step, item_id, result, engine_code, Some(text)) else {
            return Ok(());
        };
        let line = format!(
            "retention prune: the audit line for this stop could not be written ({}); the audit \
             file is {}",
            failed.cause, self.settings.audit_where
        );
        self.result.audit_error = Some(failed.cause);
        (self.emit)(&line)
    }

    fn after_audit_failure(&self, failed: &ObserverError) -> String {
        let step = failed.step.clone().filter(|step| !step.is_empty());
        step.unwrap_or_else(|| {
            let place = match self.settings.audit_where {
                "" => "the audit file",
                place => place,
            };
            format!("inspect {place} and run again")
        })
    }

    fn stop(
        &mut self,
        step: Step,
        item_id: Option<&str>,
        text: &str,
        engine_code: Option<String>,
        next_step: Option<String>,
    ) -> Emitted {
        let error = format!("retention prune: {text}");
        let next_step = next_step.filter(|step| !step.is_empty());
        let result = &mut self.result;
        result.outcome = Outcome::Stopped;
        for archive in &mut result.results {
            if archive.result == Progress::NotAttempted && Some(archive.id.as_str()) == item_id {
                archive.result = Progress::Stopped;
                archive.engine_code = engine_code.clone();
                archive.error = Some(error.clone());
            }
        }
        result.stop = Some(Stopped {
            step,
            item_id: item_id.map(str::to_owned),
            engine_code,
            error,
            next_step: next_step.unwrap_or_else(|| {
                format!(
                    "read the report above, fix what it names, then run {PROGRAM} \
                     retention-cleanup --unattended again"
                )
            }),
        });
        (self.emit)(&format!(
            "retention prune: stopped after {} of {} archives; {text}",
            self.result.done(),
            self.result.results.len()
        ))
    }

    /// One start of the script, and the check of what it printed.
    fn call(&mut self, form: Form, ttl_days: u64) -> Result<(), Halt> {
        let ids = form.ids().into_iter().map(str::to_owned).collect();
        self.result.calls.push((form.as_str(), ids));
        let what = form.what();
        let arguments = argv_for(form, ttl_days, self.root.as_os_str());
        let arguments: Vec<&OsStr> = arguments.iter().map(OsString::as_os_str).collect();
        let timeout = self.settings.timeout;
        let done = launch_script(
            &self.root,
            &arguments,
            timeout,
            self.script,
            self.interrupts,
        );
        let not_started =
            |why: &str| Halt::from(format!("the {what} could not be started ({})", clean(why)));
        let done = done.map_err(|error| match error {
            LaunchError::Interrupted => Halt::Interrupted,
            LaunchError::Timeout => Halt::from(format!(
                "the {what} did not finish within {} seconds",
                timeout.as_secs()
            )),
            LaunchError::NoPython(found) => not_started(&found.cause),
            LaunchError::NotStarted(why) => not_started(&why),
            LaunchError::Lost(why) => Halt::from(format!(
                "the {what}'s output could not be read ({})",
                clean(&why)
            )),
        })?;
        if done.returncode != 0 {
            let stderr = String::from_utf8_lossy(&done.stderr);
            let lines = splitlines(&stderr, false);
            if let Some(engine) = engine_refusal(&lines).filter(|_| done.returncode == 2) {
                let message = clean(&engine.message);
                return Err(Halt::Failed {
                    text: format!("the engine refused the {what} ({}): {message}", engine.code),
                    engine_code: Some(engine.code),
                    next_step: Some(clean(&engine.step)),
                });
            }
            let first = clean(lines.first().unwrap_or(&""));
            let first = if first.is_empty() {
                "no message"
            } else {
                &first
            };
            let code = done.returncode;
            return Err(format!("the {what} exited with status {code} ({first})").into());
        }
        let document = document(&done.stdout)
            .map_err(|wrong| Halt::from(format!("the {what}'s output {wrong}")))?;
        difference(&document, form, ttl_days).map_or(Ok(()), |text| Err(text.into()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Applied {
    Done,
    Stopped,
}
