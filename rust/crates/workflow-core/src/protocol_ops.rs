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
//! Slice P3 adds the optional `stdout`/`stderr` of a `called_process` spec: a string (text mode)
//! or `{"bytes": <Latin-1 string>}` (bytes mode); absent is `None`.

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::clock::FixedClock;
use crate::errors::{is_workflow_class, Attr};
use crate::exception_table::BUILTIN_EXCEPTION_CLASSES;
use crate::fingerprint_ops::Frame;
use crate::git::{Captured, GitError, SystemGit};
use crate::protocol_artifact as artifact;
use crate::protocol_catalogue::ARTIFACT_KIND_NAMES;
use crate::protocol_helpers::{self as helpers, ProtocolError, Raised};
use crate::protocol_lookup as lookup;
use crate::protocol_next as next;
use crate::protocol_verify as verify;
use crate::pure_state::review_counts::validate_review_round_counts;
use crate::pure_state_ops::{json_frame, outcome, str_frame, BadArgs, Call};
use crate::pyfmt::{py_path_str, py_str_value};
use crate::temp::SystemTempRoot;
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
pub(crate) fn protocol_error_view(e: &ProtocolError) -> Value {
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

/// A `CalledProcessError`'s `stdout`/`stderr` in a spec: absent or `null` (`None`, which the
/// readers treat as `""`), a string (text mode) or `{"bytes": <Latin-1 string>}` (bytes mode).
fn captured_of(spec: Option<&Value>) -> Result<Captured, BadArgs> {
    match spec {
        None | Some(Value::Null) => Ok(Captured::Text(String::new())),
        Some(Value::String(text)) => Ok(Captured::Text(text.clone())),
        Some(Value::Object(o)) => {
            let text = o
                .get("bytes")
                .and_then(Value::as_str)
                .ok_or("a bytes capture needs a bytes string")?;
            text.chars()
                .map(|c| u8::try_from(c as u32).map_err(|_| "a bytes capture is Latin-1".into()))
                .collect::<Result<Vec<u8>, BadArgs>>()
                .map(Captured::Bytes)
        }
        Some(_) => Err("a capture is null, a string or {\"bytes\": ...}".into()),
    }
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
            stdout: captured_of(cp.get("stdout"))?,
            stderr: captured_of(cp.get("stderr"))?,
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
        if e.is_called_process() {
            // Python's `setattr` would replace what the spec built; here an attribute is kept
            // aside, so both wrappers refuse alike (see the spec domain above).
            if let Some(name) = attrs
                .keys()
                .find(|n| ["returncode", "cmd", "output", "stdout", "stderr"].contains(&n.as_str()))
            {
                return Err(SpecError::Refused(format!(
                    "attribute {name} of a called_process is outside the exception-spec domain of the parity wrappers"
                )));
            }
        }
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
        _ => return call_p3(name, c),
    };
    Ok(Some(frame))
}

/// Slice P3's ops (`protocol_verify`, and `validate_review_round_counts` of `workflow_state`).
/// The wrappers pass `Path(repo_root)` for every `repo_root`; `op_verify`'s `args` is unused.
fn call_p3(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let git = SystemGit::default();
    let root_at = |i, key| c.string(i, key).map(py_path_str);
    let native = |r: Result<Value, Error>| raised_outcome(r.map_err(Raised::from), value_frame);
    let frame = match name {
        "read_state_and_config" => {
            let root = root_at(a0, "repo_root")?;
            raised_outcome(
                verify::read_state_and_config(Path::new(&root)),
                |(s, cfg)| json_frame(&Value::Array(vec![s, cfg.unwrap_or(Value::Null)])),
            )
        }
        "load_valid_state" => {
            let root = root_at(a0, "repo_root")?;
            raised_outcome(
                verify::load_valid_state(&git, Path::new(&root)),
                value_frame,
            )
        }
        "_check" => json_frame(&verify::check_value(
            c.value(a0, "check_id")?.clone(),
            c.value(a1, "status")?.clone(),
            c.value(a2, "detail")?.clone(),
        )),
        "_default_version_check" => {
            let root = root_at(a0, "repo_root")?;
            let config = c.value(a1, "config")?;
            let config = (!config.is_null()).then_some(config);
            native(verify::default_version_check(
                &git,
                Path::new(&root),
                config,
                c.value(a2, "checks")?,
            ))
        }
        "_refusal_detail" => match spec_arg!(c.value(a0, "exc")?) {
            None => str_frame("NoneType: None"),
            Some(exc) => str_frame(verify::refusal_detail(&exc)),
        },
        "_is_check_refusal" => {
            let exc = spec_arg!(c.value(a0, "exc")?);
            json_frame(&json!(exc.as_ref().is_some_and(verify::is_check_refusal)))
        }
        "_checkpoint_start_descendant" => {
            let root = root_at(a0, "repo_root")?;
            let starts = c.value(a3, "starts")?;
            if let Some(o) = starts.as_object() {
                if o.values().any(|v| !v.is_string() && !v.is_null()) {
                    return Err("starts maps checkpoint ids to str start commits".into());
                }
            }
            native(
                verify::checkpoint_start_descendant(
                    &git,
                    Path::new(&root),
                    c.string(a1, "commit")?,
                    c.value(a2, "checkpoint_id")?,
                    starts,
                )
                .map(Value::Bool),
            )
        }
        "prove_checkpoint_completions" => {
            let root = root_at(a1, "repo_root")?;
            native(
                verify::prove_checkpoint_completions(
                    &git,
                    c.value(a0, "work_item")?,
                    Path::new(&root),
                    c.string(a2, "base_commit")?,
                    c.get(a3, "only").unwrap_or(&Value::Null),
                )
                .map(|()| Value::Null),
            )
        }
        "validate_review_round_counts" => {
            outcome(validate_review_round_counts(c.value(a0, "state")?), |()| {
                json_frame(&Value::Null)
            })
        }
        "op_verify" => {
            let root = root_at(a0, "repo_root")?;
            native(verify::op_verify(&git, Path::new(&root)))
        }
        _ => return call_p4(name, c),
    };
    Ok(Some(frame))
}

