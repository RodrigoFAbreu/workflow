//! Port of `workflow_manager/retention_run.py`: the confirmed retention cleanup.
//!
//! [`run`] takes a plan's items in order and starts the release's own script for each: archive,
//! verify (the dry run of `remove`, which writes nothing), remove. Nothing is archived or deleted
//! here. The first failure of any step ends the run, and the report says what is known and what
//! is not. The caller has run the preflight and checked the sentence.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::json::JsonError;
use workflow_core::pyfmt::os::py_realpath;
use workflow_core::pyfmt::{printable, py_repr_str, py_split_ws, splitlines};
use workflow_platform::process::{Interrupted, Interrupts};
use workflow_pyvalue::value::{loads_naming_files, LoadsError, Value};

use crate::retention::{launch_script, refusal_cause, LaunchError, PROGRAM};
use crate::retention_cleanup::{cleans, plan_digest, Action, Item, Plan};
use crate::retention_policy::{self as policy, digest_shown, PolicyState, State};

pub const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// Characters of the engine's text echoed on one line.
pub const MESSAGE_LIMIT: usize = 400;
/// The engine's own words when its undo of a failed archive could not remove all it made: after
/// them an archive may still exist.
pub const UNDO_WARNING: &str = "warning: the undo could not remove";
const ALREADY_ARCHIVED: &str = "already_archived";

/// One start of the script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    Archive,
    Verify,
    Remove,
}

/// Where a run is with an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The check of the policy, before any call.
    Policy,
    Call(Call),
}

impl Call {
    pub fn as_str(self) -> &'static str {
        match self {
            Call::Archive => "archive",
            Call::Verify => "verify",
            Call::Remove => "remove",
        }
    }
}

impl Step {
    pub fn as_str(self) -> &'static str {
        match self {
            Step::Policy => "policy",
            Step::Call(call) => call.as_str(),
        }
    }
}

/// The script's arguments: these three forms and no other.
pub fn argv_for(call: Call, item_id: &str, root: &OsStr) -> Vec<OsString> {
    let words: &[&str] = match call {
        Call::Archive => &["archive", item_id, "--apply", "--json", "--repo-root"],
        Call::Verify => &["remove", item_id, "--json", "--repo-root"],
        Call::Remove => &["remove", item_id, "--apply", "--json", "--repo-root"],
    };
    let words = words.iter().map(OsString::from);
    words.chain([root.to_owned()]).collect()
}

/// How a run stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stopped {
    pub step: Step,
    pub item_id: String,
    /// The code of the engine's refusal.
    pub engine_code: Option<String>,
    pub error: String,
}

/// How a run ended (`Result` in Python).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// 0: every item done. 1: stopped after the first call of an item was attempted, even if its
    /// script did not start. 2: stopped before that; nothing was written.
    pub exit_code: u8,
    pub done: usize,
    pub total: usize,
    pub started: bool,
    pub error: Option<String>,
    pub next_step: Option<String>,
    /// The calls in the order issued, with the item's id.
    pub calls: Vec<(Call, String)>,
    pub stop: Option<Stopped>,
    /// Why the observer failed.
    pub audit_error: Option<String>,
    /// A Ctrl-C stopped the run, and the report says so.
    pub interrupted: bool,
}

/// What became of a step, in the words of the audit file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Failed,
    Interrupted,
    NothingEligible,
    Started,
    Refused,
    Stopped,
}

impl Verdict {
    pub const ALL: [Verdict; 7] = [
        Verdict::Ok,
        Verdict::Failed,
        Verdict::Interrupted,
        Verdict::NothingEligible,
        Verdict::Started,
        Verdict::Refused,
        Verdict::Stopped,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Ok => "ok",
            Verdict::Failed => "failed",
            Verdict::Interrupted => "interrupted",
            Verdict::NothingEligible => "nothing-eligible",
            Verdict::Started => "started",
            Verdict::Refused => "refused",
            Verdict::Stopped => "stopped",
        }
    }
}

/// What an [`Observer`] is told after each step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event<'a> {
    pub step: Step,
    pub item_id: &'a str,
    /// `Stopped` is a changed policy.
    pub result: Verdict,
    pub engine_code: Option<&'a str>,
    pub text: Option<&'a str>,
}

/// Why an observer could not take an [`Event`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObserverError {
    pub cause: String,
    pub step: Option<String>,
}

/// When it fails after a step that succeeded, the run stops before the next call.
pub type Observer<'a> = dyn FnMut(&Event) -> Result<(), ObserverError> + 'a;

