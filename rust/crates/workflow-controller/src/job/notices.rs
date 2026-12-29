//! Sending the events of [`super::derive_job_event`] and its like, and sending them again after a
//! crash.
//!
//! The one who changes a record calls the matching function here after the write. Each one only
//! puts events into the queue of the installed notifier; without a notifier it does nothing.
//!
//! None of them returns an error, because a notification never decides how a step ends. When a
//! damaged record stops one, the user is not told.
//!
//! None of them looks at a pending Ctrl-C either: it stays for the caller's next look. So a merge
//! that a step observed is told even when the step is interrupted. Only [`notify_run_finished`]
//! waits, and a Ctrl-C ends that wait.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use workflow_core::pyfmt::datetime::{fromisoformat, Parsed};
use workflow_core::pyfmt::os::{
    py_is_dir, py_is_symlink, py_join, py_realpath, scandir_names, str_units,
};
use workflow_platform::process::Interrupts;

use super::events::{log_lines, log_text, of_branch, record_command, shown};
use super::{
    binding_events, derive_branch_gate_event, derive_job_event, derive_pr_merged,
    derive_release_published, pending_seconds, BranchGateFacts, DerivedEvent, OtherRefusal,
    RunRecord,
};
use super::{dict, get, python_error, string, JobError, Result};
use super::{STATUS_FINISHED, TERMINAL_STATUSES};
use crate::decision::in_set;
use crate::errors::ControllerError;
use crate::evidence;
use crate::gitrepo::common_dir;
use crate::milestone_branch::{self, Gate, CLOSE_OUT_STATES};
use crate::notify::{self, Notifier, Occurrence, NOTIFICATIONS_LOG};
use crate::runtime::plain_name;
use crate::target_state;
use crate::value::{dumps_with, DumpOptions, Value};

/// How many seconds after its last write a record is still recovered.
pub const RECOVERY_WINDOW_SECONDS: i64 = 1800;
/// How many records and how many runs a recovery looks at, the newest first.
pub const RECOVERY_RECORD_LIMIT: usize = 50;
/// A larger outcome log is not read.
const LOG_LIMIT: u64 = 1 << 22;
/// The run's normal end by `--max-steps`, which nobody is told about.
const EXIT_MAX_STEPS: i32 = 16;
const MESSAGE_LIMIT: usize = 1000;

/// What `run_finished` says about an exit code.
const RUN_EXIT_MEANING: [(i32, &str); 9] = [
    (0, "completed, nothing pending"),
    (10, "stopped at a gate"),
    (15, "next action not automated"),
    (17, "stopped for the usage budget"),
    (20, "refused (fail closed)"),
    (30, "a worker failed its expected outcome"),
    (35, "a worker stopped without completing"),
    (45, "the worktree is held"),
    (50, "a generation handoff is pending"),
];

/// Puts the events into the queue, except one whose stop the user already knows by its older type.
fn send(
    notifier: &Notifier,
    events: &[DerivedEvent],
    repository: &str,
    run_id: Option<&str>,
    recovered: bool,
) -> Result<()> {
    for event in events {
        let root = notifier.runtime_root();
        if superseded_handled(event, repository, root, false, &mut Logs::default())? {
            continue;
        }
        let link = match &event.link {
            Value::Str(link) => Some(link.as_str()),
            link if link.truthy() => continue, // Python cannot build such an event.
            _ => None,
        };
        let (item, metadata) = match &event.work_item {
            Value::Str(item) => (Some(item.clone()), Vec::new()),
            other if other.truthy() => {
                let raw = ("work_item".to_owned(), other.clone());
                (Some(shown(other)?), vec![raw])
            }
            _ => (None, Vec::new()),
        };
        let what = Occurrence {
            repository,
            ident: &event.ident,
            title: &event.title,
            work_item: item.as_deref(),
            message: Some(&event.message),
            link,
            occurred_at: None,
            metadata: &metadata,
        };
        notify::send(event.event_type, &what, run_id, recovered);
    }
    Ok(())
}

type Lines = Option<Vec<Value>>;

