use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap, HashSet},
    hash::Hash,
};

use workflow_core::{
    clock::format_utc_stamp,
    errors::WorkflowError,
    pyfmt::{datetime, int_of_digits, is_decimal},
};

use super::*;
use crate::{
    pynum::Num,
    usage::CLAUDE_WINDOW_KEYS,
    value::{self, Value},
};

mod classification;
mod queries;

pub use classification::{classify, read_stream};

type Result<T> = std::result::Result<T, WorkflowError>;

/// Facts supplied by the supervisor for a replay.
#[derive(Clone, Debug)]
pub struct SupervisorFacts {
    /// Whether the supervisor timed out.
    pub timed_out: Value,
    /// The byte offset at which the supervisor ended the session.
    pub ending_offset: Value,
    /// When the supervisor declared a wakeup overdue.
    pub wakeup_overdue_declared_at: Value,
    /// When the supervisor declared a command bracket overdue.
    pub command_lifecycle_overdue_declared_at: Value,
    /// Wakeups whose settle windows expired.
    pub settled_wakeups: Value,
    /// The UUID of the overdue command bracket.
    pub command_lifecycle_overdue_command_uuid: Value,
}

impl Default for SupervisorFacts {
    fn default() -> Self {
        Self {
            timed_out: Value::Bool(false),
            ending_offset: Value::None,
            wakeup_overdue_declared_at: Value::None,
            command_lifecycle_overdue_declared_at: Value::None,
            settled_wakeups: Value::List(vec![]),
            command_lifecycle_overdue_command_uuid: Value::None,
        }
    }
}

impl SupervisorFacts {
    /// Returns the facts in diagnosis field order.
    pub fn to_dict(&self) -> Result<Value> {
        Ok(obj([
            ("timed_out", self.timed_out.clone()),
            ("ending_offset", self.ending_offset.clone()),
            (
                "wakeup_overdue_declared_at",
                self.wakeup_overdue_declared_at.clone(),
            ),
            (
                "command_lifecycle_overdue_declared_at",
                self.command_lifecycle_overdue_declared_at.clone(),
            ),
            (
                "command_lifecycle_overdue_command_uuid",
                self.command_lifecycle_overdue_command_uuid.clone(),
            ),
            ("settled_wakeups", Value::List(self.settlement_ids()?)),
        ]))
    }

    fn settlement_ids(&self) -> Result<Vec<Value>> {
        match &self.settled_wakeups {
            Value::List(items) => Ok(items.clone()),
            Value::Str(string) => Ok(string.chars().map(|c| Value::Str(c.to_string())).collect()),
            Value::Dict(items) => Ok(items.iter().map(|(key, _)| string(key)).collect()),
            other => Err(type_error(format!(
                "'{}' object is not iterable",
                other.type_name()
            ))),
        }
    }
}

const EPOCH_SECONDS: i64 = 62_135_596_800;
const MICROS_PER_SECOND: u32 = 1_000_000;

fn parse_timestamp(value: &Value) -> Option<Num> {
    let text = as_str(value)?;
    let explicit;
    let text = if let Some(prefix) = text.strip_suffix('Z') {
        explicit = format!("{prefix}+00:00");
        &explicit
    } else {
        text
    };
    let datetime::Parsed::Aware(micros) = datetime::fromisoformat(text) else {
        return None;
    };
    let since_epoch = micros - i128::from(EPOCH_SECONDS) * i128::from(MICROS_PER_SECOND);
    Num::Int(since_epoch.to_string())
        .div(MICROS_PER_SECOND)
        .ok()
        .map(Num::from)
}

pub(crate) fn iso(seconds: Option<&Num>) -> Result<Value> {
    let Some(seconds) = seconds else {
        return Ok(Value::None);
    };
    let raw = seconds.to_f64()?;
    if raw.is_nan() {
        return Err(WorkflowError::builtin(
            "ValueError",
            "Invalid value NaN (not a number)",
        ));
    }
    let overflow = || {
        WorkflowError::builtin(
            "OverflowError",
            "timestamp out of range for platform time_t",
        )
    };
    if seconds.compare(&Num::from(i64::MAX)) == Some(Ordering::Greater)
        || seconds.compare(&Num::from(i64::MIN)) == Some(Ordering::Less)
    {
        return Err(overflow());
    }
    let whole = raw as i64;
    let offset = seconds.add(&Num::from(-1).mul(&Num::from(whole))?)?;
    let micros = offset
        .mul(&Num::from(i64::from(MICROS_PER_SECOND)))?
        .round()?
        .parse::<i64>()
        .map_err(|_| overflow())?;
    let whole = whole
        .checked_add(micros.div_euclid(i64::from(MICROS_PER_SECOND)))
        .ok_or_else(overflow)?;
    let stamp = format_utc_stamp(whole);
    if !(-EPOCH_SECONDS..253_402_300_800).contains(&whole) {
        let date = stamp
            .split_once('T')
            .map_or(stamp.as_str(), |(date, _)| date);
        let year = date.rsplitn(3, '-').last().unwrap_or(date);
        if year
            .parse::<i64>()
            .is_ok_and(|year| i32::try_from(year - 1900).is_err())
        {
            return Err(WorkflowError::builtin(
                "OSError",
                "[Errno 75] Value too large for defined data type",
            ));
        }
        return Err(WorkflowError::builtin(
            "ValueError",
            format!("year must be in 1..9999, not {year}"),
        ));
    }
    let millis = micros.rem_euclid(i64::from(MICROS_PER_SECOND)) / 1000;
    // The timestamp formatter leaves the year unpadded.
    Ok(string(&format!(
        "{:0>19}.{millis:03}Z",
        stamp.trim_end_matches('Z')
    )))
}