/// The defaults are the confirmed run's.
pub struct Settings<'a> {
    /// The policy must also go on authorising an unattended cleanup, which its digest does not
    /// cover.
    pub unattended: bool,
    pub observer: Option<&'a mut Observer<'a>>,
    /// Where the observer writes, for the report.
    pub audit_where: &'a str,
    /// The end of the last line of a complete run, instead of the word on prune.
    pub closing: Option<&'a str>,
    /// For one call.
    pub timeout: Duration,
}

impl Default for Settings<'_> {
    fn default() -> Self {
        Settings {
            unattended: false,
            observer: None,
            audit_where: "",
            closing: None,
            timeout: CALL_TIMEOUT,
        }
    }
}

/// Whether the policy is still the adopted one that the run started under. `extra` must also hold.
pub fn policy_holds(
    target: &Path,
    policy_digest: &str,
    unattended: bool,
    extra: Option<&dyn Fn(&PolicyState) -> bool>,
) -> bool {
    let state = policy::load(target);
    state.state == State::Adopted
        && state.digest.as_deref() == Some(policy_digest)
        && (!unattended || state.unattended.as_ref().is_some_and(cleans))
        && extra.is_none_or(|extra| extra(&state))
}

// ---------------------------------------------------------------------------
// One call
// ---------------------------------------------------------------------------

/// The refusal that the engine printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Engine {
    pub(crate) code: String,
    pub(crate) message: String,
    /// Empty when it named none.
    pub(crate) step: String,
}

/// Why an item was not finished.
enum Halt {
    Failed(Failed),
    Interrupted,
    /// The step had succeeded, but the observer failed.
    Unrecorded(Call, ObserverError),
}

/// A step that failed.
struct Failed {
    /// What the item's line says.
    line: String,
    engine: Option<Engine>,
    /// Whether it is known where the folder is.
    known: bool,
    /// Whether the script started.
    ran: bool,
    /// The engine said that its undo was not complete.
    unsettled: bool,
}

impl Failed {
    fn new(line: String, known: bool) -> Failed {
        Failed {
            line,
            engine: None,
            known,
            ran: true,
            unsettled: false,
        }
    }
}

impl From<Failed> for Halt {
    fn from(failed: Failed) -> Halt {
        Halt::Failed(failed)
    }
}

impl From<Interrupted> for Halt {
    fn from(_: Interrupted) -> Halt {
        Halt::Interrupted
    }
}

/// The engine's text on one printable line, cut to [`MESSAGE_LIMIT`].
pub(crate) fn clean(text: &str) -> String {
    let mut line = String::new();
    for c in py_split_ws(text).join(" ").chars() {
        if printable(c) {
            line.push(c);
        } else {
            line.push_str(py_repr_str(&c.to_string()).trim_matches('\''));
        }
    }
    if let Some((cut, _)) = line.char_indices().nth(MESSAGE_LIMIT) {
        line.truncate(cut);
        line.push_str("...");
    }
    line
}

pub(crate) fn engine_refusal(lines: &[&str]) -> Option<Engine> {
    let cause = lines.iter().find_map(|line| refusal_cause(line))?;
    let (code, message) = cause.split_once(": ")?;
    let step = lines
        .iter()
        .find_map(|line| line.strip_prefix("next step: "));
    Some(Engine {
        code: code.to_owned(),
        message: message.to_owned(),
        step: step.unwrap_or_default().to_owned(),
    })
}

/// Whether the script's document is the success of `call` for the item.
fn expected(call: Call, item_id: &str, document: &Value) -> bool {
    let text = |key: &str, wanted: &str| matches!(document.get(key), Some(Value::Str(found)) if found == wanted);
    // Python's `is True`: a 1 is not.
    let holds = |object: &str, key: &str| {
        let member = document.get(object).and_then(|object| object.get(key));
        matches!(member, Some(Value::Bool(true)))
    };
    text("work_item_id", item_id)
        && match call {
            Call::Archive => text("kind", "retention-archive") && holds("result", "archived"),
            Call::Verify => {
                text("kind", "retention-remove")
                    && text("mode", "dry-run")
                    && holds("verify", "matches")
            }
            Call::Remove => {
                text("kind", "retention-remove")
                    && text("mode", "apply")
                    && holds("result", "removed")
            }
        }
}