/// The outcome logs that one recovery has read, each once.
#[derive(Default)]
struct Logs {
    /// By the `run_id` of a record.
    named: BTreeMap<String, Lines>,
    /// By the name of a folder in `runs`, when the log is really in it.
    contained: BTreeMap<OsString, Lines>,
}

/// The dicts of `runs/<run_id>/notifications.jsonl`; `None` without a log that can be read,
/// and for an id that is a path.
fn outcome_lines(runtime_root: &Path, run_id: &OsStr) -> Result<Lines> {
    if !plain_name(run_id) {
        return Ok(None);
    }
    let folder = py_join(&py_join(runtime_root, Path::new("runs")), Path::new(run_id));
    let path = folder.join(NOTIFICATIONS_LOG);
    match fs::metadata(&path) {
        Ok(found) if found.len() <= LOG_LIMIT => {}
        _ => return Ok(None),
    }
    Ok(log_text(&path)?.map(|text| log_lines(&text).collect()))
}

/// Whether an outcome line says that the event with `key` needs no further attempt: its status is
/// one of `accepted`, or the server knew the key. A `duplicate` within one process says nothing
/// about the first copy.
fn handled(line: &Value, key: &str, accepted: &[&str]) -> Result<bool> {
    let is = |name, text: &str| matches!(line.get(name), Some(Value::Str(found)) if found == text);
    if !is("idempotency_key", key) {
        return Ok(false);
    }
    Ok(in_set(get(line, "status")?, accepted)?
        || (is("status", notify::DUPLICATE) && is("source", "server")))
}

/// Whether the attempts for a key are over: it was delivered, or it failed for good.
const HANDLED_OUTCOMES: &[&str] = &[
    notify::SENT,
    notify::CONFLICT,
    notify::REJECTED,
    notify::FAILED,
];
/// Whether the server has the key.
const DELIVERED_OUTCOMES: &[&str] = &[notify::SENT, notify::CONFLICT];

