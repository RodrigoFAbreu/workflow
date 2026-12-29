//! The end of an external review or a functional test whose Controller was lost: what of it still
//! runs is ended, the credentials go back, its copy is removed, and the next step runs a new one.

use std::ffi::OsStr;
use std::path::Path;

use workflow_core::clock::parse_utc_stamp;
use workflow_core::pyfmt::os::py_is_file;

use super::codex_clone::{acknowledge_group, job_id};
use super::codex_review::of_review;
use super::files::unhashable_key;
use super::record::set;
use super::resume::Resuming;
use super::{
    dict, end_group, python_error, review_display, string, Result, FUNCTIONAL_INTERRUPTED_CODE,
    REVIEW_INTERRUPTED_CODE, REVIEW_TIMEOUT_CODE, STATUS_INCOMPLETE, STATUS_INTERRUPTED,
};
use crate::functional_review::{remove_sandbox, OUTCOME_INTERRUPTED, SANDBOX_AREA};
use crate::pynum::Num;
use crate::review::{
    copy_back_credentials, retain_pending_verdict, settle_job_dir, CredentialPlace, JobLayout,
    LaunchResult, CLAUDE, CLAUDE_CREDENTIALS, CODEX, CODEX_CREDENTIALS,
};
use crate::runtime;
use crate::value::Value;

/// What a record says of the processes when the operator closed it with
/// `--acknowledge-unverifiable-worker`.
const ACKNOWLEDGED_END: &str =
    "its operator stated that its processes are gone or that what still runs is not the job's, no signal was \
     sent";

