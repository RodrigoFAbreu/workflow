//! Port of `workflow_manager/retention_alert_json.py`: the retention alert as one JSON document.
//!
//! The second renderer of [`ra::assess`], so that the text and the document cannot disagree.
//! Every key is always present and their order is fixed.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_normalize, py_realpath, str_units};
use workflow_pyvalue::value::{dumps_with, DumpOptions, Value};

use crate::pyops::shell_quoted;
use crate::retention::{
    members, number_of, string_of, NotAvailable, Outcome, PROGRAM, STEP_INCOMPLETE,
    STEP_RUN_DIRECTLY,
};
use crate::retention_alert::{self as ra, Failure, Measured, ScriptState, Status};
use crate::retention_policy::{PolicyState, State};

pub const KIND: &str = "retention_alert";
pub const SCHEMA_VERSION: i64 = 1;

pub const NOT_APPLICABLE: &str = "not_applicable";
pub const NOT_EVALUATED: &str = "not_evaluated";
pub const EVALUATED: &str = "evaluated";

/// The alert as a value that [`Document::render`] writes.
#[derive(Clone, Debug)]
pub struct Document {
    value: Value,
    /// A path here is not UTF-8. A Rust string cannot hold Python's `\udcxx`, so each such byte
    /// stands as this character, which no other text of the document has, and two hex digits.
    mark: Option<char>,
}

impl Document {
    /// `json.dumps(doc, indent=2) + "\n"`
    pub fn render(&self) -> Result<String, WorkflowError> {
        let mut text = dumps_with(&self.value, &DumpOptions::INDENT2)?;
        if let Some(mark) = self.mark {
            text = spelled_out(&text, mark);
        }
        text.push('\n');
        Ok(text)
    }
}

/// Writes the escape of each marked byte as the escape of its surrogate.
fn spelled_out(text: &str, mark: char) -> String {
    let marked = format!("u{:04x}", u32::from(mark));
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // Every backslash of the output starts an escape, so they are read in pairs.
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix(marked.as_str()) {
            out.push_str("\\udc");
            rest = after;
        } else {
            out.push('\\');
            let width = rest.chars().next().map_or(0, char::len_utf8);
            out.push_str(&rest[..width]);
            rest = &rest[width..];
        }
    }
    out.push_str(rest);
    out
}

/// `str(path)` with each byte that is not UTF-8 marked.
fn marked(path: &Path, mark: char) -> String {
    let normal = py_normalize(path);
    let mut out = String::new();
    for unit in str_units(normal.as_os_str().as_bytes()) {
        match char::from_u32(unit) {
            Some(c) => out.push(c),
            None => out.push_str(&format!("{mark}{:02x}", unit - 0xdc00)),
        }
    }
    out
}

fn contains(value: &Value, c: char) -> bool {
    match value {
        Value::Str(text) => text.contains(c),
        Value::List(items) => items.iter().any(|item| contains(item, c)),
        Value::Dict(items) => items.iter().any(|(_, item)| contains(item, c)),
        _ => false,
    }
}

/// `json.dumps(value)` with these options, where `value` may name `paths` as [`path_text`]
/// spells them. In Python each byte of a path that is not UTF-8 is a surrogate.
pub(crate) fn dumps_naming(
    mut value: Value,
    paths: &[&Path],
    options: &DumpOptions,
) -> Result<String, WorkflowError> {
    let mut odd: Vec<&&Path> = paths.iter().filter(|p| p.to_str().is_none()).collect();
    if odd.is_empty() {
        return dumps_with(&value, options);
    }
    // The longest first, so that none is cut by another.
    odd.sort_by_key(|path| std::cmp::Reverse(path.as_os_str().len()));
    let used = |c: char| odd.iter().any(|p| path_text(p).contains(c)) || contains(&value, c);
    let mark = ('\u{fdd0}'..='\u{fffd}').find(|c| !used(*c));
    let mark = mark.unwrap_or('\u{10fffd}');
    for path in odd {
        rename(&mut value, &path_text(path), &marked(path, mark));
    }
    Ok(spelled_out(&dumps_with(&value, options)?, mark))
}

fn rename(value: &mut Value, from: &str, to: &str) {
    match value {
        Value::Str(text) if text.contains(from) => *text = text.replace(from, to),
        Value::List(items) => items.iter_mut().for_each(|item| rename(item, from, to)),
        Value::Dict(items) => items
            .iter_mut()
            .for_each(|(_, item)| rename(item, from, to)),
        _ => {}
    }
}