fn finite_number(value: &Value) -> bool {
    matches!(value, Value::Int(_) | Value::Float(_))
        && Num::from_value(value).is_some_and(|number| number.is_finite().unwrap_or(false))
}

fn is_int(value: &Value) -> bool {
    matches!(value, Value::Int(_))
}

fn content_blocks(event: &Value) -> impl Iterator<Item = &Value> {
    list(field(field(event, "message"), "content"))
        .iter()
        .filter(|block| matches!(block, Value::Dict(_)))
}

fn tool_result_text(block: &Value) -> String {
    let content = field(block, "content");
    match content {
        Value::Str(text) => text.clone(),
        _ => list(content)
            .iter()
            .filter_map(|part| as_str(field(part, "text")))
            .collect(),
    }
}

/// A turn opened by the worker.
#[derive(Debug)]
pub struct Turn {
    /// The zero-based index of the turn.
    pub index: usize,
    /// The byte offset of the event that opened the turn.
    pub open_offset: usize,
    /// The first known event time in the turn, in epoch seconds.
    pub open_time: Option<Num>,
    /// The byte offset of the result that closed the turn.
    pub close_offset: Option<usize>,
}

/// A task mentioned by the worker.
#[derive(Debug)]
pub struct Task {
    /// The task identifier in the stream.
    pub task_id: String,
    /// The task type reported by the harness.
    pub task_type: Value,
    /// The task description reported by the harness.
    pub description: Value,
    /// Whether any background task list named the task.
    pub listed: bool,
    /// The terminal status, if known.
    pub status: Option<&'static str>,
    /// The byte offset of the first terminal status.
    pub status_offset: Option<usize>,
}

/// A successful wakeup request.
#[derive(Debug)]
pub struct Wakeup {
    /// The tool use that scheduled the wakeup.
    pub tool_use_id: String,
    /// The byte offset of the scheduling result.
    pub scheduled_offset: usize,
    /// The time of the scheduling result in epoch seconds.
    pub scheduled_at: Option<Num>,
    /// The delay requested by the worker.
    pub delay_seconds: Value,
    /// The due time in epoch seconds.
    pub due: Option<Num>,
    /// How the due time was obtained.
    pub due_source: Option<&'static str>,
    /// The scheduled time reported by the harness.
    pub scheduled_for: Value,
    /// The current wakeup state.
    pub state: &'static str,
    /// The command that matched the wakeup.
    pub matched_by: Option<String>,
    /// How the wakeup was settled.
    pub settled_by: Option<&'static str>,
    /// Additional settlement evidence in diagnosis field order.
    pub settle_detail: Value,
}

/// The lifecycle bracket for a command.
#[derive(Debug)]
pub struct Bracket {
    /// The command identifier in the stream.
    pub command_uuid: String,
    /// The byte offset of the start event.
    pub started_offset: usize,
    /// The byte offset of the completion event.
    pub completed_offset: Option<usize>,
    /// The current bracket state.
    pub state: &'static str,
    /// The kinds of anomalies recorded for this bracket.
    pub anomalies: Vec<&'static str>,
    /// The indices of turns that opened inside this bracket.
    pub turns_opened: Vec<usize>,
    /// The wakeup matched at completion.
    pub matched_wakeup: Option<String>,
    /// Whether a stop fixed the provisional match.
    pub provisional_fixed: bool,
    /// The wakeup provisionally matched by a stop.
    pub provisional: Option<String>,
}

impl Bracket {
    /// Returns whether any anomaly was recorded for this bracket.
    pub fn broken(&self) -> bool {
        !self.anomalies.is_empty()
    }
}

#[derive(Debug)]
struct Ordered<K, V> {
    indices: HashMap<K, usize>,
    entries: Vec<V>,
}

impl<K, V> Default for Ordered<K, V> {
    fn default() -> Self {
        Self {
            indices: HashMap::new(),
            entries: Vec::new(),
        }
    }
}