impl Resuming<'_> {
    /// Nothing is handed to the Workflow. A verdict that the reviewer left is kept in a file first.
    /// With `acknowledge` the operator says that what cannot be judged is not the job's.
    pub(super) fn end_review(&self, record: Value, acknowledge: bool) -> Result<Value> {
        let liveness = self.end_processes(&record, acknowledge)?;
        let id = job_id(&record)?;
        let block = block_of(&record, "review");
        let runtime_root = self.on.runtime_root;
        let layout = JobLayout::new(runtime_root, id.as_str());
        let harness = block.get("harness").unwrap_or(&Value::None);
        unhashable_key(harness)?;
        let place = match harness {
            Value::Str(name) if name == CLAUDE.name => &CLAUDE_CREDENTIALS,
            _ => &CODEX_CREDENTIALS,
        };
        let credentials = return_credentials(&layout, &block, place);
        let mut held = LaunchResult::default();
        let known = verdicts(&block)?;
        let are_comparable = known.iter().all(is_comparable);
        held.set("verdicts", Value::List(known));
        if are_comparable {
            // A verdict that cannot be kept does not keep the job open.
            let _ = retain_pending_verdict(&mut held, runtime_root, &id);
        }
        settle_job_dir(runtime_root, OsStr::new(&id), true).map_err(of_review)?;
        let is_late = self.is_late(&block);
        let code = if is_late {
            REVIEW_TIMEOUT_CODE
        } else {
            REVIEW_INTERRUPTED_CODE
        };
        let processes = match is_statement(acknowledge, liveness.as_ref()) {
            true => ACKNOWLEDGED_END.to_owned(),
            false => format!("its {} group was ended", review_display(&record)?),
        };
        let message = format!(
            "the Controller that ran this review ended before it finished; {processes} and the next step \
             re-runs the review"
        );
        let verdicts = held.get("verdicts").cloned().unwrap_or(Value::None);
        let told = vec![
            ("outcome", string("interrupted")),
            ("credentials", credentials),
            ("verdicts", verdicts),
        ];
        let why = (code, message);
        self.write_interrupted(record, ("review", block), told, is_late, why, liveness)
    }

    /// Nothing that the tester wrote is kept. `acknowledge` is as for a review.
    pub(super) fn end_functional(&self, record: Value, acknowledge: bool) -> Result<Value> {
        let liveness = self.end_processes(&record, acknowledge)?;
        let id = job_id(&record)?;
        let block = block_of(&record, "functional");
        let runtime_root = self.on.runtime_root;
        let layout = JobLayout {
            area: SANDBOX_AREA,
            ..JobLayout::new(runtime_root, id.as_str())
        };
        let place = match block.get("harness") {
            Some(Value::Str(name)) if name == CODEX.name => &CODEX_CREDENTIALS,
            _ => &CLAUDE_CREDENTIALS,
        };
        let credentials = return_credentials(&layout, &block, place);
        // The next functional test of the work item removes what is left.
        let _ = remove_sandbox(runtime_root, OsStr::new(&id));
        let is_late = self.is_late(&block);
        let processes = match is_statement(acknowledge, liveness.as_ref()) {
            true => ACKNOWLEDGED_END,
            false => "its process group was ended",
        };
        let message = format!(
            "the Controller that ran this tester ended before it finished; {processes}, its sandbox \
             removed and the next step runs a fresh tester"
        );
        let told = vec![
            ("outcome", string(OUTCOME_INTERRUPTED)),
            ("credentials", credentials),
        ];
        let why = (FUNCTIONAL_INTERRUPTED_CODE, message);
        let block = ("functional", block);
        self.write_interrupted(record, block, told, is_late, why, liveness)
    }

    /// Ends the processes of the job. Nothing else is done before they are gone. With `acknowledge`
    /// nothing is signalled, and what is known of the worker is given for the record.
    fn end_processes(&self, record: &Value, acknowledge: bool) -> Result<Option<Value>> {
        self.with_processes(record, |processes| {
            if acknowledge {
                return acknowledge_group(record, processes, self.on.root);
            }
            self.with_site(|site| end_group(record, processes, site))?;
            Ok(None)
        })
    }

    fn write_interrupted(
        &self,
        record: Value,
        (name, block): (&str, Value),
        told: Vec<(&str, Value)>,
        is_late: bool,
        (code, message): (&str, String),
        liveness: Option<Value>,
    ) -> Result<Value> {
        let status = if is_late {
            STATUS_INCOMPLETE
        } else {
            STATUS_INTERRUPTED
        };
        let mut block = block;
        for (key, value) in told {
            set(&mut block, key, value);
        }
        let now = self.time();
        let was = record.get("status").cloned().unwrap_or(Value::None);
        let evidence = dict(vec![
            ("code", string(code)),
            ("abandoned_status", was),
            ("message", string(message)),
        ]);
        let mut fields = vec![
            ("status", string(status)),
            ("transition_verified", Value::Bool(false)),
            (name, block),
            ("reconciliation_evidence", evidence),
        ];
        fields.extend(liveness.map(|liveness| ("worker_liveness", liveness)));
        let fields = runtime::evidence(fields);
        self.write_end(record, fields, now)
    }

    /// Whether the job's own time was over by now.
    fn is_late(&self, block: &Value) -> bool {
        let (Some(Value::Bool(true)), Some(Value::Str(launched_at))) =
            (block.get("launched"), block.get("launched_at"))
        else {
            return false;
        };
        let limit = block.get("timeout_seconds").and_then(Num::from_value);
        let (Some(begun), Some(limit)) = (epoch_seconds(launched_at), limit) else {
            return false;
        };
        let taken = Num::from((self.on.now)() - begun as f64);
        taken.compare(&limit) == Some(std::cmp::Ordering::Greater)
    }
}

/// Whether the record says that the operator stated it: something could not be decided, or no worker is recorded.
fn is_statement(acknowledge: bool, liveness: Option<&Value>) -> bool {
    let is_acknowledged =
        |liveness: &Value| liveness.get("acknowledged") == Some(&Value::Bool(true));
    acknowledge && liveness.is_none_or(is_acknowledged)
}

fn block_of(record: &Value, name: &str) -> Value {
    match record.get(name) {
        Some(block @ Value::Dict(_)) => block.clone(),
        _ => dict(Vec::new()),
    }
}

/// Copies the credentials back that the job may have refreshed; what became of them, or `None`.
fn return_credentials(layout: &JobLayout, block: &Value, place: &CredentialPlace) -> Value {
    let (Some(Value::Str(digest)), Some(Value::Str(home))) =
        (block.get("captured_digest"), block.get("operator_home"))
    else {
        return Value::None;
    };
    if !py_is_file(&layout.base().join(place.home_name).join(place.file)) {
        return Value::None;
    }
    let copied = copy_back_credentials(layout, Path::new(home), digest, place);
    copied.map_or(Value::None, |copied| string(copied.as_str()))
}

