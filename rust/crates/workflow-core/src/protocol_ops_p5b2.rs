//! The parity-harness operations of step 6's slice P5b-2 (the `REVISING_PLAN` rows of
//! `next-action`, `crate::protocol_rows_p5b2`): `protocol.p5b2_*` ops of
//! `workflow-core-parity-shim`, reached from the end of `protocol_ops`'s chain. The Python wrappers
//! are the `p5b2_*` functions of `rust/parity/adapters/parity_wrappers.py`.
//!
//! - `p5b2_decide` and `p5b2_evaluate_catalogue`: `decide` and `evaluate_catalogue` (the decision
//!   and the `(row, function)` calls reached) over the real seams;
//! - `p5b2_row_steps`: one `_Context` over a sequence of steps `{"row", "call"}`, `call` one of
//!   `fb` (`ctx.fb()`), `round` (`_apply_plan_round(ctx)`) and `predicate` (the row's predicate),
//!   each answering its value, its `_ConditionRefused` or the exception it raised; then `reached`
//!   and the memo of the four functions the rows call. A binding result is
//!   `{ok, value, error, kind, binding, bundle_id}`: the two attributes the binding sets on its
//!   refusal, `"@unset"` where the exception carries none.
//!
//! `p5b2_row_steps` refuses a sequence outside its domain (`steps_domain`) with the wrapper's
//! `ValueError` before any step runs.
//!
//! Each op takes `setup_entries` (slice P5b-1's: bundle entries whose names are not UTF-8, created
//! before the call and removed after it).

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::errors::Attr;
use crate::fingerprint_ops::Frame;
use crate::git::SystemGit;
use crate::protocol_constants as k;
use crate::protocol_helpers::{native_of_error, Raised};
use crate::protocol_next::{self as next, CallResult, Context, Match, Stop};
use crate::protocol_rows::row_predicate;
use crate::protocol_rows_p5b2::apply_plan_round;
use crate::pure_state_ops::{json_frame, str_frame, BadArgs, Call};
use crate::pure_state_ops16::SetupEntries;
use crate::pyfmt::py_path_str;
use crate::temp::SystemTempRoot;
use crate::wferr::Error;

/// The functions whose memo `p5b2_row_steps` reports, in this order.
const MEMO_FUNCTIONS: &[&str] = &[
    k::_P,
    k::_PARSER,
    "assert_apply_plan_review_feedback",
    "assert_apply_review_feedback_binding",
];

/// The frame of a returned value, a `ProtocolError`'s view or the exception frame.
fn frame(r: Result<Value, Raised>) -> Frame {
    match r {
        Ok(Value::String(s)) => str_frame(s),
        Ok(v) => json_frame(&v),
        Err(Raised::Protocol(p)) => json_frame(&crate::protocol_ops::protocol_error_view(&p)),
        Err(Raised::Native(e)) => Frame {
            tag: "exception",
            payload: format!("{}: {}", e.class_name(), e.message()).into_bytes(),
        },
    }
}

fn opt_str<'a>(c: &Call<'a>, index: usize, name: &str) -> Result<Option<&'a str>, BadArgs> {
    match c.get(Some(index), name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("argument {name} must be a string or null")),
    }
}

/// `getattr(exc, name, "@unset")`.
fn attr_view(error: Option<&Error>, name: &str) -> Value {
    match error.and_then(|e| e.attr(name)) {
        None => Value::from("@unset"),
        Some(Attr::Str(s)) => Value::from(s.as_str()),
        Some(Attr::OptStr(s)) => s.as_deref().map_or(Value::Null, Value::from),
        Some(Attr::Json(v)) => v.clone(),
        Some(Attr::StrList(v)) => json!(v),
    }
}

fn binding_view(binding: Option<&CallResult>) -> Value {
    let Some(b) = binding else {
        return Value::Null;
    };
    json!({
        "ok": b.ok(),
        "value": b.value,
        "error": native_of_error(b.error.as_ref()),
        "kind": b.kind,
        "binding": attr_view(b.error.as_ref(), "binding"),
        "bundle_id": attr_view(b.error.as_ref(), "bundle_id"),
    })
}

/// `_match(...)` as `py_call` writes it (an alternative's tuple is a list).
fn match_view(m: &Match) -> Value {
    json!({
        "reason": {"code": m.code, "text": m.text, "remedy": m.remedy},
        "alternatives": m.alternatives.iter().map(|(id, extra)| json!([id, extra])).collect::<Vec<_>>(),
        "arguments": m.arguments,
        "satisfied_by": m.satisfied_by,
        "action_id": m.action_id,
        "policy": m.policy,
    })
}

/// The rows whose predicate a `p5b2_row_steps` step may name: the `REVISING_PLAN` chain and row 7.
const PREDICATE_ROWS: &[&str] = &["5", "6", "7", "7a", "8", "8a", "9"];