/// Whether the same stop was already told under the type that `event` supersedes, by the logs of the
/// newest [`RECOVERY_RECORD_LIMIT`] runs. With `spent`, an attempt that failed counts too. A log
/// that is a link, too large or not to be read is passed over: telling twice is better than never.
fn superseded_handled(
    event: &DerivedEvent,
    repository: &str,
    runtime_root: &Path,
    spent: bool,
    logs: &mut Logs,
) -> Result<bool> {
    let Some(old_type) = event.supersedes else {
        return Ok(false);
    };
    let key = notify::idempotency_key(old_type, repository, &event.ident);
    let accepted = if spent {
        HANDLED_OUTCOMES
    } else {
        DELIVERED_OUTCOMES
    };
    let runs = py_join(runtime_root, Path::new("runs"));
    let (Ok(resolved), Ok(mut names)) = (fs::canonicalize(&runs), scandir_names(&runs)) else {
        return Ok(false);
    };
    names.retain(|name| {
        let folder = runs.join(name);
        py_is_dir(&folder) && !py_is_symlink(&folder)
    });
    names.sort_by_cached_key(|name| std::cmp::Reverse(str_units(name.as_bytes())));
    names.truncate(RECOVERY_RECORD_LIMIT);
    for name in names {
        if !logs.contained.contains_key(&name) {
            let log = runs.join(&name).join(NOTIFICATIONS_LOG);
            let inside = !py_is_symlink(&log)
                && fs::canonicalize(&log)
                    .is_ok_and(|log| log.parent() == Some(&resolved.join(&name)));
            let lines = if inside {
                outcome_lines(runtime_root, &name)?
            } else {
                None
            };
            logs.contained.insert(name.clone(), lines);
        }
        for line in logs.contained[&name].iter().flatten() {
            if handled(line, &key, accepted)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The work item that a first plan created: the one that the state has now and did not have before
/// the step. `None` when there is not exactly one.
fn bootstrap_work_item(record: &Value) -> Result<Option<String>> {
    let root = shown(get(record, "target_repo")?)?;
    let Ok(snapshot) = target_state::read(Path::new(&root)) else {
        return Ok(None);
    };
    let before = match get(record, "pre_state")? {
        pre_state @ Value::Dict(_) => get(pre_state, "pre_work_item_keys")?,
        _ => &Value::None,
    };
    let mut known = HashSet::new();
    match before {
        Value::List(keys) => {
            for key in keys {
                in_set(key, &[])?;
                if let Value::Str(key) = key {
                    known.insert(key.clone());
                }
            }
        }
        Value::Dict(items) => known.extend(items.iter().map(|(key, _)| key.clone())),
        Value::Str(text) => known.extend(text.chars().map(String::from)),
        other if other.truthy() => {
            let message = format!("'{}' object is not iterable", other.type_name());
            return Err(python_error("TypeError", message));
        }
        _ => {}
    }
    let mut new = snapshot
        .work_items
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| !known.contains(id));
    Ok(new.next().filter(|_| new.next().is_none()))
}

/// Whether `HEAD` records the milestone as complete; a state that cannot be read does not.
fn is_completion_committed(root: &Path, work_item_id: &str) -> bool {
    let entry = evidence::committed_work_item(root, work_item_id, "HEAD");
    let entry = entry.ok().flatten();
    let phase = entry.as_ref().and_then(|entry| entry.get("phase"));
    matches!(phase, Some(Value::Str(phase)) if phase == "MILESTONE_COMPLETE")
}

/// [`derive_job_event`] with what the repository at `root` adds: the work item that a first plan created,
/// and whether the completion of a milestone is committed. `milestone_accepted` waits for the commit, and
/// `resume` sends it afterwards.
fn job_events(record: &Value, root: &Path) -> Result<Vec<DerivedEvent>> {
    let finished =
        matches!(get(record, "status")?, Value::Str(status) if status == STATUS_FINISHED);
    let unnamed = finished && !get(record, "work_item_id")?.truthy();
    let created = if unnamed && record_command(record)? == "/milestone-plan" {
        bootstrap_work_item(record)?
    } else {
        None
    };
    let mut events = derive_job_event(record, created.as_deref())?;
    events.retain(|event| {
        event.event_type != "milestone_accepted" || is_completion_committed(root, &event.ident)
    });
    Ok(events)
}

/// The `run_id` of a record as a text; `None` when it has none.
fn run_of(record: &Value) -> Result<Option<String>> {
    let run_id = get(record, "run_id")?;
    run_id.truthy().then(|| shown(run_id)).transpose()
}

/// The run whose log gets the outcomes of the notices of a record. Only a text names the folder of a
/// run: any other id is `""`, which is the log of no run.
fn log_of(record: &Value) -> Result<Option<String>> {
    Ok(match get(record, "run_id")? {
        Value::Str(run_id) => Some(run_id.clone()).filter(|id| !id.is_empty()),
        other => other.truthy().then(String::new),
    })
}

/// Tells the end of a job. `record` is the job's last record, as it was written: that of
/// [`super::persist`] after [`RunRecord::job_ended`], or that of [`super::no_launch_record`].
/// `run_id` is the open run, for a record that names none.
pub fn notify_job_record(record: &Value, run_id: Option<&str>) {
    let Some(notifier) = notify::installed() else {
        return;
    };
    let _ = (|| {
        let root = shown(get(record, "target_repo")?)?;
        let events = job_events(record, Path::new(&root))?;
        let repository = notify::repository_name(Path::new(&root));
        let named = log_of(record)?;
        let run_id = named.as_deref().or(run_id);
        send(&notifier, &events, &repository, run_id, false)
    })();
}

/// The name of the binding records of the repository at `root`.
fn binding_key(root: &Path) -> Result<String> {
    let folder = common_dir(root, None).map_err(of_branch)?;
    milestone_branch::repo_key(&folder).map_err(of_branch)
}

/// Tells a gate at which the preflight of a step stopped; [`super::branch_gate_record`] is its
/// record. `wait_seconds` is how long the run waits at a gate, and `now` the end of that wait.
pub fn notify_branch_gate(
    root: &Path,
    runtime_root: &Path,
    gate: &Gate,
    wait_seconds: u64,
    run_id: Option<&str>,
    now: Option<&str>,
) {
    let Some(notifier) = notify::installed() else {
        return;
    };
    let _ = (|| {
        let key = binding_key(root)?;
        let item = gate.work_item_id.as_deref().filter(|item| !item.is_empty());
        let record = match item {
            Some(item) => {
                milestone_branch::read_record(runtime_root, &key, item).map_err(of_branch)?
            }
            None => None,
        };
        let events = match &record {
            Some(record) => binding_events(runtime_root, &key, record)?,
            None => Vec::new(),
        };
        let has_head = match &record {
            Some(record) => match get(record, "pr")? {
                pr if pr.truthy() => get(pr, "head_oid")?.truthy(),
                _ => false,
            },
            None => false,
        };
        let mut state_revision = Value::None;
        if !has_head && events.is_empty() {
            let snapshot = target_state::read(root)?;
            let view = item.and_then(|item| snapshot.work_item(item));
            state_revision = view.map_or(Value::None, |view| view.state_revision.clone());
        }
        let facts = BranchGateFacts {
            wait_spent: wait_seconds > 0,
            events: &events,
            state_revision: &state_revision,
            pending_seconds: pending_seconds(&events, now),
        };
        let event = derive_branch_gate_event(gate, record.as_ref(), &facts)?;
        let repository = notify::repository_name(root);
        send(&notifier, event.as_slice(), &repository, run_id, false)
    })();
}

/// Tells the merges that the preflight of a step observed: `preflight_events` are the names of its
/// events, and `step_started` the time from which on an event in a binding's log is of this step.
/// To be called however the preflight ends, also when it fails: the merge has happened.
pub fn notify_merge_events<S: AsRef<str>>(
    root: &Path,
    runtime_root: &Path,
    step_started: &str,
    preflight_events: &[S],
    run_id: Option<&str>,
) {
    let merged = ["merged", "merged_squashed"];
    let observed = |name: &S| merged.contains(&name.as_ref());
    let Some(notifier) = notify::installed().filter(|_| preflight_events.iter().any(observed))
    else {
        return;
    };
    let _ = (|| {
        let key = binding_key(root)?;
        let mut events = Vec::new();
        for (_, record) in milestone_branch::live_records(runtime_root, &key).map_err(of_branch)? {
            let mut in_step = false;
            for event in binding_events(runtime_root, &key, &record)? {
                let name = event.get("event");
                if matches!(name, Some(Value::Str(name)) if merged.contains(&name.as_str())) {
                    let at = event.get("at").map(shown).transpose()?;
                    in_step |= at.unwrap_or_default().as_str() >= step_started;
                }
            }
            if in_step {
                events.extend(derive_pr_merged(&record)?);
            }
        }
        send(
            &notifier,
            &events,
            &notify::repository_name(root),
            run_id,
            false,
        )
    })();
}

/// Tells again the merge of every binding that is still waiting for its close-out: the Controller
/// that observed it may have ended before it could tell. To be called before the preflight, which
/// moves the binding on. The server answers a notice that it has as a repeated one.
pub fn recover_merge_notices(root: &Path, runtime_root: &Path, run_id: Option<&str>) {
    let Some(notifier) = notify::installed().filter(|notifier| notifier.active()) else {
        return;
    };
    let _ = (|| {
        let key = binding_key(root)?;
        let mut events = Vec::new();
        for (_, record) in milestone_branch::live_records(runtime_root, &key).map_err(of_branch)? {
            let state = get(&record, "state")?;
            if matches!(state, Value::Str(state) if CLOSE_OUT_STATES.contains(&state.as_str())) {
                events.extend(derive_pr_merged(&record)?);
            }
        }
        send(
            &notifier,
            &events,
            &notify::repository_name(root),
            run_id,
            true,
        )
    })();
}

/// Tells that the release of `binding` is settled.
pub fn notify_release_published(root: &Path, binding: &Value, run_id: Option<&str>) {
    let Some(notifier) = notify::installed() else {
        return;
    };
    let _ = (|| {
        let event = derive_release_published(binding)?;
        send(
            &notifier,
            &[event],
            &notify::repository_name(root),
            run_id,
            false,
        )
    })();
}

/// The event of a refusal that ended a command. There is no record of it, so the identity is of the
/// error's class, message and the parts of its evidence that do not change from call to call.
fn refusal_event(class: &str, message: &str, evidence: &[(String, Value)]) -> Result<DerivedEvent> {
    let evidence = |name: &str| {
        let found = evidence.iter().find(|(key, _)| key == name);
        found.map_or(Value::None, |(_, value)| value.clone())
    };
    let stable = [
        "work_item_id",
        "branch",
        "state",
        "binding_generation",
        "state_revision",
    ];
    let stable = dict(stable.map(|name| (name, evidence(name))).to_vec());
    let stable = dumps_with(&stable, &DumpOptions::SORTED).map_err(JobError::Raised)?;
    let ident = notify::identity(&[
        &string("refusal"),
        &string(class),
        &string(stable),
        &string(message),
    ])
    .map_err(JobError::Raised)?;
    Ok(DerivedEvent {
        event_type: "lane_blocked",
        ident,
        title: format!("Blocked: {class}"),
        work_item: evidence("work_item_id"),
        message: message.chars().take(MESSAGE_LIMIT).collect(),
        link: Value::None,
        supersedes: None,
    })
}

/// Tells a refusal that ended `step`, `run` or `resume`. `repo` is the argument of the command; a
/// relative one starts at the current directory.
pub fn notify_refusal(repo: &Path, error: &ControllerError) {
    refused(
        repo,
        error.kind.class_name(),
        &error.message,
        &error.evidence,
    );
}

/// [`notify_refusal`] for a refusal of another class.
pub fn notify_other_refusal(repo: &Path, error: &OtherRefusal) {
    refused(repo, error.class, &error.message, &error.evidence);
}

fn refused(repo: &Path, class: &str, message: &str, evidence: &[(String, Value)]) {
    let Some(notifier) = notify::installed() else {
        return;
    };
    let _ = (|| {
        let event = refusal_event(class, message, evidence)?;
        let root = py_realpath(repo).map_err(JobError::Raised)?;
        let repository = notify::repository_name(&root);
        send(&notifier, &[event], &repository, None, false)
    })();
}

/// Whether an event of `record` is to be sent again: the run of the record had an active notifier,
/// its log has no final outcome of the event, and the type is enabled now.
fn recoverable(
    record: &Value,
    notifier: &Notifier,
    runtime_root: &Path,
    event: &DerivedEvent,
    repository: &str,
    logs: &mut Logs,
) -> Result<bool> {
    let Some(run_id) = run_of(record)? else {
        return Ok(false);
    };
    if !logs.named.contains_key(&run_id) {
        let lines = outcome_lines(runtime_root, OsStr::new(&run_id))?;
        logs.named.insert(run_id.clone(), lines);
    }
    let lines = logs.named[&run_id].as_deref().unwrap_or_default();
    let active = |line: &Value| matches!(line.get("status"), Some(Value::Str(status)) if status == "notifier_active");
    if !lines.iter().any(active) {
        return Ok(false);
    }
    let key = event.key(repository);
    for line in lines {
        if handled(line, &key, HANDLED_OUTCOMES)? {
            return Ok(false);
        }
    }
    if superseded_handled(event, repository, runtime_root, true, logs)? {
        return Ok(false);
    }
    let events = notifier.config().events.as_ref();
    let resolved = notify::resolve(event.event_type, events).map_err(JobError::Raised)?;
    Ok(resolved.enabled)
}

/// Whether the last write of `record` is at most [`RECOVERY_WINDOW_SECONDS`] ago. A time that cannot
/// be read is not; one without an offset is an error, as it is for Python.
fn is_recent(record: &Value, now: i128) -> Result<bool> {
    match fromisoformat(&shown(get(record, "updated_at")?)?) {
        Parsed::Invalid => Ok(false),
        Parsed::Aware(at) => Ok(now - at <= i128::from(RECOVERY_WINDOW_SECONDS) * 1_000_000),
        Parsed::Naive => {
            let message = "can't subtract offset-naive and offset-aware datetimes";
            Err(python_error("TypeError", message))
        }
    }
}

/// Tells again the ends of jobs whose notices were lost with their process. `records` are the job
/// records of the target at `root`, as `resume` left them; it marks those that it brought to an end
/// with `reconciled_this_call`, and they come first, however many. Of the others only the newest
/// [`RECOVERY_RECORD_LIMIT`] count, and only recent ones.
///
/// Key and text are those of the first attempt, so the server answers a notice that it has as a
/// repeated one. A damaged record ends the recovery; what was sent before it stays sent.
pub fn recover_job_notices(records: &[Value], runtime_root: &Path, root: &Path, now: SystemTime) {
    let Some(notifier) = notify::installed().filter(|notifier| notifier.active()) else {
        return;
    };
    let _ = recover(&notifier, records, runtime_root, root, now);
}

/// The microseconds from the year 1 to the Unix epoch.
const EPOCH_MICROS: i128 = 719_162 * 86_400 * 1_000_000;

fn recover(
    notifier: &Notifier,
    records: &[Value],
    runtime_root: &Path,
    root: &Path,
    now: SystemTime,
) -> Result<()> {
    let repository = notify::repository_name(root);
    let now = match now.duration_since(UNIX_EPOCH) {
        Ok(after) => EPOCH_MICROS + after.as_micros() as i128,
        Err(error) => EPOCH_MICROS - error.duration().as_micros() as i128,
    };
    let (mut fresh, mut history) = (Vec::new(), Vec::new());
    for record in records {
        if !in_set(get(record, "status")?, &TERMINAL_STATUSES)?
            || !matches!(get(record, "job_id")?, Value::Str(_))
        {
            continue;
        }
        let at = match get(record, "updated_at")? {
            at if at.truthy() => shown(at)?,
            _ => String::new(),
        };
        if get(record, "reconciled_this_call")?.truthy() {
            fresh.push((at, record));
        } else {
            history.push((at, record));
        }
    }
    for group in [&mut fresh, &mut history] {
        group.sort_by(|(a, _), (b, _)| b.cmp(a));
    }
    history.truncate(RECOVERY_RECORD_LIMIT);
    let mut logs = Logs::default();
    let fresh = fresh.into_iter().map(|(_, record)| (record, true));
    for (record, fresh) in fresh.chain(history.into_iter().map(|(_, record)| (record, false))) {
        if !fresh && !is_recent(record, now)? {
            continue;
        }
        let mut lost = Vec::new();
        for event in job_events(record, root)? {
            if recoverable(
                record,
                notifier,
                runtime_root,
                &event,
                &repository,
                &mut logs,
            )? {
                lost.push(event);
            }
        }
        let run_id = log_of(record)?;
        send(notifier, &lost, &repository, run_id.as_deref(), true)?;
    }
    Ok(())
}

/// Tells the end of `run`, after [`RunRecord::close`], and waits for the outcomes of all its
/// notices, for a limited time. The run's log gets their counts.
pub fn notify_run_finished(run: &mut RunRecord<'_>, exit_code: i32, interrupts: &Interrupts) {
    let Some(notifier) = notify::installed() else {
        return;
    };
    let field = |name| match run.record().get(name) {
        Some(Value::Str(text)) => text.as_str(),
        _ => "",
    };
    if exit_code != EXIT_MAX_STEPS {
        let known = RUN_EXIT_MEANING.iter().find(|(code, _)| *code == exit_code);
        let meaning = known.map_or_else(
            || format!("exit {exit_code}"),
            |(_, meaning)| (*meaning).to_owned(),
        );
        let command = field("command");
        let message = format!("The {command} run ended with exit code {exit_code}: {meaning}.");
        let what = Occurrence {
            repository: &notify::repository_name(Path::new(field("target_repo"))),
            ident: run.run_id(),
            title: &format!("Run finished: {meaning}"),
            message: Some(&message),
            ..Occurrence::default()
        };
        notify::send("run_finished", &what, Some(run.run_id()), false);
    }
    notify::flush(None, false, interrupts);
    if notifier.active() {
        let counts = notify::summary();
        let counts = counts
            .into_iter()
            .map(|(name, n)| (name, Value::int(n as i64)));
        run.event("notifications_summary", &dict(counts.collect()));
    }
}
