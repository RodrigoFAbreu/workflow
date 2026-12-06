//! The parity-harness operations of slices P1 and P2 (`protocol.<function>` ops of
//! `workflow-core-parity-shim`): each takes the JSON `args`/`kwargs` of the Python call, calls
//! the function of `protocol_lookup` or `protocol_helpers` and answers a harness frame. The two
//! row methods are answered through the wrappers `protocol_row_covers` and
//! `protocol_remedy_commands_for` of `rust/parity/adapters/parity_wrappers.py`
//! (`ROWS_BY_ID[row_id].<method>(...)`).
//!
//! Slice P2's wrappers (`protocol_*` in `parity_wrappers.py`) answer a raised `ProtocolError` as
//! the JSON view `{"ProtocolError": {"code", "message", "native", "str"}}`, so its code and
//! `native` are compared too; any other exception is the usual exception frame. An exception
//! given as an argument (`native_of`, `is_workflow_exception`, `code_for_workflow_exception`,
//! `ProtocolError`'s `native`) is a JSON spec: `null`, `{"class", "message"}` (a Workflow or
//! builtin class), `{"called_process": {"returncode", "cmd"}}`, `{"protocol_error": {"code",
//! "message", "native"}}` or `{"attach": <spec>, "attrs": {name: value}}` (attributes set on it).

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::clock::FixedClock;
use crate::errors::{is_workflow_class, Attr};
use crate::exception_table::BUILTIN_EXCEPTION_CLASSES;
use crate::fingerprint_ops::Frame;
use crate::git::{Captured, GitError, SystemGit};
use crate::protocol_helpers::{self as helpers, ProtocolError, Raised};
use crate::protocol_lookup as lookup;
use crate::pure_state_ops::{json_frame, outcome, str_frame, BadArgs, Call};
use crate::pyfmt::{py_path_str, py_str_value};
use crate::wferr::{attach, Error};

/// Run the op `protocol.<name>`; `Ok(None)` when the name is not one of this layer's ops.
pub fn call(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadArgs> {
    let Some(name) = op.strip_prefix("protocol.") else {
        return Ok(None);
    };
    let c = Call { args, kwargs };
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let frame = match name {
        "phase_legal_for_version" => outcome(
            lookup::phase_legal_for_version(
                c.value(a0, "phase")?,
                c.value(a1, "governing_workflow_version")?,
            ),
            |legal| json_frame(&json!(legal)),
        ),
        "edge_is_legal" => outcome(
            lookup::edge_is_legal(
                c.value(a0, "action_id")?,
                c.value(a1, "source")?,
                c.value(a2, "target")?,
                c.value(a3, "version")?,
            ),
            |legal| json_frame(&json!(legal)),
        ),
        "render_action" => outcome(
            lookup::render_action(
                c.value(a0, "action_id")?,
                c.value(a1, "work_item_id")?,
                c.get(None, "arguments").unwrap_or(&Value::Null),
            ),
            |rendered| json_frame(&rendered),
        ),
        "row_covers" => {
            let (row_id, phase, version) = (
                c.value(a0, "row_id")?,
                c.value(a1, "phase")?,
                c.value(a2, "version")?,
            );
            outcome(
                lookup::row_meta(row_id).and_then(|row| lookup::row_covers(row, phase, version)),
                |covers| json_frame(&json!(covers)),
            )
        }
        "remedy_commands_for" => {
            let (row_id, phase, version) = (
                c.value(a0, "row_id")?,
                c.value(a1, "phase")?,
                c.value(a2, "version")?,
            );
            outcome(
                lookup::row_meta(row_id)
                    .and_then(|row| lookup::remedy_commands_for(row, phase, version)),
                |commands| json_frame(&json!(commands)),
            )
        }
        "op_describe" => json_frame(&lookup::op_describe()),
        _ => return call_p2(name, &c),
    };
    Ok(Some(frame))
}

/// The JSON view of a `ProtocolError` (the wrappers' `_protocol_error_view`).
fn protocol_error_view(e: &ProtocolError) -> Value {
    json!({"ProtocolError": {
        "code": e.code,
        "message": e.message,
        "native": helpers::native_of_error(e.native.as_deref()),
        "str": e.to_string(),
    }})
}

/// The frame of a protocol function's outcome: a `ProtocolError` is its view, any other
/// exception the exception frame.
fn raised_outcome<T>(r: Result<T, Raised>, ok: impl FnOnce(T) -> Frame) -> Frame {
    match r {
        Ok(v) => ok(v),
        Err(Raised::Protocol(p)) => json_frame(&protocol_error_view(&p)),
        Err(Raised::Native(e)) => Frame {
            tag: "exception",
            payload: format!("{}: {}", e.class_name(), e.message()).into_bytes(),
        },
    }
}

/// The frame `py_call` writes for a returned value: a `str` is a `#str` frame, anything else JSON.
fn value_frame(v: Value) -> Frame {
    match v {
        Value::String(s) => str_frame(s),
        other => json_frame(&other),
    }
}

fn spec_str<'a>(spec: &'a Value, key: &str) -> Result<&'a str, BadArgs> {
    spec.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("exception spec needs a string {key}"))
}