/// `p5b2_row_steps`'s domain, checked before any step runs (the wrapper's `_p5b2_steps_domain`):
/// the work item id a string or null; `steps` a list of objects with a `row` (a string or null)
/// and a `call` (`fb`, `round` or `predicate`); a predicate names a row of [`PREDICATE_ROWS`];
/// a `round` or a `predicate` needs a work item id. Outside it both sides raise the same
/// `ValueError` (the two would otherwise differ only in the text of their exception).
fn steps_domain(id: Option<&Value>, steps: Option<&Value>) -> Result<(), String> {
    let pre = "p5b2_row_steps domain:";
    let id_null = match id {
        None | Some(Value::Null) => true,
        Some(Value::String(_)) => false,
        Some(_) => return Err(format!("{pre} work_item_id is a string or null")),
    };
    let Some(Value::Array(steps)) = steps else {
        return Err(format!("{pre} steps is a list"));
    };
    for (n, step) in steps.iter().enumerate() {
        let Some(step) = step
            .as_object()
            .filter(|s| s.contains_key("row") && s.contains_key("call"))
        else {
            return Err(format!("{pre} step {n} is an object with a row and a call"));
        };
        let row = match &step["row"] {
            Value::Null => None,
            Value::String(r) => Some(r.as_str()),
            _ => return Err(format!("{pre} step {n}: row is a string or null")),
        };
        let call = match step["call"].as_str() {
            Some(call @ ("fb" | "round" | "predicate")) => call,
            _ => return Err(format!("{pre} step {n}: call is fb, round or predicate")),
        };
        if call == "predicate" && !row.is_some_and(|r| PREDICATE_ROWS.contains(&r)) {
            return Err(format!(
                "{pre} step {n}: a predicate names row 5, 6, 7, 7a, 8, 8a or 9"
            ));
        }
        if call != "fb" && id_null {
            return Err(format!(
                "{pre} step {n}: round and predicate need a work item id"
            ));
        }
    }
    Ok(())
}

/// One step of `p5b2_row_steps`.
fn step(ctx: &mut Context, step: &Value) -> Result<Value, BadArgs> {
    ctx.row_id = match step.get("row") {
        Some(Value::Null) => None,
        Some(Value::String(r)) => Some(r.clone()),
        _ => return Err("a step row is a string or null".into()),
    };
    let call = step
        .get("call")
        .and_then(Value::as_str)
        .ok_or("a step names its call")?;
    let outcome: Result<Value, Stop> = match call {
        "fb" => ctx.fb().map(|fb| json!({"fb": fb})),
        "round" => apply_plan_round(ctx).map(
            |o| json!({"fb": o.fb, "mode": o.mode, "binding": binding_view(o.binding.as_ref())}),
        ),
        "predicate" => {
            let row = ctx.row_id.clone().unwrap_or_default();
            match row_predicate(&row) {
                Err(e) => Err(Stop::Raised(e)),
                Ok(predicate) => predicate(ctx)
                    .map(|m| json!({"match": m.as_ref().map_or(Value::Null, match_view)})),
            }
        }
        _ => return Err("a step's call is fb, round or predicate".into()),
    };
    Ok(match outcome {
        Ok(v) => v,
        Err(Stop::Refused { row_id, exc }) => json!({"refused": {
            "row_id": row_id,
            "native": native_of_error(Some(&exc)),
            "str": exc.message(),
        }}),
        Err(Stop::Raised(e)) => json!({"raised": format!("{}: {}", e.class_name(), e.message())}),
    })
}

/// Run the op `protocol.<name>` of slice P5b-2; `Ok(None)` when `name` is not one of them.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    if !matches!(
        name,
        "p5b2_decide" | "p5b2_evaluate_catalogue" | "p5b2_row_steps"
    ) {
        return Ok(None);
    }
    let git = SystemGit::default();
    let temp = SystemTempRoot;
    let env = next::NextActionEnv::new(&git, &temp);
    let root = py_path_str(c.string(Some(0), "repo_root")?);
    let root = Path::new(&root);
    let state = c.value(Some(1), "state")?;
    let _entries = SetupEntries::create(c)?;
    let null = Value::Null;
    let out = match name {
        "p5b2_decide" => next::decide(
            env,
            root,
            state,
            c.get(Some(2), "work_item_id").unwrap_or(&null),
            c.get(Some(3), "expect_state_identity").unwrap_or(&null),
        ),
        "p5b2_evaluate_catalogue" => {
            next::evaluate_catalogue(env, root, state, opt_str(c, 2, "work_item_id")?)
                .map(|(decision, ctx)| json!({"decision": decision, "reached": ctx.reached}))
                .map_err(Raised::from)
        }
        _ => match steps_domain(c.get(Some(2), "work_item_id"), c.get(Some(3), "steps")) {
            Err(message) => Err(Raised::Native(Error::builtin("ValueError", message))),
            Ok(()) => {
                let id = opt_str(c, 2, "work_item_id")?;
                let steps = c
                    .value(Some(3), "steps")?
                    .as_array()
                    .ok_or("steps is a list")?;
                match Context::new(env, root, state, id) {
                    Err(e) => Err(Raised::from(e)),
                    Ok(mut ctx) => {
                        let mut out = Vec::new();
                        for s in steps {
                            out.push(step(&mut ctx, s)?);
                        }
                        let mut memo = Map::new();
                        for function in MEMO_FUNCTIONS {
                            memo.insert((*function).to_owned(), ctx.memo_value(function, None));
                        }
                        Ok(json!({"steps": out, "reached": ctx.reached, "memo": memo}))
                    }
                }
            }
        },
    };
    Ok(Some(frame(out)))
}
