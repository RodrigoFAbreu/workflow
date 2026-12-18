//! The parity shim's git ops (port step 4b): one op per ported function, taking
//! the JSON arguments of the Python call and returning the frame
//! `adapters/py_call.py` would print for the Python function.
//!
//! Argument conventions (see `rust/parity/README.md`): a path or bytes
//! argument that JSON cannot carry is an object, `{"path": "<text>"}` (the
//! Python side wraps it in `pathlib.Path`) or `{"b64": "<base64>"}` (bytes).

use std::path::Path;

use serde_json::{Map, Value};

use crate::git::SystemGit;
use crate::git_fingerprint as fp;
use crate::git_state as st;
use crate::json::compact_sorted_bytes;
use crate::trailers::commit_trailers;
use crate::wferr::Error;

/// One framed result.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Bytes(Vec<u8>),
    Str(String),
    Json(Value),
    Exception(String),
}

/// A bad request: the op's arguments do not have the expected shape.
#[derive(Debug)]
pub struct BadRequest(pub String);

pub(crate) fn bad<T>(m: impl Into<String>) -> Result<T, BadRequest> {
    Err(BadRequest(m.into()))
}

pub(crate) struct Args<'a> {
    pub(crate) op: &'a str,
    pub(crate) args: &'a [Value],
    pub(crate) kwargs: &'a Map<String, Value>,
}

impl<'a> Args<'a> {
    pub(crate) fn raw(&self, i: usize, name: &str) -> Result<&'a Value, BadRequest> {
        self.args
            .get(i)
            .or_else(|| self.kwargs.get(name))
            .ok_or_else(|| BadRequest(format!("{}: missing argument {name}", self.op)))
    }

    pub(crate) fn opt(&self, i: usize, name: &str) -> Option<&'a Value> {
        self.args.get(i).or_else(|| self.kwargs.get(name))
    }

    pub(crate) fn string(&self, i: usize, name: &str) -> Result<&'a str, BadRequest> {
        text_of(self.raw(i, name)?)
            .ok_or_else(|| BadRequest(format!("{}: {name} must be a string", self.op)))
    }

    pub(crate) fn strings(&self, i: usize, name: &str) -> Result<Vec<&'a str>, BadRequest> {
        match self.raw(i, name)? {
            Value::Array(a) => a
                .iter()
                .map(|v| {
                    v.as_str()
                        .ok_or_else(|| BadRequest(format!("{}: {name} must hold strings", self.op)))
                })
                .collect(),
            _ => bad(format!("{}: {name} must be a list", self.op)),
        }
    }

    pub(crate) fn bytes(&self, i: usize, name: &str) -> Result<Vec<u8>, BadRequest> {
        match self.raw(i, name)? {
            Value::Object(m) => match m.get("b64").and_then(Value::as_str) {
                Some(b) => {
                    decode_b64(b).ok_or_else(|| BadRequest(format!("{}: bad base64", self.op)))
                }
                None => bad(format!("{}: {name} must be {{\"b64\": ...}}", self.op)),
            },
            _ => bad(format!("{}: {name} must be {{\"b64\": ...}}", self.op)),
        }
    }

    pub(crate) fn boolean(&self, i: usize, name: &str) -> Result<bool, BadRequest> {
        self.raw(i, name)?
            .as_bool()
            .ok_or_else(|| BadRequest(format!("{}: {name} must be a bool", self.op)))
    }

    pub(crate) fn optional_string(
        &self,
        i: usize,
        name: &str,
    ) -> Result<Option<&'a str>, BadRequest> {
        match self.opt(i, name) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => text_of(v)
                .map(Some)
                .ok_or_else(|| BadRequest(format!("{}: {name} must be a string or null", self.op))),
        }
    }
}

fn text_of(v: &Value) -> Option<&str> {
    match v {
        Value::String(s) => Some(s),
        Value::Object(m) => m.get("path").and_then(Value::as_str),
        _ => None,
    }
}