/// The builtin classes a `{"class", "message"}` spec refuses on both sides: the two wrappers
/// cannot build them alike (`str()` of a `KeyError` is the `repr` of its argument, the Unicode
/// errors' and the `SyntaxError` family's `str()` read attributes `__new__` leaves unset,
/// `BaseExceptionGroup` needs two arguments, and the `subprocess`/`json` classes are not in the
/// Python wrapper's modules). Both answer `LookupError` with the same text.
const SPEC_REFUSED_CLASSES: &[&str] = &[
    "KeyError",
    "UnicodeDecodeError",
    "UnicodeEncodeError",
    "UnicodeTranslateError",
    "SyntaxError",
    "IndentationError",
    "TabError",
    "_IncompleteInputError",
    "BaseExceptionGroup",
    "SubprocessError",
    "CalledProcessError",
    "TimeoutExpired",
    "JSONDecodeError",
];

/// Why a spec builds no exception: a malformed request (the shim exits 2), or a class both
/// wrappers refuse alike (an exception frame `LookupError: ...`).
enum SpecError {
    Bad(BadArgs),
    Refused(String),
}

impl From<String> for SpecError {
    fn from(m: String) -> Self {
        SpecError::Bad(m)
    }
}

impl From<&str> for SpecError {
    fn from(m: &str) -> Self {
        SpecError::Bad(m.to_owned())
    }
}

/// [`exception_of`] for an op: a refused class answers the op with its `LookupError` frame.
macro_rules! spec_arg {
    ($spec:expr) => {
        match exception_of($spec) {
            Ok(exc) => exc,
            Err(SpecError::Bad(m)) => return Err(m),
            Err(SpecError::Refused(m)) => {
                return Ok(Some(Frame {
                    tag: "exception",
                    payload: format!("LookupError: {m}").into_bytes(),
                }))
            }
        }
    };
}

/// The exception a spec names (see the module doc); `None` for `null`.
fn exception_of(spec: &Value) -> Result<Option<Raised>, SpecError> {
    if spec.is_null() {
        return Ok(None);
    }
    if let Some(p) = spec.get("protocol_error") {
        let native = match exception_of(p.get("native").unwrap_or(&Value::Null))? {
            None => None,
            Some(Raised::Native(e)) => Some(e),
            Some(Raised::Protocol(_)) => {
                return Err("a ProtocolError native must not be one".into())
            }
        };
        return Ok(Some(
            ProtocolError::new(spec_str(p, "code")?, spec_str(p, "message")?, native).into(),
        ));
    }
    if let Some(cp) = spec.get("called_process") {
        let returncode = cp
            .get("returncode")
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok())
            .ok_or("called_process needs an integer returncode")?;
        let cmd = cp
            .get("cmd")
            .and_then(Value::as_array)
            .ok_or("called_process needs a cmd list")?
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or("called_process cmd must hold strings")?;
        return Ok(Some(Raised::Native(Error::Git(GitError::CalledProcess {
            returncode,
            cmd,
            stdout: Captured::Text(String::new()),
            stderr: Captured::Text(String::new()),
            positional_output: false,
        }))));
    }
    if let Some(inner) = spec.get("attach") {
        let Some(Raised::Native(mut e)) = exception_of(inner)? else {
            return Err("attach needs a non-protocol exception".into());
        };
        let attrs = spec
            .get("attrs")
            .and_then(Value::as_object)
            .ok_or("attach needs an attrs object")?;
        for (name, value) in attrs {
            // A shim process is short-lived: the attribute names live as long as it does.
            let name: &'static str = Box::leak(name.clone().into_boxed_str());
            e = attach(e, name, Attr::Json(value.clone()));
        }
        return Ok(Some(Raised::Native(e)));
    }
    let class = spec_str(spec, "class")?;
    let message = spec_str(spec, "message")?;
    if SPEC_REFUSED_CLASSES.contains(&class) {
        return Err(SpecError::Refused(format!(
            "exception class {class} is outside the exception-spec domain of the parity wrappers"
        )));
    }
    if is_workflow_class(class) {
        return Ok(Some(Raised::Native(Error::workflow(class, message))));
    }
    let builtin = BUILTIN_EXCEPTION_CLASSES
        .iter()
        .find(|(n, _, _)| *n == class)
        .map(|(n, _, _)| *n)
        .ok_or_else(|| SpecError::Refused(format!("unknown exception class {class}")))?;
    Ok(Some(Raised::Native(Error::builtin(builtin, message))))
}