/// The paths as the document holds them.
struct Paths {
    /// `str(Path(target).resolve())`
    repo: String,
    /// The target as the steps name it.
    target: PathBuf,
    mark: Option<char>,
}

impl Paths {
    fn of(target: &Path, found: &ra::Assessment) -> Result<Paths, WorkflowError> {
        let resolved = py_realpath(target)?;
        let normal = py_normalize(target);
        if resolved.to_str().is_some() && normal.to_str().is_some() {
            return Ok(Paths {
                repo: path_text(&resolved),
                target: normal,
                mark: None,
            });
        }
        let given = [&resolved, &normal].map(|path| path.to_string_lossy().into_owned());
        let reason = found.not_evaluated.as_ref();
        let reason = reason.map_or_else(String::new, |r| format!("{}{}", r.cause, r.step));
        let used = |c: char| {
            given.iter().chain([&reason]).any(|text| text.contains(c))
                || found.report.as_ref().is_some_and(|r| contains(r, c))
        };
        let mark = ('\u{fdd0}'..='\u{fffd}').find(|c| !used(*c));
        let mark = mark.unwrap_or('\u{10fffd}');
        Ok(Paths {
            repo: marked(&resolved, mark),
            target: marked(&normal, mark).into(),
            mark: Some(mark),
        })
    }

    /// A reason's step. One of the Manager's own names the target as it was given.
    fn step(&self, given: &Path, step: &str) -> String {
        if self.mark.is_none() || !step.starts_with(PROGRAM) {
            return step.to_owned();
        }
        let from = shell_quoted(&path_text(given));
        step.replace(&from, &shell_quoted(&path_text(&self.target)))
    }
}