impl<K: Eq + Hash, V> Ordered<K, V> {
    fn insert(&mut self, key: K, value: V) {
        match self.indices.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                self.entries[*entry.get()] = value
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(self.entries.len());
                self.entries.push(value);
            }
        }
    }

    fn entry(&mut self, key: K, new: impl FnOnce() -> V) -> &mut V {
        let index = *self.indices.entry(key).or_insert_with(|| {
            let index = self.entries.len();
            self.entries.push(new());
            index
        });
        &mut self.entries[index]
    }
}

#[derive(Debug)]
struct StreamResult {
    event: Value,
    offset: usize,
    end_offset: usize,
}

/// The incremental state of one worker's output stream.
#[derive(Debug, Default)]
pub struct WorkerStream {
    buffer: Vec<u8>,
    offset: usize,
    line_count: usize,
    turns: Vec<Turn>,
    turn_open: bool,
    results: Vec<StreamResult>,
    malformed_lines: Vec<Value>,
    unknown_events: Ordered<(String, Option<String>), Value>,
    listed: BTreeSet<String>,
    tasks: Ordered<String, Task>,
    wakeups: Ordered<String, Wakeup>,
    schedule_calls: HashMap<String, Value>,
    wakeup_stops: Vec<Value>,
    brackets: Vec<Bracket>,
    open_brackets: BTreeSet<usize>,
    uuids_seen: HashSet<String>,
    anomalies: Vec<Value>,
    ignored_settlements: Vec<Value>,
    rejected_limits: Vec<RejectedLimit>,
}

#[derive(Debug)]
struct RejectedLimit {
    offset: usize,
    resets_at: Value,
    rate_limit_type: Option<String>,
    window: Option<&'static str>,
}

fn surrogate_escape(text: &str) -> Option<u16> {
    let hex = text.strip_prefix("\\u")?.get(..4)?;
    let code = u16::from_str_radix(hex, 16).ok()?;
    (0xd800..=0xdfff).contains(&code).then_some(code)
}

/// Repairs lone surrogates after the JSON parser has checked the syntax.
pub(crate) fn replace_lone_surrogates(text: &str) -> String {
    let mut repaired = String::with_capacity(text.len());
    let mut copied = 0;
    let mut scan = 0;
    while let Some(next) = text.as_bytes()[scan..].iter().position(|&b| b == b'\\') {
        let start = scan + next;
        let Some(code) = surrogate_escape(&text[start..]) else {
            scan = (start + 2).min(text.len());
            continue;
        };
        scan = start + 6;
        if code < 0xdc00 && surrogate_escape(&text[scan..]).is_some_and(|low| low >= 0xdc00) {
            scan += 6;
        } else {
            repaired.push_str(&text[copied..start]);
            repaired.push_str("\\ufffd");
            copied = scan;
        }
    }
    repaired.push_str(&text[copied..]);
    repaired
}

impl WorkerStream {
    /// Starts an empty stream.
    pub fn new() -> Self {
        Self::default()
    }

    /// Consumes complete lines from an arbitrary chunk of bytes.
    pub fn feed(&mut self, chunk: &[u8]) -> Result<()> {
        let mut pending = std::mem::take(&mut self.buffer);
        let bytes = if pending.is_empty() {
            chunk
        } else {
            pending.extend_from_slice(chunk);
            &pending
        };
        let mut consumed = 0;
        for line in bytes.split_inclusive(|&byte| byte == b'\n') {
            let Some(raw) = line.strip_suffix(b"\n") else {
                break;
            };
            consumed += line.len();
            if let Err(error) = self.consume(raw, line.len()) {
                self.buffer.extend_from_slice(&bytes[consumed..]);
                return Err(error);
            }
        }
        self.buffer.extend_from_slice(&bytes[consumed..]);
        Ok(())
    }

    /// Consumes a buffered final line at EOF.
    pub fn finish(&mut self) -> Result<()> {
        if !self.buffer.is_empty() {
            let raw = std::mem::take(&mut self.buffer);
            self.consume(&raw, raw.len())?;
        }
        Ok(())
    }

    fn consume(&mut self, raw: &[u8], length: usize) -> Result<()> {
        let offset = self.offset;
        self.offset += length;
        let line = self.line_count;
        self.line_count += 1;
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        let text = String::from_utf8_lossy(raw);
        let parsed = match value::loads(&text) {
            Err(value::LoadsError::OutOfDomain(_)) => value::loads(&replace_lone_surrogates(&text)),
            other => other,
        };
        match parsed {
            Ok(event @ Value::Dict(_)) => self.event(event, offset),
            _ => {
                self.malformed_lines
                    .push(obj([("offset", index(offset)), ("line", index(line))]));
                Ok(())
            }
        }
    }

