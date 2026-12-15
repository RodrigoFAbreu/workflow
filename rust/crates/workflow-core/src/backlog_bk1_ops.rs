//! Parity shim for the BK1 function cases.
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::backlog::{self, BacklogInput};
use crate::errors::{Attr, WorkflowError};
use crate::parity_ops::{bad, Args, BadRequest, Frame};

fn units(value: &Value) -> Result<Vec<u32>, BadRequest> {
    let Some(points) = value.as_array() else {
        return bad("points must be a list of Unicode code points");
    };
    points
        .iter()
        .map(|n| {
            n.as_u64()
                .filter(|n| *n <= 0x10ffff)
                .map(|n| n as u32)
                .ok_or_else(|| BadRequest("expected a Unicode code point".into()))
        })
        .collect()
}

fn error_frame(error: WorkflowError, attributes: bool) -> Frame {
    if !attributes || !matches!(error.class(), "BacklogError" | "BacklogFormatError") {
        return Frame::Exception(error.frame_text());
    }
    let mut attrs = Map::new();
    for key in ["line", "what", "code", "message", "next_step", "violations"] {
        let value = match error.attr(key) {
            Some(Attr::Str(s)) => s.clone().into(),
            Some(Attr::Json(v)) => v.clone(),
            _ => continue,
        };
        attrs.insert(key.into(), value);
    }
    Frame::Json(json!({"class": error.class(), "str": error.message(), "attrs": attrs}))
}

pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let args = Args { op, args, kwargs };
    let attributes = args
        .opt(usize::MAX, "attributes")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let result = match op {
        "bk1.parse" => {
            let input = args.raw(0, "input")?;
            let parsed = if let Some(text) = input.as_str() {
                backlog::parse_backlog(text)
            } else if let Some(points) = input.get("points") {
                backlog::parse_backlog_code_points(&units(points)?)
            } else if let Some(repeat) = input.get("repeat") {
                let pattern = repeat[0]
                    .as_str()
                    .ok_or_else(|| BadRequest("repeat needs a pattern".into()))?;
                let count = repeat[1]
                    .as_u64()
                    .filter(|n| *n <= 300_000)
                    .ok_or_else(|| BadRequest("repeat needs a count".into()))?;
                let text = pattern.repeat(count as usize);
                backlog::parse_backlog(&text)
            } else {
                backlog::parse_backlog_bytes(&args.bytes(0, "input")?)
            };
            parsed.map(|p| Frame::Json(json!(p))).map_err(Into::into)
        }
        "bk1.path" => {
            let root = Path::new(args.string(0, "root")?);
            let rel = args.raw(1, "rel")?.as_str();
            let problem = if args.opt(usize::MAX, "unlisted") == Some(&Value::Bool(true)) {
                std::thread::spawn(|| {
                    // Linux exposes non-leader thread IDs to lstat but omits them from readdir.
                    let link = std::fs::read_link("/proc/thread-self").expect("read thread-self");
                    let tid = link
                        .file_name()
                        .and_then(|n| n.to_str())
                        .expect("thread ID");
                    backlog::path_problem(Path::new("/proc"), Some(tid))
                        .map(|problem| problem.replace(tid, "<tid>"))
                })
                .join()
                .expect("probe thread")
            } else {
                backlog::path_problem(root, rel)
            };
            // The lexical refusals precede lstat. A NUL in the root reaches
            // Python's lstat only when none of those refusals applied.
            if args.opt(usize::MAX, "unlisted") != Some(&Value::Bool(true))
                && root.as_os_str().as_encoded_bytes().contains(&0)
                && problem
                    .as_deref()
                    .is_some_and(|p| p.starts_with("the path cannot be inspected ("))
            {
                Ok(Frame::Exception(
                    "ValueError: lstat: embedded null character in path".into(),
                ))
            } else {
                Ok(problem.map_or(Frame::Json(Value::Null), Frame::Str))
            }
        }
        "bk1.validate" => backlog::validate_backlog(
            args.raw(0, "data")?,
            args.raw(1, "lines")?,
            Path::new(args.optional_string(2, "root")?.unwrap_or(".")),
        )
        .map(|()| Frame::Json(Value::Null)),
        "bk1.parse_and_validate" => {
            let input = args.raw(0, "input")?;
            let root = Path::new(args.optional_string(1, "root")?.unwrap_or("."));
            let file = args
                .optional_string(2, "file")?
                .unwrap_or("the backlog file");
            let parsed = if let Some(text) = input.as_str() {
                backlog::parse_and_validate(BacklogInput::Text(text), root, file)
            } else if let Some(points) = input.get("points") {
                backlog::parse_and_validate(BacklogInput::CodePoints(&units(points)?), root, file)
            } else {
                backlog::parse_and_validate(
                    BacklogInput::Bytes(&args.bytes(0, "input")?),
                    root,
                    file,
                )
            };
            parsed.map(|p| Frame::Json(json!(p)))
        }
        "bk1.select" => backlog::select_next(args.raw(0, "data")?).map(Frame::Json),
        "bk1.edit" => {
            let text = args.string(0, "text")?;
            let supplied = args.opt(usize::MAX, "parsed");
            let parsed = match supplied {
                Some(parsed) if !parsed.is_null() => Ok((parsed[0].clone(), parsed[1].clone())),
                _ => backlog::parse_backlog(text),
            };
            match parsed {
                Ok((data, lines)) => backlog::set_status_text(
                    text,
                    &data,
                    &lines,
                    args.string(1, "id")?,
                    args.string(2, "status")?,
                    args.optional_string(3, "release")?,
                )
                .map(Frame::Str),
                Err(error) => Err(error.into()),
            }
        }
        "bk1.roadmap" => backlog::render_roadmap(
            args.raw(0, "data")?,
            args.string(1, "file")?,
            args.string(2, "roadmap")?,
        )
        .map(Frame::Str),
        _ => return Ok(None),
    };
    Ok(Some(
        result.unwrap_or_else(|error| error_frame(error, attributes)),
    ))
}