/// Slice P2's ops (`protocol_helpers`).
fn call_p2(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2) = (Some(0), Some(1), Some(2));
    let git = SystemGit::default();
    // The wrappers pass `Path(repo_root)`: `str(Path(s))` is the directory git runs in.
    let root = |i| c.string(i, "repo_root").map(py_path_str);
    let frame = match name {
        "ProtocolError" => {
            let native = match spec_arg!(c.get(a2, "native").unwrap_or(&Value::Null)) {
                None => None,
                Some(Raised::Native(e)) => Some(e),
                Some(Raised::Protocol(_)) => {
                    return Err("native must not be a ProtocolError".into())
                }
            };
            let e = ProtocolError::new(c.string(a0, "code")?, c.string(a1, "message")?, native);
            json_frame(&protocol_error_view(&e))
        }
        "native_of" => {
            let exc = spec_arg!(c.value(a0, "exc")?);
            json_frame(&helpers::native_of_raised(exc.as_ref()))
        }
        "is_workflow_exception" => {
            let exc = spec_arg!(c.value(a0, "exc")?);
            // `None` is not an `Exception`.
            json_frame(&json!(exc
                .as_ref()
                .is_some_and(helpers::is_workflow_exception)))
        }
        "code_for_workflow_exception" => {
            let exc = spec_arg!(c.value(a0, "exc")?);
            let class = exc.as_ref().map_or("NoneType", Raised::class_name);
            str_frame(helpers::code_for_workflow_exception(class))
        }
        "work_item_of" => raised_outcome(
            helpers::work_item_of(c.value(a0, "state")?, c.value(a1, "work_item_id")?),
            value_frame,
        ),
        "state_identity" => raised_outcome(
            helpers::state_identity(c.value(a0, "work_item_id")?, c.value(a1, "state")?),
            str_frame,
        ),
        "head_commit" => raised_outcome(
            helpers::head_commit(&git, Path::new(&root(a0)?)).map_err(Raised::from),
            |v| value_frame(v.map_or(Value::Null, Value::String)),
        ),
        "basis" => raised_outcome(
            helpers::basis(
                &git,
                Path::new(&root(a0)?),
                c.value(a1, "state")?,
                c.value(a2, "work_item_id")?,
            ),
            value_frame,
        ),
        "_plan_review_round" => outcome(
            helpers::plan_review_round(c.value(a0, "work_item")?),
            value_frame,
        ),
        "_current_review_stage" => value_frame(
            helpers::current_review_stage(c.value(a0, "phase")?, c.value(a1, "gv")?)
                .map_or(Value::Null, |s| json!(s)),
        ),
        "_role_round" => outcome(
            helpers::role_round(
                c.value(a0, "work_item")?,
                c.value(a1, "stage")?,
                c.value(a2, "role")?,
            ),
            value_frame,
        ),
        "_review_round" => outcome(
            helpers::review_round(
                c.value(a0, "work_item")?,
                c.value(a1, "phase")?,
                c.value(a2, "gv")?,
            ),
            value_frame,
        ),
        "_is_hex" => json_frame(&json!(helpers::is_hex(
            c.value(a0, "value")?,
            c.value(a1, "length")?
        ))),
        "_invalid_request" => json_frame(&protocol_error_view(&helpers::invalid_request(
            &py_str_value(c.value(a0, "message")?),
        ))),
        "_check_result_kind" => {
            raised_outcome(helpers::check_result_kind(c.value(a0, "kind")?), |()| {
                json_frame(&Value::Null)
            })
        }
        "_evidence_input" => raised_outcome(
            helpers::evidence_input(&py_str_value(c.value(a0, "kind")?), c.value(a1, "text")?),
            value_frame,
        ),
        "_utc_now" => {
            let secs = c
                .value(a0, "epoch_seconds")?
                .as_i64()
                .ok_or("epoch_seconds must be an integer")?;
            str_frame(helpers::utc_now(&FixedClock(secs)))
        }
        _ => return Ok(None),
    };
    Ok(Some(frame))
}