    fn event(&mut self, event: Value, offset: usize) -> Result<()> {
        let kind = field(&event, "type");
        let subtype = if as_str(kind) == Some("system") {
            field(&event, "subtype")
        } else {
            &Value::None
        };
        if as_str(kind) == Some("rate_limit_event") {
            self.rate_limit(&event, offset);
        }
        for key in [kind, subtype] {
            if matches!(key, Value::List(_) | Value::Dict(_)) {
                return Err(type_error(format!(
                    "cannot use 'tuple' as a set element (unhashable type: '{}')",
                    key.type_name(),
                )));
            }
        }
        if let Some(kind) = as_str(kind) {
            if (matches!(subtype, Value::None) || as_str(subtype).is_some())
                && NON_STRUCTURAL_EVENTS.contains(&(kind, as_str(subtype)))
            {
                return Ok(());
            }
        }
        if (as_str(kind), as_str(subtype)) == (Some("system"), Some("init"))
            || (matches!(as_str(kind), Some("assistant" | "user")) && !self.turn_open)
        {
            self.open_turn(offset);
        }
        if self.turn_open {
            if let Some(turn) = self
                .turns
                .last_mut()
                .filter(|turn| turn.open_time.is_none())
            {
                turn.open_time = parse_timestamp(field(&event, "timestamp"));
            }
        }
        match as_str(kind) {
            Some("system")
                if as_str(subtype).is_some_and(|s| KNOWN_SYSTEM_SUBTYPES.contains(&s)) =>
            {
                self.system(as_str(subtype).unwrap_or_default(), &event, offset)
            }
            Some("assistant") => self.assistant(&event),
            Some("user") => self.user(&event, offset)?,
            Some("result") => self.result(event, offset),
            Some("command_lifecycle") => self.lifecycle(&event, offset)?,
            _ => {
                let kind = match as_str(kind) {
                    Some(text) => text.to_owned(),
                    None => kind.py_repr()?,
                };
                let subtype = match subtype {
                    Value::None => None,
                    Value::Str(text) => Some(text.clone()),
                    other => Some(other.py_repr()?),
                };
                let entry = self
                    .unknown_events
                    .entry((kind.clone(), subtype.clone()), || {
                        obj([
                            ("type", Value::Str(kind)),
                            ("subtype", opt_str(subtype.as_deref())),
                            ("count", Value::int(0)),
                            ("first_offset", index(offset)),
                        ])
                    });
                if let Value::Dict(fields) = entry {
                    let count = &mut fields[2].1;
                    if let Some(number) = Num::from_value(count) {
                        *count = number.add(&Num::from(1))?.into();
                    }
                }
            }
        }
        Ok(())
    }

    fn rate_limit(&mut self, event: &Value, offset: usize) {
        let info = field(event, "rate_limit_info");
        if as_str(field(info, "status")) != Some("rejected") {
            return;
        }
        let kind = as_str(field(info, "rateLimitType"));
        let window = CLAUDE_WINDOW_KEYS
            .iter()
            .find(|(key, _)| Some(*key) == kind);
        let resets = window
            .and_then(|(key, _)| field(info, "unifiedWindows").get(key))
            .and_then(|entry| entry.get("resetsAt"))
            .unwrap_or_else(|| field(info, "resetsAt"));
        if finite_number(resets) {
            self.rejected_limits.push(RejectedLimit {
                offset,
                resets_at: resets.clone(),
                rate_limit_type: kind.map(str::to_owned),
                window: window.map(|(_, name)| *name),
            });
        }
    }

    /// Returns the structured usage-limit evidence for the final result.
    pub fn usage_limit(&self) -> Option<Value> {
        let event = &self.results.last()?.event;
        if !matches!(field(event, "is_error"), Value::Bool(true))
            || field(event, "api_error_status") != &Value::int(429)
        {
            return None;
        }
        let floor = self.results.iter().rev().nth(1).map(|result| result.offset);
        let limit = self
            .rejected_limits
            .iter()
            .rev()
            .find(|limit| floor.is_none_or(|floor| limit.offset > floor))?;
        Some(obj([
            ("resets_at", limit.resets_at.clone()),
            ("rate_limit_type", opt_str(limit.rate_limit_type.as_deref())),
            ("window", opt_str(limit.window)),
        ]))
    }

    fn open_turn(&mut self, offset: usize) {
        let index = self.turns.len();
        self.turns.push(Turn {
            index,
            open_offset: offset,
            open_time: None,
            close_offset: None,
        });
        self.turn_open = true;
        for &bracket in &self.open_brackets {
            self.brackets[bracket].turns_opened.push(index);
        }
    }