/// Whether another verdict can be told from this entry, by its digest and its file. Python keeps no
/// verdict beside a damaged entry.
fn is_comparable(entry: &Value) -> bool {
    let path = entry.get("path").unwrap_or(&Value::None);
    entry
        .get("sha256")
        .is_some_and(|digest| unhashable_key(digest).is_ok() && unhashable_key(path).is_ok())
}

/// The verdicts that the record names already.
fn verdicts(block: &Value) -> Result<Vec<Value>> {
    let verdicts = block.get("verdicts").unwrap_or(&Value::None);
    match verdicts {
        Value::List(entries) => {
            let entries = entries.iter().filter(|it| matches!(it, Value::Dict(_)));
            Ok(entries.cloned().collect())
        }
        Value::Str(_) | Value::Dict(_) => Ok(Vec::new()),
        other if !other.truthy() => Ok(Vec::new()),
        other => {
            let message = format!("'{}' object is not iterable", other.type_name());
            Err(python_error("TypeError", message))
        }
    }
}

/// `calendar.timegm(time.strptime(text, "%Y-%m-%dT%H:%M:%SZ"))`; `None` where that raises.
fn epoch_seconds(text: &str) -> Option<i64> {
    let (year, rest) = text.split_once('-')?;
    let (month, rest) = rest.split_once('-')?;
    let (day, rest) = rest.split_once(['T', 't'])?;
    let (hour, rest) = rest.split_once(':')?;
    let (minute, rest) = rest.split_once(':')?;
    let second = rest.strip_suffix(['Z', 'z'])?;
    let is_digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    // One digit is enough; the day and the hour may have a space in place of the first one.
    let number = |text: &str, can_have_space: bool, highest: i64| -> Option<i64> {
        let digits = match text.strip_prefix(' ') {
            Some(digit) if can_have_space && digit.len() == 1 => digit,
            _ => text,
        };
        let is_number = [1, 2].contains(&digits.len()) && is_digits(digits);
        let number = if is_number {
            digits.parse().ok()?
        } else {
            return None;
        };
        (number <= highest).then_some(number)
    };
    if year.len() != 4 || !is_digits(year) {
        return None;
    }
    let year = year.parse::<i64>().ok().filter(|year| *year > 0)?;
    let (month, day) = (number(month, false, 12)?, number(day, true, 31)?);
    let (hour, minute) = (number(hour, true, 23)?, number(minute, false, 59)?);
    // Leap seconds.
    let second = number(second, false, 61)?;
    // The calendar repeats every 400 years, and a stamp shows a year below 1000 in another way.
    let same = 2000 + year % 400;
    let midnight = parse_utc_stamp(&format!("{same}-{month:02}-{day:02}T00:00:00Z"))?;
    let days = (year - same) / 400 * 146_097;
    Some(midnight + days * 86_400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected values are those of Python 3.14.
    #[test]
    fn a_time_is_read_as_python_reads_it() {
        for (text, expected) in [
            ("2026-01-02T03:04:05Z", Some(1_767_323_045)),
            ("2026-1-2t3:4:5z", Some(1_767_323_045)),
            ("2026-01- 2T 3:04:05Z", Some(1_767_323_045)),
            ("2024-02-29T00:00:00Z", Some(1_709_164_800)),
            ("2024-02-29T23:59:61Z", Some(1_709_251_201)),
            ("0001-01-01T00:00:00Z", Some(-62_135_596_800)),
            ("9999-12-31T00:00:00Z", Some(253_402_214_400)),
            ("2023-02-29T00:00:00Z", None),
            ("0000-01-01T00:00:00Z", None),
            ("2026-13-02T03:04:05Z", None),
            ("2026-00-02T03:04:05Z", None),
            ("2026-01-00T03:04:05Z", None),
            ("2026-01-02T24:04:05Z", None),
            ("2026-01-02T03:60:05Z", None),
            ("2026-01-02T03:04:62Z", None),
            ("2026- 1-02T03:04:05Z", None),
            ("2026-01-02T03: 4:05Z", None),
            ("2026-01-02T03:04:05Z\n", None),
            (" 2026-01-02T03:04:05Z", None),
            ("2026-01-02T03:04:05.5Z", None),
            ("2026-01-02T03:04:05+00:00", None),
            ("26-01-02T03:04:05Z", None),
            ("", None),
        ] {
            assert_eq!(epoch_seconds(text), expected, "{text:?}");
        }
    }
}