fn str(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn int(number: u64) -> Value {
    Value::Int(number.to_string())
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    let owned = items.into_iter().map(|(k, v)| (k.to_owned(), v));
    Value::Dict(owned.collect())
}

fn policy(state: &PolicyState) -> Value {
    let digest = match (&state.digest, state.state) {
        (Some(digest), State::Adopted) => str(digest),
        _ => Value::None,
    };
    dict([
        ("state", str(state.state.as_str())),
        ("mode", str(&state.mode)),
        ("digest", digest),
    ])
}

/// The threshold unit and the value unit of a rule.
fn units(rule: &str) -> (&'static str, &'static str) {
    match rule {
        "finished_items" => ("items", "items"),
        "finished_folder_mib" => ("MiB", "MiB"),
        ra::AGE_KEY => ("days", "items"),
        _ => ("archives", "archives"),
    }
}

fn value_of(result: &Measured) -> Option<u64> {
    let value = result.value?;
    Some(match result.key {
        "finished_folder_mib" => value >> 20,
        _ => value,
    })
}

fn alert(
    paths: &Paths,
    result: &Measured,
    report: &Value,
    version: &Value,
) -> Result<Value, WorkflowError> {
    let state = match result.status {
        Status::Reached => "reached",
        Status::Within => "clear",
        Status::Unknown => "unknown",
    };
    let (threshold_unit, value_unit) = units(result.key);
    let value = value_of(result);
    let reached = result.status == Status::Reached;
    let mut key = format!("retention:{}:{}:{state}", paths.repo, result.key);
    if reached {
        let bound = if result.lower_bound { "+" } else { "" };
        key.push_str(&format!(":{}{bound}", value.unwrap_or_default()));
    }
    let next = if reached {
        str(&ra::step(result, report, version, &paths.target)?)
    } else {
        Value::None
    };
    let unknown_age = (result.key == ra::AGE_KEY).then_some(result.unknown_age);
    Ok(dict([
        ("rule", str(result.key)),
        ("threshold", int(result.limit)),
        ("threshold_unit", str(threshold_unit)),
        ("current_value", value.map_or(Value::None, int)),
        ("value_unit", str(value_unit)),
        ("lower_bound", Value::Bool(result.lower_bound)),
        ("unknown_age", unknown_age.map_or(Value::None, int)),
        ("reached", Value::Bool(reached)),
        ("state", str(state)),
        ("alert_key", str(&key)),
        ("next", next),
    ]))
}

fn snapshot(report: &Value) -> Value {
    let finished = members(report, "finished");
    let flag = |entry: &Value, object: &str, key: &str| crate::retention::holds(entry, object, key);
    let mut removed: Vec<&str> = finished
        .iter()
        .filter(|e| {
            flag(e, "archive", "present")
                && flag(e, "archive", "readable")
                && !flag(e, "review_folder", "present")
        })
        .map(|e| string_of(e, "work_item_id"))
        .collect();
    removed.sort_unstable();
    let totals = report.get("totals").unwrap_or(&Value::None);
    let total = |key| int(number_of(totals, key));
    let with_folder = finished
        .iter()
        .filter(|e| flag(e, "review_folder", "present"));
    let removing = report.get("removing");
    dict([
        ("finished", int(finished.len() as u64)),
        ("with_review_folder", int(with_folder.count() as u64)),
        (
            "archived_and_removed",
            Value::List(removed.into_iter().map(str).collect()),
        ),
        ("finished_folder_bytes", total("finished_folder_bytes")),
        ("archive_store", total("archives")),
        ("prunable_archives", total("prunable")),
        (
            "interrupted_removals",
            removing.cloned().unwrap_or(Value::None),
        ),
    ])
}

/// What differs between the documents.
struct Body {
    evaluation: &'static str,
    not_evaluated: Option<(String, String)>,
    alerts: Vec<Value>,
    snapshot: Value,
    complete: Value,
}

impl Body {
    fn empty(evaluation: &'static str, not_evaluated: Option<(String, String)>) -> Body {
        Body {
            evaluation,
            not_evaluated,
            alerts: Vec::new(),
            snapshot: Value::None,
            complete: Value::None,
        }
    }
}

fn build(
    paths: &Paths,
    target: &Path,
    version: &Value,
    found: &ra::Assessment,
) -> Result<Body, WorkflowError> {
    if !ra::alerting(&found.state) {
        return Ok(Body::empty(NOT_APPLICABLE, None));
    }
    let report = match (&found.not_evaluated, &found.report) {
        (Some(NotAvailable { cause, step }), _) => {
            let reason = (cause.clone(), paths.step(target, step));
            return Ok(Body::empty(NOT_EVALUATED, Some(reason)));
        }
        (None, report) => report.as_ref().unwrap_or(&Value::None),
    };
    let alerts = found
        .results
        .iter()
        .map(|result| alert(paths, result, report, version))
        .collect::<Result<_, _>>()?;
    let any = |status| found.results.iter().any(|r| r.status == status);
    // As the text: an incomplete report with no rule reached.
    let (evaluation, not_evaluated) = if any(Status::Unknown) && !any(Status::Reached) {
        let reason = (ra::CAUSE_INCOMPLETE.to_owned(), STEP_INCOMPLETE.to_owned());
        (NOT_EVALUATED, Some(reason))
    } else {
        (EVALUATED, None)
    };
    Ok(Body {
        evaluation,
        not_evaluated,
        alerts,
        snapshot: snapshot(report),
        complete: Value::Bool(!ra::incomplete(report)),
    })
}

/// The alert's document. The arguments are those of [`ra::assess`]. One boundary: an exception
/// while it is built gives a `not_evaluated` document that names its class.
pub fn document(
    target: &Path,
    version: &Value,
    script_state: impl FnOnce() -> Result<ScriptState, Failure>,
    outcome: impl FnOnce() -> Result<Outcome, Failure>,
) -> Result<Document, Failure> {
    let found = ra::assess(target, script_state, outcome)?;
    let paths = Paths::of(target, &found)?;
    let body = match build(&paths, target, version, &found).map_err(Failure::from) {
        Ok(body) => body,
        Err(Failure::Exception(class)) => {
            if ra::alerting(&found.state) {
                let reason = (class.to_owned(), STEP_RUN_DIRECTLY.to_owned());
                Body::empty(NOT_EVALUATED, Some(reason))
            } else {
                Body::empty(NOT_APPLICABLE, None)
            }
        }
        Err(passed) => return Err(passed),
    };
    let not_evaluated = body.not_evaluated.map_or(Value::None, |(cause, next)| {
        dict([("cause", str(&cause)), ("next", str(&next))])
    });
    let value = dict([
        ("kind", str(KIND)),
        ("schema_version", Value::int(SCHEMA_VERSION)),
        ("repo", str(&paths.repo)),
        ("policy", policy(&found.state)),
        ("evaluation", str(body.evaluation)),
        ("not_evaluated", not_evaluated),
        ("report_complete", body.complete),
        ("alerts", Value::List(body.alerts)),
        ("snapshot", body.snapshot),
    ]);
    Ok(Document {
        value,
        mark: paths.mark,
    })
}
