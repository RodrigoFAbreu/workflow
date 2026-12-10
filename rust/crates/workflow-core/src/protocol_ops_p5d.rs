//! The parity-harness operations of step 6's slice P5d (the `"1"` external plan review, the
//! `"1"`/`"2.1"` external implementation review and `APPLYING_REVIEW_FEEDBACK` rows of
//! `next-action`, `crate::protocol_rows_p5d`): `protocol.p5d_*` ops of `workflow-core-parity-shim`,
//! reached from the end of `protocol_ops`'s chain, after slice P5b-2's. The Python wrappers are the
//! `p5d_*` functions of `rust/parity/adapters/parity_wrappers.py`.
//!
//! - `p5d_decide` and `p5d_evaluate_catalogue`: slice P5b-2's `p5b2_decide` and
//!   `p5b2_evaluate_catalogue` (the real seams, `setup_entries`), under this slice's names;
//! - `p5d_row_steps`: one `_Context` over a sequence of steps `{"row", "call", "stage"}`, `call`
//!   one of `fb`, `B` (`ctx.B(stage)`), `accepts` (`ctx.bundle_binding_accepts(stage)`), `plan_fb`
//!   and `impl_fb` (`_v1_plan_fb`, `_v1_implementation_fb`), `applied_revise`
//!   (`_v1_applied_revise` over the plan helper's pair at the stage `"plan"`, the implementation
//!   helper's at any other), `pinned` (`_v1_pinned`), `tgate` (`ctx.technical_gate()`, slice
//!   P5e's) and `predicate` (the row's predicate), each answering its value, its
//!   `_ConditionRefused` or the exception it raised; then `reached` and the memo of the functions
//!   the rows call (`compute_bundle_id` under each stage).
//!
//! `p5d_row_steps` refuses a sequence outside its domain (`steps_domain`) with the wrapper's
//! `ValueError` before any step runs.

use serde_json::{json, Map, Value};

use crate::fingerprint_ops::Frame;
use crate::git::SystemGit;
use crate::protocol_constants as k;
use crate::protocol_helpers::{native_of_error, Raised};
use crate::protocol_next::{self as next, CallResult, Context, Match, Stop};
use crate::protocol_rows::row_predicate;
use crate::protocol_rows_p5d::{v1_applied_revise, v1_implementation_fb, v1_pinned, v1_plan_fb};
use crate::protocol_rows_p5e::technical_gate;
use crate::pure_state_ops::{json_frame, str_frame, BadArgs, Call};
use crate::pure_state_ops16::SetupEntries;
use crate::pyfmt::py_path_str;
use crate::temp::SystemTempRoot;
use crate::wferr::Error;