    fn system(&mut self, subtype: &str, event: &Value, offset: usize) {
        if subtype == "background_tasks_changed" {
            let mut listed = BTreeSet::new();
            for entry in list(field(event, "tasks")) {
                let Some(id) = as_str(field(entry, "task_id")) else {
                    continue;
                };
                let task = self.task(id);
                task.listed = true;
                if let Some(kind) = entry.get("task_type") {
                    task.task_type = kind.clone();
                }
                if let Some(description) = entry.get("description") {
                    task.description = description.clone();
                }
                listed.insert(id.to_owned());
            }
            self.listed = listed;
            return;
        }
        let Some(id) = as_str(field(event, "task_id")) else {
            return;
        };
        let task = self.task(id);
        if subtype == "task_started" {
            if matches!(task.task_type, Value::None) {
                task.task_type = field(event, "task_type").clone();
            }
            if matches!(task.description, Value::None) {
                task.description = field(event, "description").clone();
            }
            return;
        }
        let patch = field(event, "patch");
        let status = if subtype == "task_updated" && matches!(patch, Value::Dict(_)) {
            field(patch, "status")
        } else {
            field(event, "status")
        };
        let Some(status) = TERMINAL_TASK_STATUSES
            .into_iter()
            .find(|&s| Some(s) == as_str(status))
        else {
            return;
        };
        // The first terminal event fixes the time, and later kill statuses can refine its name.
        if task.status.is_none() {
            task.status_offset = Some(offset);
        }
        if task.status.is_none() || KILL_TASK_STATUSES.contains(&status) {
            task.status = Some(status);
        }
    }

    fn task(&mut self, id: &str) -> &mut Task {
        self.tasks.entry(id.to_owned(), || Task {
            task_id: id.to_owned(),
            task_type: Value::None,
            description: Value::None,
            listed: false,
            status: None,
            status_offset: None,
        })
    }

    fn assistant(&mut self, event: &Value) {
        for block in content_blocks(event) {
            if as_str(field(block, "type")) == Some("tool_use")
                && as_str(field(block, "name")) == Some("ScheduleWakeup")
            {
                if let Some(id) = as_str(field(block, "id")) {
                    let input = field(block, "input");
                    self.schedule_calls.insert(id.to_owned(), input.clone());
                }
            }
        }
    }

    fn user(&mut self, event: &Value, offset: usize) -> Result<()> {
        for block in content_blocks(event) {
            if as_str(field(block, "type")) != Some("tool_result") || self.schedule_calls.is_empty()
            {
                continue;
            }
            let id = field(block, "tool_use_id");
            ensure_hashable(id)?;
            let Some(id) = as_str(id) else { continue };
            let Some(input) = self.schedule_calls.remove(id) else {
                continue;
            };
            let stop = matches!(field(&input, "stop"), Value::Bool(true));
            if field(block, "is_error").truthy() {
                if stop {
                    self.wakeup_stops.push(obj([
                        ("tool_use_id", string(id)),
                        ("offset", index(offset)),
                        ("is_error", Value::Bool(true)),
                        ("settled", Value::List(vec![])),
                    ]));
                }
                continue;
            }
            let tool_result = field(event, "tool_use_result");
            if stop {
                self.stop(id, tool_result, offset)?;
            } else {
                self.schedule(id, &input, block, event, offset)?;
            }
        }
        Ok(())
    }