/// The script's JSON document, or what its output is instead.
///
/// It may name files that are not UTF-8. No name in it is ever used to find or delete anything:
/// the script does that itself, and gets the item's id from the plan. A name's escape stays in the
/// text, so that no text with one is equal to an id, which has no backslash.
pub(crate) fn document(stdout: &[u8]) -> Result<Value, &'static str> {
    const NOT_JSON: &str = "is not one JSON object";
    let text = std::str::from_utf8(stdout).map_err(|_| NOT_JSON)?;
    loads_naming_files(text).map_err(|error| match error {
        LoadsError::OutOfDomain(why) if why != JsonError::ReadNestingTooDeep.to_string() => {
            "holds text that is not valid"
        }
        _ => NOT_JSON,
    })
}

struct Runner<'a, 's> {
    target: &'a Path,
    root: PathBuf,
    script: &'a Path,
    settings: Settings<'s>,
    interrupts: &'a Interrupts,
    calls: Vec<(Call, String)>,
}

impl Runner<'_, '_> {
    fn call(&mut self, call: Call, item_id: &str) -> Result<(), Halt> {
        self.calls.push((call, item_id.to_owned()));
        let step = call.as_str();
        // A `remove` that did not say how it ended may have removed a part of the folder.
        let known = call != Call::Remove;
        let failed = |what: String| Failed::new(format!("stopped at {step}{what}"), known);
        let not_started = |why: &str| Failed {
            ran: false,
            known: true,
            ..failed(format!(
                ": the script could not be started ({})",
                clean(why)
            ))
        };
        let arguments = argv_for(call, item_id, self.root.as_os_str());
        let arguments: Vec<&OsStr> = arguments.iter().map(OsString::as_os_str).collect();
        let done = launch_script(
            &self.root,
            &arguments,
            self.settings.timeout,
            self.script,
            self.interrupts,
        );
        let done = done.map_err(|error| match error {
            LaunchError::Interrupted => Halt::Interrupted,
            LaunchError::Timeout => Halt::Failed(failed(format!(
                ": the script did not finish within {} seconds",
                self.settings.timeout.as_secs()
            ))),
            LaunchError::NoPython(found) => Halt::Failed(not_started(&found.cause)),
            LaunchError::NotStarted(why) => Halt::Failed(not_started(&why)),
            LaunchError::Lost(why) => Halt::Failed(failed(format!(
                ": the script's output could not be read ({})",
                clean(&why)
            ))),
        })?;
        if done.returncode != 0 {
            let stderr = String::from_utf8_lossy(&done.stderr);
            let lines = splitlines(&stderr, false);
            let engine = engine_refusal(&lines).filter(|_| done.returncode == 2);
            if let Some(engine) = engine {
                let what = format!(" ({}): {}", engine.code, clean(&engine.message));
                return Err(Halt::Failed(Failed {
                    engine: Some(engine),
                    known: true,
                    unsettled: lines.iter().any(|line| line.starts_with(UNDO_WARNING)),
                    ..failed(what)
                }));
            }
            let first = clean(lines.first().unwrap_or(&""));
            let first = if first.is_empty() {
                "no message"
            } else {
                &first
            };
            let code = done.returncode;
            let what = format!(": the script exited with status {code} ({first})");
            return Err(failed(what).into());
        }
        let document = document(&done.stdout)
            .map_err(|wrong| failed(format!(": the script's output {wrong}")))?;
        if !expected(call, item_id, &document) {
            let wanted = match call {
                Call::Verify => "verification",
                Call::Archive | Call::Remove => "success",
            };
            return Err(failed(format!(
                ": the script's output is not the expected {wanted} for {item_id}"
            ))
            .into());
        }
        Ok(())
    }

    /// One call, and its success told to the observer.
    fn step(&mut self, call: Call, item_id: &str) -> Result<(), Halt> {
        self.call(call, item_id)?;
        self.tell(&Event {
            step: Step::Call(call),
            item_id,
            result: Verdict::Ok,
            engine_code: None,
            text: None,
        })
        .map_err(|error| Halt::Unrecorded(call, error))
    }

    fn tell(&mut self, event: &Event) -> Result<(), ObserverError> {
        match &mut self.settings.observer {
            Some(observer) => observer(event),
            None => Ok(()),
        }
    }