/// The memo `p5d_row_steps` reports: `(label, function, key)`, in this order.
const MEMO: &[(&str, &str, Option<&str>)] = &[
    (k::_PARSER, k::_PARSER, None),
    ("compute_bundle_id:plan", k::_B, Some("plan")),
    (
        "compute_bundle_id:implementation",
        k::_B,
        Some("implementation"),
    ),
    (
        "assert_feedback_matches_bundle",
        "assert_feedback_matches_bundle",
        None,
    ),
    (
        "is_technical_review_block_pinned",
        "is_technical_review_block_pinned",
        None,
    ),
    (
        "plan_approval_gate_status",
        "plan_approval_gate_status",
        None,
    ),
    (
        "technical_approval_gate_status",
        "technical_approval_gate_status",
        None,
    ),
    (
        "assert_apply_review_feedback_binding",
        "assert_apply_review_feedback_binding",
        None,
    ),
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

/// `{ok, value, error, kind}` of a `_CallResult`.
fn result_view(r: &CallResult) -> Value {
    json!({
        "ok": r.ok(),
        "value": r.value,
        "error": native_of_error(r.error.as_ref()),
        "kind": r.kind,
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

/// `(fb, current)` as a list.
fn pair_view((fb, current): (Value, bool)) -> Value {
    json!({"fb": fb, "current": current})
}

/// The rows whose predicate a `p5d_row_steps` step may name: this slice's.
const PREDICATE_ROWS: &[&str] = &[
    "16a", "17", "18", "19", "20", "20a", "21", "30a", "31", "31a", "32", "33", "34", "35", "35a",
    "36",
];

/// The calls a `p5d_row_steps` step may make.
const CALLS: &[&str] = &[
    "fb",
    "B",
    "accepts",
    "plan_fb",
    "impl_fb",
    "applied_revise",
    "pinned",
    "tgate",
    "predicate",
];

/// `p5d_row_steps`'s domain, checked before any step runs (the wrapper's own check): the work item
/// id a string or null; `steps` a list of objects with a `row` (a string or null), a `call` of
/// [`CALLS`] and, when present, a string `stage`; a predicate names a row of [`PREDICATE_ROWS`].
/// Outside it both sides raise the same `ValueError` (a predicate of another slice's row would
/// otherwise run Python's predicate against the Rust registry's `NotImplementedError`).
fn steps_domain(id: Option<&Value>, steps: Option<&Value>) -> Result<(), String> {
    let pre = "p5d_row_steps domain:";
    match id {
        None | Some(Value::Null | Value::String(_)) => {}
        Some(_) => return Err(format!("{pre} work_item_id is a string or null")),
    }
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
        let Some(call) = step["call"].as_str().filter(|c| CALLS.contains(c)) else {
            return Err(format!(
                "{pre} step {n}: call is one of {}",
                CALLS.join(", ")
            ));
        };
        if !matches!(step.get("stage"), None | Some(Value::String(_))) {
            return Err(format!("{pre} step {n}: stage is a string"));
        }
        if call == "predicate" && !row.is_some_and(|r| PREDICATE_ROWS.contains(&r)) {
            return Err(format!(
                "{pre} step {n}: a predicate names a row of slice P5d"
            ));
        }
    }
    Ok(())
}

/// One step of `p5d_row_steps`.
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
    let stage = match step.get("stage") {
        None => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err("a step's stage is a string".into()),
    };
    let outcome: Result<Value, Stop> = match call {
        "fb" => ctx.fb().map(|fb| json!({"fb": fb})),
        "B" => ctx.bundle(stage).map(|r| json!({"B": result_view(&r)})),
        "accepts" => ctx
            .bundle_binding_accepts(stage)
            .map(|a| json!({"accepts": a})),
        "plan_fb" => v1_plan_fb(ctx).map(pair_view),
        "impl_fb" => v1_implementation_fb(ctx).map(pair_view),
        "applied_revise" => {
            let pair = if stage == "plan" {
                v1_plan_fb(ctx)
            } else {
                v1_implementation_fb(ctx)
            };
            pair.and_then(|(fb, current)| v1_applied_revise(&fb, current))
                .map(|a| json!({"applied_revise": a}))
        }
        "pinned" => v1_pinned(ctx).map(|p| json!({"pinned": p})),
        "tgate" => technical_gate(ctx).map(|g| json!({"tgate": g})),
        "predicate" => {
            let row = ctx.row_id.clone().unwrap_or_default();
            match row_predicate(&row) {
                Err(e) => Err(Stop::Raised(e)),
                Ok(predicate) => predicate(ctx)
                    .map(|m| json!({"match": m.as_ref().map_or(Value::Null, match_view)})),
            }
        }
        _ => return Err("a step's call is not one of p5d_row_steps'".into()),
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

/// Run the op `protocol.<name>` of slice P5d; `Ok(None)` when `name` is not one of them.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    match name {
        "p5d_decide" => return crate::protocol_ops_p5b2::call("p5b2_decide", c),
        "p5d_evaluate_catalogue" => {
            return crate::protocol_ops_p5b2::call("p5b2_evaluate_catalogue", c)
        }
        "p5d_row_steps" => {}
        _ => return Ok(None),
    }
    let git = SystemGit::default();
    let temp = SystemTempRoot;
    let env = next::NextActionEnv::new(&git, &temp);
    let root = py_path_str(c.string(Some(0), "repo_root")?);
    let root = std::path::Path::new(&root);
    let state = c.value(Some(1), "state")?;
    let _entries = SetupEntries::create(c)?;
    if let Err(message) = steps_domain(c.get(Some(2), "work_item_id"), c.get(Some(3), "steps")) {
        return Ok(Some(frame(Err(Raised::Native(Error::builtin(
            "ValueError",
            message,
        ))))));
    }
    let id = opt_str(c, 2, "work_item_id")?;
    let steps = c
        .value(Some(3), "steps")?
        .as_array()
        .ok_or("steps is a list")?;
    let out = match Context::new(env, root, state, id) {
        Err(e) => Err(Raised::from(e)),
        Ok(mut ctx) => {
            let mut out = Vec::new();
            for s in steps {
                out.push(step(&mut ctx, s)?);
            }
            let mut memo = Map::new();
            for (label, function, key) in MEMO {
                memo.insert((*label).to_owned(), ctx.memo_value(function, *key));
            }
            Ok(json!({"steps": out, "reached": ctx.reached, "memo": memo}))
        }
    };
    Ok(Some(frame(out)))
}