/// Slice P4's ops (`protocol_artifact`): the five resolvers answer `path.as_posix()` (or `None`)
/// through the wrappers of `parity_wrappers.py`, `op_resolve_artifact` its result value and
/// `ARTIFACT_KINDS` its keys in the table's order. Any other name goes to slice P7's ops
/// (`protocol_record_ops`).
fn call_p4(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let git = SystemGit::default();
    let root_at = |i, key| c.string(i, key).map(py_path_str);
    let path_frame = |r: Result<Option<std::path::PathBuf>, Raised>| {
        raised_outcome(r, |p| match p {
            Some(p) => str_frame(artifact::py_path_str_of(&p)),
            None => json_frame(&Value::Null),
        })
    };
    let frame = match name {
        "_feedback_file" => {
            let file = c.string(a0, "name")?;
            let root = root_at(a1, "repo_root")?;
            path_frame(
                artifact::feedback_file(
                    file,
                    Path::new(&root),
                    c.value(a2, "work_item_id")?,
                    c.value(a3, "work_item")?,
                )
                .map(Some),
            )
        }
        "_review_bundle" | "_plan_review_inputs" | "_plan_document" | "_functional_checklist" => {
            let root = root_at(a0, "repo_root")?;
            let (id, item) = (c.value(a1, "work_item_id")?, c.value(a2, "work_item")?);
            let root = Path::new(&root);
            path_frame(match name {
                "_review_bundle" => artifact::review_bundle(root, id, item).map(Some),
                "_plan_review_inputs" => artifact::plan_review_inputs(root, id, item).map(Some),
                "_plan_document" => artifact::plan_document(root, id, item),
                _ => artifact::functional_checklist(root, id, item).map(Some),
            })
        }
        "op_resolve_artifact" => {
            let root = root_at(a0, "repo_root")?;
            raised_outcome(
                artifact::op_resolve_artifact(
                    &git,
                    Path::new(&root),
                    c.value(a2, "kind")?,
                    c.value(a1, "work_item")?,
                ),
                value_frame,
            )
        }
        "ARTIFACT_KINDS" => json_frame(&json!(ARTIFACT_KIND_NAMES)),
        _ => return call_p5a(name, c),
    };
    Ok(Some(frame))
}

/// An optional `str` argument (`null` or absent is `None`); any other type is outside the op's
/// domain.
fn opt_str<'a>(c: &Call<'a>, index: Option<usize>, name: &str) -> Result<Option<&'a str>, BadArgs> {
    match c.get(index, name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("argument {name} must be a string or null")),
    }
}

/// The JSON view of a `_match(...)` dict, as `py_call` writes it (the alternatives' tuples are
/// lists).
fn match_view(m: &next::Match) -> Value {
    json!({
        "reason": {"code": m.code, "text": m.text, "remedy": m.remedy},
        "alternatives": m.alternatives.iter().map(|(id, extra)| json!([id, extra])).collect::<Vec<_>>(),
        "arguments": m.arguments,
        "satisfied_by": m.satisfied_by,
        "action_id": m.action_id,
        "policy": m.policy,
    })
}

/// A string the shim keeps for the rest of its short life (an action id given by a case).
fn leak(s: &str) -> &'static str {
    Box::leak(s.to_owned().into_boxed_str())
}

