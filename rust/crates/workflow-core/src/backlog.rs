//! Parser, validation, selection and text generation for Workflow's backlog.
//!
//! Data and source locations use the Python dictionary representation. The
//! parser supplies both; selection and rendering expect the schema's fields.
mod parser;
mod validate;

use std::fmt;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use serde_json::{json, Value};

use crate::errors::{Attr, WorkflowError};
use crate::pyfmt::ops::{py_get, py_iter, py_sort_by_key, py_subscript as required, PyDict};
use crate::pyfmt::posixpath;
use crate::pyfmt::{py_eq, py_str_value, py_truthy};

pub use crate::pure_state::backlog_decl::path_problem;
pub use parser::{parse_backlog, parse_backlog_bytes, parse_backlog_code_points};
pub use validate::validate_backlog;

pub type ParsedBacklog = (Value, Value);
pub type Violation = (usize, String);

const STATUSES: [&str; 4] = ["idea", "next", "in-progress", "done"];
const MAX_SHOWN: usize = 10;
const NEXT_CHECK: &str = "fix those lines as `docs/ai-workflow/BACKLOG_FILE.md` says, then run `python3 scripts/workflow_backlog.py check`";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklogError {
    pub code: String,
    pub message: String,
    pub next_step: String,
    pub violations: Vec<Violation>,
}

impl BacklogError {
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        next_step: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            next_step: next_step.into(),
            violations: Vec::new(),
        }
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self::new("backlog_invalid", message, NEXT_CHECK)
    }

    fn from_violations(violations: Vec<Violation>, file: Option<&str>) -> Self {
        let mut message = violations
            .iter()
            .take(MAX_SHOWN)
            .map(|(line, what)| match file {
                Some(file) => format!("{file}:{line}: {what}"),
                None => format!("line {line}: {what}"),
            })
            .collect::<Vec<_>>()
            .join("\n");
        if violations.len() > MAX_SHOWN {
            message.push_str(&format!("\n... and {} more", violations.len() - MAX_SHOWN));
        }
        Self {
            violations,
            ..Self::invalid(message)
        }
    }
}

impl fmt::Display for BacklogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BacklogError {}

impl From<BacklogError> for WorkflowError {
    fn from(error: BacklogError) -> Self {
        let mut result = Self::stdlib("BacklogError", error.message.clone());
        result.set_attr("code", Attr::Str(error.code));
        result.set_attr("message", Attr::Str(error.message));
        result.set_attr("next_step", Attr::Str(error.next_step));
        result.set_attr("violations", Attr::Json(json!(error.violations)));
        result
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklogFormatError {
    pub line: usize,
    pub what: String,
}

impl BacklogFormatError {
    fn new(line: usize, what: impl Into<String>) -> Self {
        Self {
            line,
            what: what.into(),
        }
    }
}

impl fmt::Display for BacklogFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.what)
    }
}

impl std::error::Error for BacklogFormatError {}

impl From<BacklogFormatError> for WorkflowError {
    fn from(error: BacklogFormatError) -> Self {
        let mut result = Self::stdlib("BacklogFormatError", error.to_string());
        result.set_attr("line", Attr::Json(json!(error.line)));
        result.set_attr("what", Attr::Str(error.what));
        result
    }
}

