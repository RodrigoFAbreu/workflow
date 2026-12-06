//! Parity-harness shim of `workflow-core` (see `rust/parity/README.md`):
//! reads `{"op", "args", "kwargs"}` on stdin, writes one framed result.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::io::{Read, Write};
use std::process::ExitCode;

use serde_json::Value;

use workflow_core::fingerprint_ops;
use workflow_core::forge_ops;
use workflow_core::gate_policy_ops;
use workflow_core::json::{canonical_state_bytes, compact_sorted_bytes, parse_state, JsonError};
use workflow_core::parity_ops::{dispatch, json_frame_bytes, Frame};
use workflow_core::protocol_ops;
use workflow_core::pure_state_ops;
use workflow_core::pyast_ops;
use workflow_core::state_reader::load_json;

fn frame(tag: &str, payload: &[u8]) -> ExitCode {
    let mut out = std::io::stdout().lock();
    let ok = out.write_all(format!("#{tag}\n").as_bytes()).is_ok()
        && out.write_all(payload).is_ok()
        && out.flush().is_ok();
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    }
}

/// The exception frame text: Python's class name where one exists, else `JsonError`.
fn exception(err: &JsonError) -> ExitCode {
    let class = match err {
        JsonError::IntegerTooLarge(_) | JsonError::IntegerTooLargeToWrite => "ValueError",
        _ => "JsonError",
    };
    frame("exception", format!("{class}: {err}").as_bytes())
}

fn main() -> ExitCode {
    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        eprintln!("workflow-core-parity-shim: cannot read stdin");
        return ExitCode::from(2);
    }
    // The request is read with the state rules (floats and lone surrogates refused).
    let request = match parse_state(&input) {
        Ok(v) => v,
        Err(e) => return exception(&e),
    };
    let op = request.get("op").and_then(|v| v.as_str()).unwrap_or("");
    if op.starts_with("fingerprint.") {
        let args = request
            .get("args")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let kwargs = request
            .get("kwargs")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        return match fingerprint_ops::call(op, &args, &kwargs) {
            Ok(Some(f)) => frame(f.tag, &f.payload),
            Ok(None) => unreachable!("the prefix matched"),
            Err(message) => {
                eprintln!("workflow-core-parity-shim: {op}: {message}");
                ExitCode::from(2)
            }
        };
    }
    if op.starts_with("gate_policy.") {
        let args = request
            .get("args")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let kwargs = request
            .get("kwargs")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        return match gate_policy_ops::call(op, &args, &kwargs) {
            Ok(Some(f)) => frame(f.tag, &f.payload),
            Ok(None) => {
                eprintln!("workflow-core-parity-shim: unknown op {op:?}");
                ExitCode::from(2)
            }
            Err(message) => {
                eprintln!("workflow-core-parity-shim: {op}: {message}");
                ExitCode::from(2)
            }
        };
    }
    if op.starts_with("protocol.") {
        let args = request
            .get("args")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let kwargs = request
            .get("kwargs")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        return match protocol_ops::call(op, &args, &kwargs) {
            Ok(Some(f)) => frame(f.tag, &f.payload),
            Ok(None) => {
                eprintln!("workflow-core-parity-shim: unknown op {op:?}");
                ExitCode::from(2)
            }
            Err(message) => {
                eprintln!("workflow-core-parity-shim: {op}: {message}");
                ExitCode::from(2)
            }
        };
    }
    if op.starts_with("forge.") {
        let args = request
            .get("args")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let kwargs = request
            .get("kwargs")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        return match forge_ops::call(op, &args, &kwargs) {
            Ok(Some(f)) => frame(f.tag, &f.payload),
            Ok(None) => {
                eprintln!("workflow-core-parity-shim: unknown op {op:?}");
                ExitCode::from(2)
            }
            Err(message) => {
                eprintln!("workflow-core-parity-shim: {op}: {message}");
                ExitCode::from(2)
            }
        };
    }
    if op.starts_with("pyast.") {
        let args = request
            .get("args")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let kwargs = request
            .get("kwargs")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        return match pyast_ops::call(op, &args, &kwargs) {
            Ok(Some(f)) => frame(f.tag, &f.payload),
            Ok(None) => unreachable!("the prefix matched"),
            Err(message) => {
                eprintln!("workflow-core-parity-shim: {op}: {message}");
                ExitCode::from(2)
            }
        };
    }
    if op.starts_with("pure_state.") {
        let args = request
            .get("args")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let kwargs = request
            .get("kwargs")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        return match pure_state_ops::call(op, &args, &kwargs) {
            Ok(Some(f)) => frame(f.tag, &f.payload),
            Ok(None) => unreachable!("the prefix matched"),
            Err(message) => {
                eprintln!("workflow-core-parity-shim: {op}: {message}");
                ExitCode::from(2)
            }
        };
    }
    let arg0 = request.get("args").and_then(|a| a.get(0));
    match (op, arg0) {
        ("state.serialize", Some(state)) => match canonical_state_bytes(state) {
            Ok(bytes) => frame("bytes", &bytes),
            Err(e) => exception(&e),
        },
        // `args[0]` is the state as text; it is parsed again, then written compact.
        ("json.parse_state", Some(text)) => {
            let Some(text) = text.as_str() else {
                eprintln!("workflow-core-parity-shim: json.parse_state needs a string argument");
                return ExitCode::from(2);
            };
            match parse_state(text.as_bytes()).and_then(|v| compact_sorted_bytes(&v)) {
                Ok(bytes) => frame("json", &bytes),
                Err(e) => exception(&e),
            }
        }
        // `args[0]` is a path relative to the working directory; `_load_json(Path(p))`.
        ("state.load", Some(path)) => {
            let Some(path) = path.as_str() else {
                eprintln!("workflow-core-parity-shim: state.load needs a string argument");
                return ExitCode::from(2);
            };
            match load_json(std::path::Path::new(path)) {
                Ok(None) => frame("json", b"null"),
                // Like py_call.py: a str result is a `#str` frame, everything else compact JSON.
                Ok(Some(Value::String(text))) => frame("str", text.as_bytes()),
                Ok(Some(v)) => match compact_sorted_bytes(&v) {
                    Ok(bytes) => frame("json", &bytes),
                    Err(e) => exception(&e),
                },
                Err(e) => frame("exception", e.frame_text().as_bytes()),
            }
        }
        _ => {
            let args = request
                .get("args")
                .and_then(|a| a.as_array())
                .cloned()
                .unwrap_or_default();
            let kwargs = request
                .get("kwargs")
                .and_then(|a| a.as_object())
                .cloned()
                .unwrap_or_default();
            match dispatch(op, &args, &kwargs) {
                Ok(Some(Frame::Bytes(b))) => return frame("bytes", &b),
                Ok(Some(Frame::Str(s))) => return frame("str", s.as_bytes()),
                Ok(Some(Frame::Json(v))) => {
                    return match json_frame_bytes(&v) {
                        Ok(b) => frame("json", &b),
                        Err(e) => exception(&e),
                    }
                }
                Ok(Some(Frame::Exception(m))) => return frame("exception", m.as_bytes()),
                Ok(None) => {}
                Err(e) => {
                    eprintln!("workflow-core-parity-shim: {}", e.0);
                    return ExitCode::from(2);
                }
            }
            eprintln!("workflow-core-parity-shim: unknown op or missing args: {op:?}");
            ExitCode::from(2)
        }
    }
}