fn decode_b64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for c in s.bytes().filter(|&c| c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

pub(crate) fn frame<T>(r: Result<T, Error>, ok: impl FnOnce(T) -> Frame) -> Frame {
    match r {
        Ok(v) => ok(v),
        Err(e) => Frame::Exception(format!("{}: {}", e.class_name(), e.message())),
    }
}

pub(crate) fn null(_: ()) -> Frame {
    Frame::Json(Value::Null)
}

fn pair((outcome, detail): (String, Value)) -> Frame {
    Frame::Json(Value::Array(vec![Value::String(outcome), detail]))
}

/// Runs one op. `Ok(None)` is an unknown op.
pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let git = SystemGit::default();
    let a = Args { op, args, kwargs };
    let root = |i| a.string(i, "repo_root");
    let f = match op {
        "git.commit_trailers" => {
            let r = commit_trailers(&git, Path::new(root(0)?), a.string(1, "commit")?);
            frame(r, |t| {
                let mut m = Map::new();
                for (k, v) in t.iter() {
                    m.insert(k.to_owned(), Value::String(v.to_owned()));
                }
                Frame::Json(Value::Object(m))
            })
        }
        "git.is_ancestor" => frame(
            st::is_ancestor(
                &git,
                Path::new(root(0)?),
                a.string(1, "ancestor")?,
                a.string(2, "descendant")?,
            ),
            |b| Frame::Json(Value::Bool(b)),
        ),
        "git.read_committed_bytes" => frame(
            st::read_committed_bytes(
                &git,
                Path::new(root(0)?),
                a.string(1, "commit")?,
                a.string(2, "rel_path")?,
            ),
            Frame::Bytes,
        ),
        "git.verify_staged_blob_sha256" => frame(
            st::verify_staged_blob_sha256(
                &git,
                Path::new(root(0)?),
                a.string(1, "rel_path")?,
                a.string(2, "expected_sha256")?,
            ),
            null,
        ),
        "git.pin_plan_approval_state_blob" => {
            let state_path = a
                .optional_string(2, "state_path")?
                .unwrap_or(st::DEFAULT_STATE_PATH);
            frame(
                st::pin_plan_approval_state_blob(
                    &git,
                    Path::new(root(0)?),
                    &a.bytes(1, "expected_state_bytes")?,
                    state_path,
                ),
                Frame::Str,
            )
        }
        "git.verify_staged_plan_approval_state_blob" => {
            let state_path = a
                .optional_string(2, "state_path")?
                .unwrap_or(st::DEFAULT_STATE_PATH);
            frame(
                st::verify_staged_plan_approval_state_blob(
                    &git,
                    Path::new(root(0)?),
                    a.string(1, "expected_sha256")?,
                    state_path,
                ),
                null,
            )
        }
        "git.checkpoint_status_at_commit" => frame(
            st::checkpoint_status_at_commit(
                &git,
                Path::new(root(0)?),
                a.string(1, "commit")?,
                a.string(2, "work_item_id")?,
                a.string(3, "checkpoint_id")?,
                a.string(4, "state_rel_path")?,
            ),
            pair,
        ),
        "git.identity_query_at_commit" => frame(
            st::identity_query_at_commit(
                &git,
                Path::new(root(0)?),
                a.string(1, "commit")?,
                a.string(2, "state_rel_path")?,
                a.string(3, "work_item_id")?,
                a.optional_string(4, "checkpoint_id")?,
            ),
            pair,
        ),
        "git.checkpoint_entry_at" => frame(
            st::checkpoint_entry_at(
                &git,
                Path::new(root(0)?),
                a.string(1, "commit")?,
                a.string(2, "work_item_id")?,
                a.string(3, "checkpoint_id")?,
                a.boolean(4, "required")?,
            ),
            |v| Frame::Json(v.unwrap_or(Value::Null)),
        ),
        "git.assert_no_commit_past_start" => {
            let baseline = match a.raw(4, "baseline")? {
                Value::Null => None,
                v => Some(v),
            };
            frame(
                st::assert_no_commit_past_start(
                    &git,
                    Path::new(root(0)?),
                    a.string(1, "work_item_id")?,
                    a.string(2, "checkpoint_id")?,
                    a.raw(3, "start_commit")?,
                    baseline,
                ),
                null,
            )
        }
        "git.git_probe" => frame(
            st::git_probe(&git, Path::new(a.string(0, "cwd")?), &a.strings(1, "args")?),
            |o| {
                let mut m = Map::new();
                m.insert("returncode".into(), Value::from(o.status));
                m.insert(
                    "stdout".into(),
                    Value::String(String::from_utf8_lossy(&o.stdout).into_owned()),
                );
                m.insert(
                    "stderr".into(),
                    Value::String(String::from_utf8_lossy(&o.stderr).into_owned()),
                );
                Frame::Json(Value::Object(m))
            },
        ),
        "git.hardened_run" => frame(
            st::hardened_run_text(&git, &a.strings(0, "args")?, Path::new(a.string(1, "cwd")?)),
            Frame::Str,
        ),
        "git.hardened_run_bytes" => frame(
            st::hardened_run_bytes(&git, &a.strings(0, "args")?, Path::new(a.string(1, "cwd")?)),
            Frame::Bytes,
        ),
        "git.blob_exists_at_commit" => frame(
            st::blob_exists_at_commit(
                &git,
                Path::new(root(0)?),
                a.string(1, "commit")?,
                a.string(2, "path")?,
            ),
            |b| Frame::Json(Value::Bool(b)),
        ),
        "git.read_json_at_commit_or_empty" => frame(
            st::read_json_at_commit_or_empty(
                &git,
                Path::new(root(0)?),
                a.string(1, "commit")?,
                a.string(2, "rel_path")?,
            ),
            Frame::Json,
        ),
        "git.absent_stored_pr_head" => frame(
            st::absent_stored_pr_head(&git, Path::new(root(0)?), a.raw(1, "work_item")?),
            |h| h.map_or(Frame::Json(Value::Null), Frame::Str),
        ),
        "git.stage_scoped_state" => {
            let scope = match a.raw(1, "scope")? {
                Value::String(s) => st::Scope::WorkItem(s.clone()),
                Value::Array(items) => st::Scope::TopLevel(
                    items
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect(),
                ),
                _ => return bad("git.stage_scoped_state: scope must be a string or a list"),
            };
            frame(
                st::stage_scoped_state(&git, Path::new(root(0)?), &scope),
                |b| Frame::Json(Value::Bool(b)),
            )
        }
        "git.hash_object" => frame(
            st::hash_object(&git, Path::new(root(0)?), &a.bytes(1, "data")?),
            Frame::Str,
        ),
        "git.resolve_base" => frame(
            fp::resolve_base(&git, Path::new(root(0)?), a.string(1, "base")?),
            Frame::Str,
        ),
        "git.fingerprint_hash_object" => frame(
            fp::hash_object(&git, Path::new(root(0)?), a.string(1, "rel_path")?),
            Frame::Str,
        ),
        "git.core_file_mode_enabled" => {
            frame(fp::core_file_mode_enabled(&git, Path::new(root(0)?)), |b| {
                Frame::Json(Value::Bool(b))
            })
        }
        "git.read_bytes_at_source" => frame(
            fp::read_bytes_at_source(
                &git,
                Path::new(root(0)?),
                a.string(1, "rel_path")?,
                a.optional_string(2, "at_commit")?,
            ),
            Frame::Bytes,
        ),
        "git.path_exists_at_source" => frame(
            fp::path_exists_at_source(
                &git,
                Path::new(root(0)?),
                a.string(1, "rel_path")?,
                a.optional_string(2, "at_commit")?,
            ),
            |b| Frame::Json(Value::Bool(b)),
        ),
        "git.validate_plan_stage_metadata_path" => frame(
            fp::validate_plan_stage_metadata_path(
                &git,
                Path::new(root(0)?),
                a.string(1, "field_name")?,
                a.string(2, "value")?,
                a.optional_string(3, "at_commit")?,
            ),
            null,
        ),
        "git.snapshot_commit" => frame(
            fp::snapshot_commit(
                &git,
                Path::new(root(0)?),
                a.string(1, "commit")?,
                a.string(2, "rel_path")?,
            ),
            Frame::Json,
        ),
        "git.pinned_git_diff" => {
            let prefixes = match a.opt(2, "prefixes") {
                None => ("a/", "b/"),
                Some(Value::Array(p)) if p.len() == 2 => match (p[0].as_str(), p[1].as_str()) {
                    (Some(x), Some(y)) => (x, y),
                    _ => return bad("git.pinned_git_diff: prefixes must be two strings"),
                },
                Some(_) => return bad("git.pinned_git_diff: prefixes must be two strings"),
            };
            frame(
                fp::pinned_git_diff(
                    &git,
                    &a.strings(0, "args")?,
                    Path::new(a.string(1, "cwd")?),
                    prefixes,
                ),
                Frame::Bytes,
            )
        }
        _ if op.starts_with("bk1.") => return crate::backlog_bk1_ops::dispatch(op, args, kwargs),
        _ if op.starts_with("rt1.") => {
            return crate::retention_rt1_ops::dispatch(op, args, kwargs).map_err(BadRequest)
        }
        _ if op.starts_with("bk2.") => return crate::backlog_bk2_ops::dispatch(op, args, kwargs),
        "rt3.main" => return crate::retention_rt3_ops::dispatch(args).map_err(BadRequest),
        _ if op.starts_with("rt2.") => return crate::retention_rt2_ops::dispatch(op, args, kwargs),
        _ if op.starts_with("rt1.") => {
            return crate::retention_rt1_ops::dispatch(op, args, kwargs).map_err(BadRequest)
        }
        _ if op.starts_with("fg2.") => {
            return crate::fingerprint_changes_ops::dispatch(op, args, kwargs);
        }
        _ => {
            // step 2c-alpha's ops, then the Controller lane's step 5 ops
            if let Some(f) = crate::fingerprint_fg1_ops::dispatch(op, args, kwargs)? {
                return Ok(Some(f));
            }
            return match crate::fingerprint_git_ops::dispatch(op, args, kwargs)? {
                Some(f) => Ok(Some(f)),
                None => crate::git_transitions_ops::dispatch(op, args, kwargs),
            };
        }
    };
    Ok(Some(f))
}

/// The bytes a JSON frame carries: compact, sorted keys (`json.dumps(sort_keys=True, separators)`).
pub fn json_frame_bytes(v: &Value) -> Result<Vec<u8>, crate::json::JsonError> {
    compact_sorted_bytes(v)
}

#[cfg(test)]
mod tests {
    use super::decode_b64;

    #[test]
    fn base64_decodes() {
        assert_eq!(decode_b64("AAEC/w==").unwrap(), vec![0, 1, 2, 255]);
        assert_eq!(decode_b64("aGk=").unwrap(), b"hi");
        assert_eq!(decode_b64("").unwrap(), b"");
    }
}