    fn schedule(
        &mut self,
        id: &str,
        input: &Value,
        block: &Value,
        event: &Value,
        offset: usize,
    ) -> Result<()> {
        let scheduled_at = parse_timestamp(field(event, "timestamp"));
        let delay = field(input, "delaySeconds");
        let text = tool_result_text(block);
        let (due, due_source) = if let Some(at) = &scheduled_at {
            if let Some(stated) = stated_delay(&text) {
                let digits = int_of_digits(stated)
                    .map_err(|message| WorkflowError::builtin("ValueError", message))?;
                (Some(at.add(&Num::Int(digits))?), Some("harness_stated"))
            } else if matches!(delay, Value::Int(_) | Value::Float(_)) {
                let minimum = Num::from(WAKEUP_MIN_DELAY_SECONDS);
                let maximum = Num::from(WAKEUP_MAX_DELAY_SECONDS);
                let mut clamped = Num::from_value(delay).unwrap_or_else(|| minimum.clone());
                if clamped.compare(&minimum) == Some(Ordering::Less) {
                    clamped = minimum;
                }
                if clamped.compare(&maximum) == Some(Ordering::Greater) {
                    clamped = maximum;
                }
                (Some(at.add(&clamped)?), Some("clamp"))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };
        let wakeup = Wakeup {
            tool_use_id: id.to_owned(),
            scheduled_offset: offset,
            scheduled_at,
            delay_seconds: delay.clone(),
            due,
            due_source,
            scheduled_for: field(field(event, "tool_use_result"), "scheduledFor").clone(),
            state: PENDING,
            matched_by: None,
            settled_by: None,
            settle_detail: obj([]),
        };
        self.wakeups.insert(id.to_owned(), wakeup);
        Ok(())
    }

    fn candidate(&self, open_time: &Num) -> Result<Option<usize>> {
        let skew = Num::from(-WAKEUP_SKEW_SECONDS);
        let mut best: Option<(usize, &Num, usize)> = None;
        for (index, wakeup) in self.wakeups.entries.iter().enumerate() {
            if wakeup.state != PENDING {
                continue;
            }
            let Some(due) = &wakeup.due else { continue };
            if !matches!(
                due.add(&skew)?.compare(open_time),
                Some(Ordering::Less | Ordering::Equal)
            ) {
                continue;
            }
            if best.is_none_or(|(_, previous, offset)| {
                due.compare(previous)
                    .is_some_and(|order| order.then(wakeup.scheduled_offset.cmp(&offset)).is_lt())
            }) {
                best = Some((index, due, wakeup.scheduled_offset));
            }
        }
        Ok(best.map(|(index, _, _)| index))
    }

    fn stop(&mut self, id: &str, tool_result: &Value, offset: usize) -> Result<()> {
        let bracket = if let Some((index, open_time)) = self.provisional_bracket() {
            let candidate = self.candidate(open_time)?;
            let bracket = &mut self.brackets[index];
            bracket.provisional_fixed = true;
            bracket.provisional =
                candidate.map(|index| self.wakeups.entries[index].tool_use_id.clone());
            Some(index)
        } else {
            None
        };
        let bracket = bracket.map(|index| &self.brackets[index]);
        let provisional = bracket.and_then(|b| b.provisional.as_deref());
        let command = bracket.map(|b| b.command_uuid.as_str());
        let expected = index(
            self.wakeups
                .entries
                .iter()
                .filter(|w| w.state == PENDING && Some(w.tool_use_id.as_str()) != provisional)
                .count(),
        );
        let reported = field(tool_result, "cancelledWakeups");
        let compared = is_int(reported);
        if compared && reported != &expected {
            let inside = if self.open_brackets.len() == 1 {
                self.open_brackets
                    .first()
                    .map(|&index| self.brackets[index].command_uuid.as_str())
            } else {
                None
            };
            Self::anomaly(
                &mut self.anomalies,
                WAKEUP_COUNT_MISMATCH,
                inside,
                offset,
                [
                    ("expected_count", expected.clone()),
                    ("cancelled_wakeups", reported.clone()),
                ],
            );
        }
        let mut settled = Vec::new();
        for wakeup in &mut self.wakeups.entries {
            if wakeup.state == SETTLED {
                continue;
            }
            wakeup.state = SETTLED;
            wakeup.settled_by = Some("stop");
            let mut detail = vec![
                ("stop_tool_use_id".into(), string(id)),
                ("cancelled_wakeups".into(), reported.clone()),
                ("expected_count".into(), expected.clone()),
            ];
            if Some(wakeup.tool_use_id.as_str()) == provisional {
                detail.push(("command_uuid".into(), opt_str(command)));
            }
            wakeup.settle_detail = Value::Dict(detail);
            settled.push(string(&wakeup.tool_use_id));
        }
        self.wakeup_stops.push(obj([
            ("tool_use_id", string(id)),
            ("offset", index(offset)),
            ("is_error", Value::Bool(false)),
            ("cancelled_wakeups", reported.clone()),
            ("expected_count", expected),
            ("compared", Value::Bool(compared)),
            ("command_uuid", opt_str(command)),
            ("provisional_match", opt_str(provisional)),
            ("settled", Value::List(settled)),
        ]));
        Ok(())
    }

    fn provisional_bracket(&self) -> Option<(usize, &Num)> {
        if self.open_brackets.len() != 1 || !self.turn_open {
            return None;
        }
        let &index = self.open_brackets.first()?;
        let bracket = &self.brackets[index];
        let turn = self.turns.last()?;
        if bracket.broken()
            || bracket.provisional_fixed
            || bracket.turns_opened != [turn.index]
            || turn.index == 0
        {
            return None;
        }
        Some((index, turn.open_time.as_ref()?))
    }

    fn result(&mut self, event: Value, offset: usize) {
        self.results.push(StreamResult {
            event,
            offset,
            end_offset: self.offset,
        });
        if self.turn_open {
            if let Some(turn) = self.turns.last_mut() {
                turn.close_offset = Some(offset);
            }
            self.turn_open = false;
        }
    }

    fn anomaly(
        anomalies: &mut Vec<Value>,
        kind: &str,
        command: Option<&str>,
        offset: usize,
        extra: impl IntoIterator<Item = (&'static str, Value)>,
    ) {
        let fields = [
            ("kind", string(kind)),
            ("command_uuid", opt_str(command)),
            ("offset", index(offset)),
        ];
        anomalies.push(Value::Dict(
            fields
                .into_iter()
                .chain(extra)
                .map(|(key, value)| (key.into(), value))
                .collect(),
        ));
    }

    fn mark(anomalies: &mut Vec<Value>, bracket: &mut Bracket, kind: &'static str, offset: usize) {
        if !bracket.anomalies.contains(&kind) {
            bracket.anomalies.push(kind);
            Self::anomaly(anomalies, kind, Some(&bracket.command_uuid), offset, []);
        }
    }

    fn lifecycle(&mut self, event: &Value, offset: usize) -> Result<()> {
        let command = as_str(field(event, "command_uuid")).filter(|id| !id.is_empty());
        match (command, as_str(field(event, "state"))) {
            (Some(command), Some("started")) => self.started(command, offset),
            (Some(command), Some("completed")) => self.completed(command, offset)?,
            _ => Self::anomaly(
                &mut self.anomalies,
                MALFORMED_LIFECYCLE_EVENT,
                command,
                offset,
                [],
            ),
        }
        Ok(())
    }

    fn started(&mut self, command: &str, offset: usize) {
        if let Some(index) = self.open_bracket(command) {
            Self::mark(
                &mut self.anomalies,
                &mut self.brackets[index],
                DUPLICATE_STARTED,
                offset,
            );
            return;
        }
        let mut bracket = Bracket {
            command_uuid: command.to_owned(),
            started_offset: offset,
            completed_offset: None,
            state: OPEN,
            anomalies: Vec::new(),
            turns_opened: Vec::new(),
            matched_wakeup: None,
            provisional_fixed: false,
            provisional: None,
        };
        if !self.uuids_seen.insert(command.to_owned()) {
            Self::mark(&mut self.anomalies, &mut bracket, DUPLICATE_STARTED, offset);
        }
        if self.turn_open {
            Self::mark(&mut self.anomalies, &mut bracket, STARTED_MID_TURN, offset);
        }
        for &index in &self.open_brackets {
            Self::mark(
                &mut self.anomalies,
                &mut self.brackets[index],
                OVERLAPPING_BRACKETS,
                offset,
            );
            Self::mark(
                &mut self.anomalies,
                &mut bracket,
                OVERLAPPING_BRACKETS,
                offset,
            );
        }
        self.open_brackets.insert(self.brackets.len());
        self.brackets.push(bracket);
    }

    fn completed(&mut self, command: &str, offset: usize) -> Result<()> {
        let Some(index) = self.open_bracket(command) else {
            self.uuids_seen.insert(command.to_owned());
            Self::anomaly(
                &mut self.anomalies,
                COMPLETED_WITHOUT_STARTED,
                Some(command),
                offset,
                [],
            );
            return Ok(());
        };
        self.open_brackets.remove(&index);
        let bracket = &mut self.brackets[index];
        bracket.completed_offset = Some(offset);
        if !bracket.broken() {
            let anomaly = match bracket.turns_opened.as_slice() {
                [] => Some(NO_BRACKETED_TURN),
                &[turn] => {
                    let turn = &self.turns[turn];
                    match (turn.close_offset, turn.index, &turn.open_time) {
                        (None, _, _) => Some(NO_BRACKETED_TURN),
                        (_, 0, _) => Some(BRACKETED_FIRST_TURN),
                        (_, _, None) => Some(BRACKETED_TURN_OPEN_TIME_UNKNOWN),
                        (_, _, Some(open_time)) => {
                            if let Some(provisional) = &bracket.provisional {
                                bracket.matched_wakeup = Some(provisional.clone());
                                None
                            } else if let Some(candidate) = self.candidate(open_time)? {
                                let wakeup = &mut self.wakeups.entries[candidate];
                                wakeup.state = FIRE_MATCHED;
                                wakeup.matched_by = Some(command.to_owned());
                                self.brackets[index].matched_wakeup =
                                    Some(wakeup.tool_use_id.clone());
                                None
                            } else {
                                Some(UNMATCHED_BRACKET)
                            }
                        }
                    }
                }
                _ => Some(MULTIPLE_BRACKETED_TURNS),
            };
            if let Some(kind) = anomaly {
                Self::mark(&mut self.anomalies, &mut self.brackets[index], kind, offset);
            }
        }
        let bracket = &mut self.brackets[index];
        bracket.state = if bracket.broken() {
            IRREGULAR
        } else {
            CLOSED_REGULAR
        };
        Ok(())
    }

    fn open_bracket(&self, command: &str) -> Option<usize> {
        self.open_brackets
            .iter()
            .copied()
            .find(|&index| self.brackets[index].command_uuid == command)
    }

    /// Settles named matched wakeups and records other names as ignored.
    pub fn settle_wakeups(&mut self, ids: &[Value]) -> Result<()> {
        for id in ids {
            ensure_hashable(id)?;
            let wakeup = as_str(id)
                .and_then(|id| self.wakeups.indices.get(id))
                .map(|&index| &mut self.wakeups.entries[index]);
            match wakeup {
                Some(wakeup) if wakeup.state == FIRE_MATCHED => {
                    wakeup.state = SETTLED;
                    wakeup.settled_by = Some("settle_window");
                    wakeup.settle_detail =
                        obj([("command_uuid", opt_str(wakeup.matched_by.as_deref()))]);
                }
                other => self.ignored_settlements.push(obj([
                    ("tool_use_id", id.clone()),
                    ("wakeup_state", opt_str(other.map(|w| w.state))),
                ])),
            }
        }
        Ok(())
    }
}

fn stated_delay(text: &str) -> Option<&str> {
    let (prefix, suffix) = HARNESS_STATED_DELAY;
    text.match_indices(prefix).find_map(|(offset, _)| {
        let tail = &text[offset + prefix.len()..];
        let end = tail.find(|c| !is_decimal(c))?;
        (end > 0 && tail[end..].starts_with(suffix)).then(|| &tail[..end])
    })
}

fn obj<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Dict(
        fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    )
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn list(value: &Value) -> &[Value] {
    match value {
        Value::List(items) => items,
        _ => &[],
    }
}

fn string(value: &str) -> Value {
    Value::Str(value.to_owned())
}

fn as_str(value: &Value) -> Option<&str> {
    match value {
        Value::Str(text) => Some(text),
        _ => None,
    }
}

fn opt_str(value: Option<&str>) -> Value {
    value.map_or(Value::None, string)
}

fn strings<'a>(items: impl IntoIterator<Item = &'a str>) -> Value {
    Value::List(items.into_iter().map(string).collect())
}

fn index(value: usize) -> Value {
    Num::Int(value.to_string()).into()
}

fn opt_index(value: Option<usize>) -> Value {
    value.map_or(Value::None, index)
}

fn opt_num(value: Option<&Num>) -> Value {
    value.cloned().map_or(Value::None, Value::from)
}

fn type_error(message: String) -> WorkflowError {
    WorkflowError::builtin("TypeError", message)
}

fn ensure_hashable(value: &Value) -> Result<()> {
    if matches!(value, Value::List(_) | Value::Dict(_)) {
        let kind = value.type_name();
        return Err(type_error(format!(
            "cannot use '{kind}' as a dict key (unhashable type: '{kind}')"
        )));
    }
    Ok(())
}

fn compare_numbers(left: &Value, right: &Value, op: &str) -> Result<Option<Ordering>> {
    match (Num::from_value(left), Num::from_value(right)) {
        (Some(left), Some(right)) => Ok(left.compare(&right)),
        _ => Err(type_error(format!(
            "'{op}' not supported between instances of '{}' and '{}'",
            left.type_name(),
            right.type_name()
        ))),
    }
}

fn after_end(offset: usize, ending: &Value) -> Result<bool> {
    Ok(matches!(
        compare_numbers(&index(offset), ending, ">=")?,
        Some(Ordering::Equal | Ordering::Greater)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairs_only_unpaired_surrogate_escapes() {
        for (input, expected) in [
            (
                r#""é\ud83d\udc00\ud83dZ\uDFFF""#,
                r#""é\ud83d\udc00\ufffdZ\ufffd""#,
            ),
            (r#""\uD83D\ud83d\uDe00""#, r#""\ufffd\ud83d\uDe00""#),
            (r#""\udc00\uD800""#, r#""\ufffd\ufffd""#),
            (
                r#""\\ud83d\\\ud83d\"\u0041""#,
                r#""\\ud83d\\\ufffd\"\u0041""#,
            ),
        ] {
            assert_eq!(replace_lone_surrogates(input), expected);
        }
    }

    #[test]
    fn repairs_keys_and_values_without_changing_byte_offsets() {
        let first = br#"{"type":"result","\uD800":1,"\udc00":2,"result":"hi\ud83d"}"#;
        let mut stream = WorkerStream::new();
        stream.feed(first).unwrap();
        stream.feed(b"\n{\"type\":\"result\"}\n").unwrap();
        stream.finish().unwrap();

        assert!(stream.malformed_lines().is_empty());
        let mut results = stream.results();
        let (event, offset, end) = results.next().unwrap();
        assert_eq!(event.get("�"), Some(&Value::int(2)));
        assert_eq!(event.get("result"), Some(&string("hi�")));
        assert_eq!((offset, end), (0, first.len() + 1));
        assert_eq!(results.next().unwrap().1, end);
    }

    #[test]
    fn keeps_unreadable_lines_malformed() {
        let depth = workflow_core::pyjson::MAX_READ_DEPTH;
        let too_deep = format!(
            "{{\"text\":\"\\ud800\",\"list\":{}0{}}}",
            "[".repeat(depth),
            "]".repeat(depth)
        );
        for input in [
            r#"{"text":"\ud800",}"#,
            r#"{"text":"\ud800\u000g"}"#,
            r#"{"text":"\ud800\"}"#,
            r#"{"text":"\ud800"} \ud800"#,
            r#"["\ud800"]"#,
            &too_deep,
        ] {
            let mut stream = WorkerStream::new();
            stream.feed(input.as_bytes()).unwrap();
            stream.finish().unwrap();
            assert_eq!(
                stream.malformed_lines(),
                &[obj([("offset", index(0)), ("line", index(0))])],
                "{input}"
            );
        }
    }
}