/// One step of `p5a_context_call`: a condition call with a canned answer, or a `memo_value`
/// probe.
fn context_step(ctx: &mut next::Context, step: &Value) -> Result<Value, BadArgs> {
    let key = match step.get("key") {
        None | Some(Value::Null) => None,
        Some(Value::String(k)) => Some(k.clone()),
        Some(_) => return Err("a step key is a string or null".into()),
    };
    if let Some(function) = step.get("memo_value") {
        let function = function.as_str().ok_or("memo_value names a function")?;
        return Ok(json!({"memo_value": ctx.memo_value(function, key.as_deref())}));
    }
    ctx.row_id = match step.get("row") {
        Some(Value::Null) => None,
        Some(Value::String(r)) => Some(r.clone()),
        _ => return Err("a step row is a string or null".into()),
    };
    let function = step
        .get("function")
        .and_then(Value::as_str)
        .ok_or("a step names its function")?;
    let answer = step.get("answer").ok_or("a step has an answer")?;
    let canned: Result<Value, Error> = match answer.get("raise") {
        Some(spec) => match exception_of(spec) {
            Ok(Some(Raised::Native(e))) => Err(e),
            Ok(_) => return Err("a thunk raises a non-protocol exception".into()),
            Err(SpecError::Bad(m)) => return Err(m),
            Err(SpecError::Refused(m)) => return Err(m),
        },
        None => Ok(answer.get("value").ok_or("an answer has a value")?.clone()),
    };
    let ran = std::cell::Cell::new(0);
    let outcome = ctx.call(function, key.as_deref(), |_| {
        ran.set(ran.get() + 1);
        canned
    });
    let mut entry = match outcome {
        Ok(r) => json!({
            "ok": r.ok(),
            "value": r.value,
            "error": helpers::native_of_error(r.error.as_ref()),
            "kind": r.kind,
        }),
        Err(next::Stop::Refused { row_id, exc }) => json!({"refused": {
            "row_id": row_id,
            "native": helpers::native_of_error(Some(&exc)),
            "str": exc.message(),
        }}),
        Err(next::Stop::Raised(e)) => {
            json!({"raised": format!("{}: {}", e.class_name(), e.message())})
        }
    };
    entry["ran"] = json!(ran.get());
    Ok(entry)
}

/// The keyword arguments of `_match(...)` a case passes (`remedy`, `alternatives` as `[action_id,
/// extra]` pairs, `arguments`, `satisfied_by`, `action_id`, `policy`).
fn apply_match_kwargs(m: &mut next::Match, c: &Call) -> Result<(), BadArgs> {
    if let Some(remedy) = c.get(None, "remedy") {
        m.remedy = match remedy {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            _ => return Err("remedy is a string or null".into()),
        };
    }
    if let Some(alternatives) = c.get(None, "alternatives") {
        let list = alternatives.as_array().ok_or("alternatives is a list")?;
        m.alternatives = list
            .iter()
            .map(|pair| {
                let id = pair.get(0).and_then(Value::as_str);
                let extra = pair.get(1).and_then(Value::as_object);
                match (id, extra) {
                    (Some(id), Some(extra)) => Ok((leak(id), extra.clone())),
                    _ => Err("an alternative is [action_id, extra]".to_owned()),
                }
            })
            .collect::<Result<_, BadArgs>>()?;
    }
    match c.get(None, "arguments") {
        None | Some(Value::Null) => {}
        Some(Value::Object(a)) => m.arguments = a.clone(),
        Some(_) => return Err("arguments is a dict or null".into()),
    }
    if let Some(v) = c.get(None, "satisfied_by") {
        m.satisfied_by = v.clone();
    }
    match c.get(None, "action_id") {
        None | Some(Value::Null) => {}
        Some(Value::String(a)) => m.action_id = Some(leak(a)),
        Some(_) => return Err("action_id is a string or null".into()),
    }
    if let Some(policy) = c.get(None, "policy") {
        m.policy = (!policy.is_null()).then(|| policy.clone());
    }
    Ok(())
}