    /// Every step of one item, and the words for them. `at` says how far it came.
    fn item(&mut self, plan: &Plan, item: &Item, at: &mut Step) -> Result<String, Halt> {
        let id = &item.work_item_id;
        let unattended = self.settings.unattended;
        let unchanged = policy_holds(self.target, &plan.policy_digest, unattended, None);
        self.interrupts.check()?;
        if !unchanged {
            let line = "stopped before any call for this item: the policy changed";
            return Err(Failed::new(line.to_owned(), true).into());
        }
        let first = match item.action {
            Action::ArchiveThenRemove => {
                *at = Step::Call(Call::Archive);
                self.step(Call::Archive, id)?;
                self.interrupts.check()?;
                format!("archived {} MiB, verified", item.bytes >> 20)
            }
            Action::RemoveOnly => "remove only, verified".to_owned(),
        };
        *at = Step::Call(Call::Verify);
        self.step(Call::Verify, id)?;
        self.interrupts.check()?;
        *at = Step::Call(Call::Remove);
        self.step(Call::Remove, id)?;
        // No check here: the item is done, and the next item's sees the Ctrl-C.
        Ok(format!("{first}, removed"))
    }
}

// ---------------------------------------------------------------------------
// The report
// ---------------------------------------------------------------------------

/// What is known about the archive after a stop at the archive step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Archive {
    /// The engine refused, or its script never started.
    None,
    /// The engine's undo was not complete.
    Unsettled,
    /// One exists that this run did not make.
    Foreign,
    Unknown,
}

impl Archive {
    fn after(halt: &Halt) -> Archive {
        let Halt::Failed(failed) = halt else {
            return Archive::Unknown;
        };
        match &failed.engine {
            Some(engine) if engine.code == ALREADY_ARCHIVED => Archive::Foreign,
            Some(_) if failed.unsettled => Archive::Unsettled,
            Some(_) => Archive::None,
            None if !failed.ran => Archive::None,
            None => Archive::Unknown,
        }
    }
}

/// The last line of a run that stopped at `call`.
fn closing(call: Call, known: bool, id: &str, archive: Archive) -> String {
    match call {
        Call::Archive => {
            let fact = match archive {
                Archive::Foreign => {
                    format!("this run did not create an archive for {id} (one already exists)")
                }
                Archive::Unsettled => format!(
                    "{id} may or may not be archived (the engine's undo could not remove \
                     everything it created; the next preview shows which)"
                ),
                Archive::None => format!("{id} was not archived"),
                Archive::Unknown => {
                    format!("{id} may or may not be archived (the next preview shows which)")
                }
            };
            format!(
                "{fact} and its folder is untouched (a `.{id}.partial` may remain in the archive \
                 store if the script was stopped)"
            )
        }
        Call::Verify => format!("{id}'s folder is untouched"),
        Call::Remove if known => {
            format!("{id} was archived and verified; where its folder is: see the engine's message")
        }
        Call::Remove => format!(
            "{id} was archived and verified, but its folder's state is unknown and may be partly \
             removed: finish it with the user-only `python3 -I scripts/workflow_retention.py \
             remove {id} --apply` in the repository"
        ),
    }
}