pub enum BacklogInput<'a> {
    Bytes(&'a [u8]),
    Text(&'a str),
    CodePoints(&'a [u32]),
}

pub fn parse_and_validate(
    input: BacklogInput<'_>,
    root: &Path,
    file: &str,
) -> Result<ParsedBacklog, WorkflowError> {
    let (data, lines) = match input {
        BacklogInput::Bytes(raw) => parse_backlog_bytes(raw),
        BacklogInput::Text(text) => parse_backlog(text),
        BacklogInput::CodePoints(points) => parse_backlog_code_points(points),
    }
    .map_err(|error| BacklogError::from_violations(vec![(error.line, error.what)], Some(file)))?;
    let found = validate::violations(&data, &lines, root)?;
    if !found.is_empty() {
        return Err(BacklogError::from_violations(found, Some(file)).into());
    }
    Ok((data, lines))
}

fn matches_name(s: &str, max: usize, first: fn(u8) -> bool, rest: fn(u8) -> bool) -> bool {
    // Python re's `$` also matches just before a final LF.
    let s = s.strip_suffix('\n').unwrap_or(s);
    let mut bytes = s.bytes();
    s.len() <= max && bytes.next().is_some_and(first) && bytes.all(rest)
}

pub(crate) fn valid_release(release: &str) -> bool {
    matches_name(
        release,
        40,
        |b| b.is_ascii_alphanumeric(),
        |b| b.is_ascii_alphanumeric() || b"._+-".contains(&b),
    )
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn ordered_items(data: &Value) -> Result<Vec<&Value>, WorkflowError> {
    let items = array(required(data, "items")?);
    let keyed = items
        .iter()
        .map(|item| Ok((required(item, "order")?.clone(), item)))
        .collect::<Result<Vec<_>, WorkflowError>>()?;
    Ok(py_sort_by_key(keyed)?
        .into_iter()
        .map(|(_, item)| item)
        .collect())
}

fn status_of(data: &Value) -> Result<PyDict<&Value>, WorkflowError> {
    let mut status = PyDict::new();
    for item in array(required(data, "items")?) {
        status.insert(required(item, "id")?, required(item, "status")?)?;
    }
    Ok(status)
}

fn dependencies(item: &Value) -> Result<Vec<Value>, WorkflowError> {
    py_get(item, "depends_on")?
        .map(py_iter)
        .unwrap_or_else(|| Ok(Vec::new()))
}

fn waiting_on(item: &Value, status: &PyDict<&Value>) -> Result<Vec<Value>, WorkflowError> {
    let mut waiting = Vec::new();
    for dep in dependencies(item)? {
        if status.get(&dep)?.and_then(|v| v.as_str()) != Some("done") {
            waiting.push(dep);
        }
    }
    Ok(waiting)
}

fn comma_separated(values: &[Value]) -> Result<String, WorkflowError> {
    let parts = values
        .iter()
        .enumerate()
        .map(|(index, part)| {
            part.as_str().ok_or_else(|| {
                WorkflowError::builtin(
                    "TypeError",
                    format!(
                        "sequence item {index}: expected str instance, {} found",
                        crate::pyfmt::py_type_name(part)
                    ),
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(parts.join(", "))
}

fn summary(item: &Value) -> Result<Value, WorkflowError> {
    Ok(json!({
        "id": required(item, "id")?,
        "title": required(item, "title")?,
        "status": required(item, "status")?,
        "order": required(item, "order")?,
        "depends_on": dependencies(item)?,
        "size": item["size"],
        "detail": item["detail"],
    }))
}

pub fn select_next(data: &Value) -> Result<Value, WorkflowError> {
    let status = status_of(data)?;
    let ordered = ordered_items(data)?;
    let mut ready_progress = Vec::new();
    let mut warnings = Vec::new();
    for item in ordered
        .iter()
        .copied()
        .filter(|item| item["status"] == "in-progress")
    {
        let waiting = waiting_on(item, &status)?;
        if waiting.is_empty() {
            ready_progress.push(item);
        } else {
            warnings.push(format!(
                "`{}` is in-progress but waits for {}",
                py_str_value(&item["id"]),
                comma_separated(&waiting)?
            ));
        }
    }

    let mut also = Vec::new();
    let chosen = if let Some((first, rest)) = ready_progress.split_first() {
        also.extend(rest.iter().map(|item| &item["id"]));
        Some(*first)
    } else {
        let mut ready_next = Vec::new();
        for item in ordered
            .iter()
            .copied()
            .filter(|item| item["status"] == "next")
        {
            if waiting_on(item, &status)?.is_empty() {
                ready_next.push(item);
            }
        }
        ready_next.first().copied()
    };
    if let Some(item) = chosen {
        return Ok(json!({"item": summary(item)?, "also_in_progress": also, "warnings": warnings}));
    }

    let waiting = ordered
        .iter()
        .copied()
        .filter(|item| matches!(item["status"].as_str(), Some("next" | "in-progress")))
        .map(|item| {
            Ok(format!(
                "`{}` waits for {}",
                py_str_value(&item["id"]),
                comma_separated(&waiting_on(item, &status)?)?
            ))
        })
        .collect::<Result<Vec<_>, WorkflowError>>()?;
    let message = if waiting.is_empty() {
        "no item is `next` or `in-progress`".into()
    } else {
        format!(
            "every `next` or `in-progress` item is waiting: {}",
            waiting.join("; ")
        )
    };
    Err(BacklogError::new(
        "no_ready_item",
        message,
        "set an item to `next`, or finish what it waits for, then run `/milestone-plan` again",
    )
    .into())
}

fn value_span(row: &str, key: &str) -> Result<std::ops::Range<usize>, WorkflowError> {
    let start = row
        .find(&format!("{key}: "))
        .ok_or_else(|| WorkflowError::builtin("ValueError", "substring not found"))?
        + key.len()
        + 2;
    let tail = &row[start..];
    if tail.is_empty() {
        return Err(WorkflowError::builtin(
            "IndexError",
            "string index out of range",
        ));
    }
    let end = if tail.starts_with(['"', '\'']) {
        parser::scan_quoted(row, start, 0)?.1
    } else {
        start + tail.find(" #").unwrap_or(tail.len())
    };
    Ok(start..end)
}

fn edit_value(
    rows: &mut [String],
    line: &Value,
    key: &str,
    value: &str,
) -> Result<(), WorkflowError> {
    let n = parser::line_number(line).wrapping_sub(1);
    let row = rows
        .get_mut(n)
        .ok_or_else(|| WorkflowError::builtin("IndexError", "list index out of range"))?;
    let span = value_span(row, key)?;
    row.replace_range(span, value);
    Ok(())
}

pub fn set_status_text(
    text: &str,
    data: &Value,
    lines: &Value,
    item_id: &str,
    status: &str,
    release: Option<&str>,
) -> Result<String, WorkflowError> {
    let mut index = None;
    for (i, item) in array(required(data, "items")?).iter().enumerate() {
        if required(item, "id")? == item_id {
            index = Some(i);
            break;
        }
    }
    let Some(index) = index else {
        return Err(BacklogError::new(
            "item_unknown",
            format!("`{item_id}` is not an item of the backlog file"),
            "add an item with that id and status `in-progress`",
        )
        .into());
    };
    if !STATUSES.contains(&status) {
        return Err(BacklogError::invalid(format!("`{status}` is not a status")).into());
    }
    if release.is_some_and(|release| status != "done" || !valid_release(release)) {
        return Err(BacklogError::invalid("`release` is only allowed on a `done` item and must match [A-Za-z0-9][A-Za-z0-9._+-]{0,39}").into());
    }
    let item = &data["items"][index];
    let il = array(required(lines, "item")?)
        .get(index)
        .ok_or_else(|| WorkflowError::builtin("IndexError", "list index out of range"))?;
    if status != "done" && item.get("release").is_some() {
        return Err(BacklogError::invalid(format!(
            "`{item_id}` has a `release`, which only a `done` item may carry"
        ))
        .into());
    }
    let change_status = required(item, "status")? != status;
    let change_release = release.filter(|release| item["release"] != *release);
    if !change_status && change_release.is_none() {
        return Ok(text.to_owned());
    }

    let mut expected = data.clone();
    expected["items"][index]["status"] = status.into();
    let mut rows: Vec<_> = text.split('\n').map(str::to_owned).collect();
    if change_status {
        edit_value(&mut rows, required(il, "status")?, "status", status)?;
    }
    if let Some(release) = change_release {
        expected["items"][index]["release"] = release.into();
        if let Some(n) = il.get("release") {
            edit_value(&mut rows, n, "release", &format!("\"{release}\""))?;
        } else {
            let at = parser::line_number(required(il, "status")?).min(rows.len());
            rows.insert(at, format!("    release: \"{release}\""));
        }
    }
    let new_text = rows.join("\n");
    let (reparsed, _) = parse_backlog(&new_text).map_err(|error| {
        BacklogError::invalid(format!(
            "the edit would break the file at line {}: {}",
            error.line, error.what
        ))
    })?;
    if !py_eq(&reparsed, &expected) {
        return Err(BacklogError::invalid(
            "the edit would change more than `status` and `release`",
        )
        .into());
    }
    Ok(new_text)
}

fn escape_title(title: &str) -> String {
    let mut out = String::new();
    for ch in title.chars() {
        if "\\|[]<>`".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn string(value: &Value) -> Result<&str, WorkflowError> {
    value.as_str().ok_or_else(|| {
        WorkflowError::builtin(
            "TypeError",
            format!("expected str, got {}", crate::pyfmt::py_type_name(value)),
        )
    })
}

fn relative_detail(detail: &str, page_dir: &[u8]) -> Result<String, WorkflowError> {
    let absolute = |path: &[u8]| -> Result<Vec<u8>, WorkflowError> {
        if path.starts_with(b"/") {
            return Ok(posixpath::normpath(path));
        }
        let cwd = std::env::current_dir()
            .map_err(|error| crate::pyfmt::os::oserror(&error, None, None))?;
        Ok(posixpath::normpath(&posixpath::join(
            cwd.as_os_str().as_bytes(),
            &[path],
        )))
    };
    let detail = absolute(detail.as_bytes())?;
    let dir = absolute(page_dir)?;
    let components = |path: &[u8]| {
        path.split(|&b| b == b'/')
            .filter(|part| !part.is_empty())
            .map(<[u8]>::to_vec)
            .collect::<Vec<_>>()
    };
    let detail = components(&detail);
    let dir = components(&dir);
    let shared = detail.iter().zip(&dir).take_while(|(a, b)| a == b).count();
    let parts = std::iter::repeat_n(b"..".as_slice(), dir.len() - shared)
        .chain(detail[shared..].iter().map(Vec::as_slice))
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return Ok(".".into());
    }
    Ok(String::from_utf8_lossy(&parts.join(&b'/')).into_owned())
}

pub fn render_roadmap(data: &Value, file: &str, roadmap: &str) -> Result<String, WorkflowError> {
    if file.contains("-->") || file.contains('\n') {
        return Err(BacklogError::new(
            "declaration_invalid",
            "the backlog `file` path cannot be written into the page's comment",
            "rename the file in the `backlog` key",
        )
        .into());
    }
    let page_dir = posixpath::dirname(roadmap.as_bytes());
    let mut out = format!("# Roadmap\n\n<!-- Generated from {file} by scripts/workflow_backlog.py. Do not edit by hand: edit the backlog file and run `python3 scripts/workflow_backlog.py generate`. -->\n\n| Order | Item | Status | Size | Depends on |\n| --- | --- | --- | --- | --- |\n");
    for item in ordered_items(data)? {
        use std::fmt::Write as _;
        let title = escape_title(string(required(item, "title")?)?);
        let id = py_str_value(required(item, "id")?);
        let cell = if py_truthy(&item["detail"]) {
            let relpath = relative_detail(string(&item["detail"])?, &page_dir)?;
            format!("[{title}]({relpath}) `{id}`")
        } else {
            format!("{title} `{id}`")
        };
        let status = required(item, "status")?;
        let word = match status.as_str() {
            Some("idea") => "Idea".into(),
            Some("next") => "Next".into(),
            Some("in-progress") => "In progress".into(),
            Some("done") if py_truthy(&item["release"]) => {
                format!("Done ({})", py_str_value(&item["release"]))
            }
            Some("done") => "Done".into(),
            _ => {
                return Err(WorkflowError::builtin(
                    "KeyError",
                    crate::pyfmt::py_repr_value(status),
                ))
            }
        };
        let size = if item["size"].is_null() {
            "-".into()
        } else {
            py_str_value(&item["size"])
        };
        let deps = comma_separated(&dependencies(item)?)?;
        let deps = if deps.is_empty() { "-" } else { &deps };
        writeln!(
            out,
            "| {} | {cell} | {word} | {size} | {deps} |",
            py_str_value(&item["order"])
        )
        .expect("writing to a String");
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