/// Slice P5a's ops (`protocol_next`, `protocol_rows_p5a`): `decide`, `op_next_action` and
/// `evaluate_catalogue` over the real seams; `_Context.call` and the `_Context` core accessors
/// over a context the case describes; `_CONDITION_FUNCTION_MODULES`; `_gate_blocked`.
fn call_p5a(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2, a3) = (Some(0), Some(1), Some(2), Some(3));
    let git = SystemGit::default();
    let temp = SystemTempRoot;
    let env = next::NextActionEnv::new(&git, &temp);
    let root_at = |i, key| c.string(i, key).map(py_path_str);
    let null = Value::Null;
    let frame = match name {
        "decide" => {
            let root = root_at(a0, "repo_root")?;
            raised_outcome(
                next::decide(
                    env,
                    Path::new(&root),
                    c.value(a1, "state")?,
                    c.get(a2, "work_item_id").unwrap_or(&null),
                    c.get(a3, "expect_state_identity").unwrap_or(&null),
                ),
                value_frame,
            )
        }
        "op_next_action" => {
            let root = root_at(a0, "repo_root")?;
            let work_item = opt_str(c, a1, "work_item")?.map_or(Value::Null, Value::from);
            let expect = opt_str(c, a2, "expect_state_identity")?.map_or(Value::Null, Value::from);
            raised_outcome(
                next::op_next_action(env, Path::new(&root), &work_item, &expect),
                value_frame,
            )
        }
        "evaluate_catalogue" => {
            let root = root_at(a0, "repo_root")?;
            let state = c.value(a1, "state")?;
            let id = opt_str(c, a2, "work_item_id")?;
            raised_outcome(
                next::evaluate_catalogue(env, Path::new(&root), state, id)
                    .map(|(decision, ctx)| json!({"decision": decision, "reached": ctx.reached}))
                    .map_err(Raised::from),
                value_frame,
            )
        }
        "_Context.call" => {
            let root = root_at(a0, "repo_root")?;
            let root = Path::new(&root);
            let state = c.value(a1, "state")?;
            let id = opt_str(c, a2, "work_item_id")?;
            let steps = c.value(a3, "steps")?.as_array().ok_or("steps is a list")?;
            match next::Context::new(env, root, state, id) {
                Err(e) => raised_outcome::<Value>(Err(e.into()), value_frame),
                Ok(mut ctx) => {
                    let mut out = Vec::new();
                    for step in steps {
                        out.push(context_step(&mut ctx, step)?);
                    }
                    json_frame(&json!({
                        "steps": out,
                        "reached": ctx.reached,
                        "in_call": ctx.in_call,
                        "row_id": ctx.row_id,
                    }))
                }
            }
        }
        "_Context.method" => {
            let root = root_at(a0, "repo_root")?;
            let root = Path::new(&root);
            let state = c.value(a1, "state")?;
            let id = opt_str(c, a2, "work_item_id")?;
            let method = c.string(a3, "method")?;
            let result = next::Context::new(env, root, state, id).and_then(|ctx| match method {
                "base_commit" => ctx.base_commit().map_err(Error::Workflow),
                "registry" => ctx.registry(),
                "regenerate_implementation_command" => ctx
                    .regenerate_implementation_command()
                    .map(Value::String)
                    .map_err(Error::Workflow),
                other => Err(Error::builtin(
                    "AttributeError",
                    format!("'_Context' object has no attribute '{other}'"),
                )),
            });
            raised_outcome(result.map_err(Raised::from), value_frame)
        }
        "_CONDITION_FUNCTION_MODULES" => {
            let mut out = Map::new();
            for (_, calls) in crate::protocol_catalogue::CONDITION_CALLS {
                for call in *calls {
                    if let Some(module) = next::condition_function_module(call.function) {
                        out.insert(call.function.to_owned(), json!(module));
                    }
                }
            }
            json_frame(&Value::Object(out))
        }
        "_decision" => {
            let id = c.string(a0, "work_item_id")?;
            let row = crate::protocol_lookup::row_meta(c.value(a1, "row_id")?)
                .map_err(|_| "row_id names a catalogue row".to_owned())?;
            let mut m = next::Match::new(c.string(a2, "code")?, "", None);
            m.text = c.string(None, "text").unwrap_or_default().to_owned();
            apply_match_kwargs(&mut m, c)?;
            let state = json!({"work_items": {id: {}}});
            let root = Path::new(".");
            match next::Context::new(env, root, &state, Some(id)) {
                Err(e) => return Err(e.message()),
                Ok(ctx) => outcome(next::decision(&ctx, row, &m), value_frame),
            }
        }
        "_gate_blocked" => {
            let gate = c.value(a0, "gate")?;
            match next::gate_blocked(gate) {
                Err(e) => raised_outcome::<Value>(Err(e.into()), value_frame),
                Ok(mut m) => {
                    apply_match_kwargs(&mut m, c)?;
                    json_frame(&match_view(&m))
                }
            }
        }
        _ => {
            return crate::protocol_reconcile::ops::call(name, c)?
                .map_or_else(|| crate::protocol_ops_p5b2::call(name, c), |f| Ok(Some(f)))?
                .map_or_else(|| crate::protocol_ops_p5d::call(name, c), |f| Ok(Some(f)))
        }
    };
    Ok(Some(frame))
}