/// Run `plan` item by item. `emit` prints a line at once, so that a killed Manager leaves a
/// record; when it fails, the run ends there with its error. `script` is the release's copy that
/// the preflight cleared.
pub fn run(
    target: &Path,
    plan: &Plan,
    script: &Path,
    settings: Settings,
    emit: &mut dyn FnMut(&str) -> Result<(), WorkflowError>,
    interrupts: &Interrupts,
) -> Result<Report, WorkflowError> {
    let root = py_realpath(target)?;
    let total = plan.items.len();
    let mut result = Report {
        total,
        ..Report::default()
    };
    let mut runner = Runner {
        target,
        root,
        script,
        settings,
        interrupts,
        calls: Vec::new(),
    };
    emit(&format!(
        "retention cleanup: running plan {} (mode {}, policy {}), {total} items",
        digest_shown(&plan_digest(plan)),
        plan.mode,
        digest_shown(&plan.policy_digest)
    ))?;
    for (index, item) in plan.items.iter().enumerate() {
        let (number, id) = (index + 1, &item.work_item_id);
        let mut at = Step::Policy;
        let halt = match runner.item(plan, item, &mut at) {
            Ok(steps) => {
                emit(&format!("  {number}. {id}: {steps}"))?;
                result.done += 1;
                continue;
            }
            Err(halt) => halt,
        };
        result.calls = std::mem::take(&mut runner.calls);
        result.started = !result.calls.is_empty();
        result.exit_code = if result.started { 1 } else { 2 };
        let mut not_attempted = plan.items[number..]
            .iter()
            .zip(number + 1..)
            .map(|(rest, later)| format!("  {later}. {}: not attempted", rest.work_item_id));

        if let Halt::Unrecorded(call, error) = halt {
            let step = call.as_str();
            let cause = error.cause;
            let audit = runner.settings.audit_where;
            // The step itself had succeeded.
            result.done += usize::from(call == Call::Remove);
            emit(&format!(
                "  {number}. {id}: {step} succeeded, but its audit line could not be written"
            ))?;
            not_attempted.try_for_each(|line| emit(&line))?;
            emit(&format!(
                "retention cleanup: stopped after {} of {total} items; the {step} step for {id} \
                 had succeeded, but its audit line could not be written ({cause}); no further \
                 call was made; the audit file is {audit}; nothing was committed or needs \
                 committing",
                result.done
            ))?;
            let error_text = format!(
                "retention cleanup: {id}: the audit line for the {step} step could not be \
                 written: {cause}"
            );
            let place = if audit.is_empty() {
                "the audit file"
            } else {
                audit
            };
            let next = error.step.filter(|step| !step.is_empty());
            result.next_step = next.or_else(|| Some(format!("inspect {place} and run again")));
            result.error = Some(error_text.clone());
            result.audit_error = Some(cause);
            result.stop = Some(Stopped {
                step: at,
                item_id: id.clone(),
                engine_code: None,
                error: error_text,
            });
            return Ok(result);
        }

        let archive = Archive::after(&halt);
        let (line, known, engine) = match halt {
            Halt::Failed(failed) => (failed.line, failed.known, failed.engine),
            _ => {
                result.interrupted = true;
                let line = match at {
                    Step::Policy => "stopped before any call for this item: interrupted".to_owned(),
                    Step::Call(call) => format!("stopped at {}: interrupted", call.as_str()),
                };
                (line, at != Step::Call(Call::Remove), None)
            }
        };
        let engine_step = engine.as_ref().map(|engine| engine.step.as_str());
        let engine_step = engine_step.filter(|step| !step.is_empty()).map(clean);
        emit(&format!("  {number}. {id}: {line}"))?;
        if let Some(step) = &engine_step {
            emit(&format!("     next step (the engine's): {step}"))?;
        }
        not_attempted.try_for_each(|line| emit(&line))?;
        let fact = match at {
            Step::Policy => format!("{id} was not touched"),
            Step::Call(call) => closing(call, known, id, archive),
        };
        emit(&format!(
            "retention cleanup: stopped after {} of {total} items; {fact}; nothing was committed \
             or needs committing",
            result.done
        ))?;
        let changed = at == Step::Policy && !result.interrupted;
        let error = if changed {
            "retention cleanup: the policy changed during the run".to_owned()
        } else {
            format!("retention cleanup: {id}: {line}")
        };
        result.next_step = Some(match (at, engine_step) {
            (Step::Policy, _) if changed => format!(
                "check the policy with {PROGRAM} adopt-retention-policy and run the preview again"
            ),
            (Step::Policy, _) => {
                format!("run {PROGRAM} retention-cleanup again to see the current plan")
            }
            (_, Some(step)) => step,
            (_, None) => format!(
                "read the report above, fix what it names, then run {PROGRAM} retention-cleanup \
                 again to see the current plan"
            ),
        });
        let engine_code = engine.map(|engine| engine.code);
        let told = runner.tell(&Event {
            step: at,
            item_id: id,
            result: match (result.interrupted, changed) {
                (true, _) => Verdict::Interrupted,
                (_, true) => Verdict::Stopped,
                _ => Verdict::Failed,
            },
            engine_code: engine_code.as_deref(),
            text: Some(&error),
        });
        result.error = Some(error.clone());
        result.stop = Some(Stopped {
            step: at,
            item_id: id.clone(),
            engine_code,
            error,
        });
        if let Err(failed) = told {
            // The run is stopping already.
            let audit = runner.settings.audit_where;
            emit(&format!(
                "retention cleanup: the audit line for this stop could not be written ({}); the \
                 audit file is {audit}",
                failed.cause
            ))?;
            result.audit_error = Some(failed.cause);
        }
        return Ok(result);
    }
    let tail = runner.settings.closing.unwrap_or("; prune was not run");
    emit(&format!(
        "retention cleanup: done, {} of {total} items archived and removed; Git is unchanged (the \
         review folders were untracked){tail}",
        result.done
    ))?;
    result.calls = runner.calls;
    Ok(result)
}
