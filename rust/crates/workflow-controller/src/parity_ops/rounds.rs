//! Translate parity calls for review rounds and pull-request reports.

use super::{text, Args, BadRequest, Op, Outcome};
use crate::pynum::Num;
use crate::value::Value;
use crate::{pr_report, review_rounds};
use workflow_core::errors::WorkflowError;

/// Entry points for calls shared with the Python controller.
pub(super) const OPS: &[(&str, Op)] = &[
    ("review_rounds.stage_of", stage_of),
    ("review_rounds.record_key", record_key),
    ("review_rounds.counted_pre_state", counted_pre_state),
    ("review_rounds.stored_round", stored_round),
    ("review_rounds.current_round", current_round),
    ("review_rounds.cap_decision", cap_decision),
    ("review_rounds.split_rounds", split_rounds),
    ("review_rounds.effective_caps", effective_caps),
    ("review_rounds.split_cap_decision", split_cap_decision),
    ("review_rounds.functional_rounds", functional_rounds),
    ("review_rounds.last_functional_run", last_functional_run),
    ("pr_report.anchor_commit", anchor_commit),
    ("pr_report.raw_sha256", raw_sha256),
    ("pr_report.forge_block", forge_block),
    ("pr_report.input_document", input_document),
    ("pr_report.records_of", records_of),
    ("pr_report.selected_record", selected_record),
    ("pr_report.checks_state", checks_state),
    ("pr_report.names_ci_green", names_ci_green),
    ("pr_report.pending_checks", pending_checks),
    ("pr_report.is_unchanged", is_unchanged),
    ("pr_report.pending_text", pending_text),
];

fn optional_text(value: &Value) -> Option<&str> {
    if let Value::Str(s) = value {
        Some(s)
    } else {
        None
    }
}

fn str_value(value: &str) -> Value {
    Value::Str(value.to_owned())
}

fn list(value: &Value) -> Result<&[Value], BadRequest> {
    match value {
        Value::List(items) => Ok(items),
        _ => Err(BadRequest("expected a list".into())),
    }
}

fn pair(value: &Value) -> Result<(&Value, &Value), BadRequest> {
    match list(value)? {
        [first, second] => Ok((first, second)),
        _ => Err(BadRequest("expected a list of two values".into())),
    }
}

fn number(value: &Value) -> Result<Num, BadRequest> {
    Num::from_value(value).ok_or_else(|| BadRequest("expected a number".into()))
}

fn integer(value: &Value) -> Result<i64, BadRequest> {
    if let Value::Int(n) = value {
        if let Ok(n) = n.parse() {
            return Ok(n);
        }
    }
    Err(BadRequest("expected a signed 64-bit integer".into()))
}

fn optional_integer(value: &Value) -> Result<Option<i64>, BadRequest> {
    match value {
        Value::None => Ok(None),
        _ => integer(value).map(Some),
    }
}

fn boolean(value: &Value) -> Result<bool, BadRequest> {
    match value {
        Value::Bool(value) => Ok(*value),
        _ => Err(BadRequest("expected a bool".into())),
    }
}

fn exception(error: WorkflowError) -> Outcome {
    Outcome::Exception {
        class: error.class().to_owned(),
        message: error.message().to_owned(),
    }
}

fn stage_of(args: &Args) -> Result<Outcome, BadRequest> {
    let action_id = optional_text(args.required(0, "action_id")?);
    Ok(Outcome::Value(str_value(review_rounds::stage_of(
        action_id,
    ))))
}

fn record_key(args: &Args) -> Result<Outcome, BadRequest> {
    let record = args.required(0, "record")?;
    Ok(match review_rounds::record_key(record) {
        Ok((created_at, decided_ns, job_id)) => Outcome::Value(Value::List(vec![
            Value::Str(created_at),
            Value::from(decided_ns),
            Value::Str(job_id),
        ])),
        Err(error) => exception(error),
    })
}

fn counted_pre_state(args: &Args) -> Result<Outcome, BadRequest> {
    let record = args.required(0, "record")?;
    let target_repo = args.required(1, "target_repo")?;
    let work_item_id = args.required(2, "work_item_id")?;
    let pre_state = review_rounds::counted_pre_state(record, target_repo, work_item_id);
    Ok(Outcome::Value(pre_state.cloned().unwrap_or(Value::None)))
}

fn stored_round(args: &Args) -> Result<Outcome, BadRequest> {
    let snapshot = args.required(0, "snapshot")?;
    let stage = text(args.required(1, "stage")?)?;
    Ok(Outcome::Value(
        review_rounds::stored_round(snapshot, stage)
            .cloned()
            .unwrap_or(Value::None),
    ))
}

fn current_round(args: &Args) -> Result<Outcome, BadRequest> {
    let snapshot = args.required(0, "snapshot")?;
    let stage = text(args.required(1, "stage")?)?;
    let records = list(args.required(2, "records")?)?;
    let target_repo = args.required(3, "target_repo")?;
    let work_item_id = args.required(4, "work_item_id")?;
    Ok(
        match review_rounds::current_round(snapshot, stage, records, target_repo, work_item_id) {
            Ok((round, source)) => Outcome::Value(Value::List(vec![round, str_value(source)])),
            Err(error) => exception(error),
        },
    )
}

fn cap_decision(args: &Args) -> Result<Outcome, BadRequest> {
    let action_id = optional_text(args.required(0, "action_id")?).unwrap_or_default();
    let round_number = number(args.required(1, "round_number")?)?;
    let cap = number(args.required(2, "cap")?)?;
    Ok(Outcome::Value(Value::Bool(review_rounds::cap_decision(
        action_id,
        &round_number,
        &cap,
    ))))
}

fn split_rounds(args: &Args) -> Result<Outcome, BadRequest> {
    let snapshot = args.required(0, "snapshot")?;
    let stage = text(args.required(1, "stage")?)?;
    Ok(Outcome::Value(
        review_rounds::split_rounds(snapshot, stage).map_or(Value::None, |rounds| {
            Value::List(vec![
                Value::from(rounds.local),
                Value::from(rounds.external),
            ])
        }),
    ))
}

fn effective_caps(args: &Args) -> Result<Outcome, BadRequest> {
    let local = optional_integer(args.required(0, "local")?)?;
    let external = optional_integer(args.required(1, "external")?)?;
    let deprecated = integer(args.required(2, "deprecated")?)?;
    let deprecated_given = boolean(args.required(3, "deprecated_given")?)?;
    let caps = review_rounds::effective_caps(local, external, deprecated, deprecated_given);
    Ok(Outcome::Value(Value::List(vec![
        Value::int(caps.local),
        Value::int(caps.external),
    ])))
}

fn split_cap_decision(args: &Args) -> Result<Outcome, BadRequest> {
    let action_id = optional_text(args.required(0, "action_id")?).unwrap_or_default();
    let (local, external) = pair(args.required(1, "rounds")?)?;
    let rounds = review_rounds::SplitRounds {
        local: number(local)?,
        external: number(external)?,
    };
    let (local, external) = pair(args.required(2, "caps")?)?;
    let caps = review_rounds::RoundCaps {
        local: integer(local)?,
        external: integer(external)?,
    };
    Ok(Outcome::Value(
        review_rounds::split_cap_decision(action_id, &rounds, &caps).map_or(Value::None, str_value),
    ))
}

fn functional_rounds(args: &Args) -> Result<Outcome, BadRequest> {
    let records = list(args.required(0, "records")?)?;
    let target_repo = args.required(1, "target_repo")?;
    let work_item_id = args.required(2, "work_item_id")?;
    let count = review_rounds::functional_rounds(records, target_repo, work_item_id);
    Ok(Outcome::Value(Value::Int(count.to_string())))
}

fn last_functional_run(args: &Args) -> Result<Outcome, BadRequest> {
    let records = list(args.required(0, "records")?)?;
    let target_repo = args.required(1, "target_repo")?;
    let work_item_id = args.required(2, "work_item_id")?;
    Ok(
        match review_rounds::last_functional_run(records, target_repo, work_item_id) {
            Ok(record) => Outcome::Value(record.cloned().unwrap_or(Value::None)),
            Err(error) => exception(error),
        },
    )
}

fn anchor_commit(args: &Args) -> Result<Outcome, BadRequest> {
    let item = args.required(0, "work_item")?;
    Ok(
        match pr_report::anchor_commit(
            item.get("technical_approval"),
            item.get("reviewed_implementation_head"),
        ) {
            Ok(commit) => Outcome::Value(commit.map_or(Value::None, Value::Str)),
            Err(error) => exception(error),
        },
    )
}

fn raw_sha256(args: &Args) -> Result<Outcome, BadRequest> {
    let raw = text(args.required(0, "raw")?)?;
    Ok(Outcome::Value(Value::Str(pr_report::raw_sha256(raw))))
}

fn forge_block(args: &Args) -> Result<Outcome, BadRequest> {
    let repository = text(args.required(0, "repository")?)?;
    let queried_commit = text(args.required(1, "queried_commit")?)?;
    let raw = text(args.required(2, "raw")?)?;
    let fetched_at = text(args.required(3, "fetched_at")?)?;
    let version = text(args.required(4, "version")?)?;
    Ok(Outcome::Value(pr_report::forge_block(
        repository,
        queried_commit,
        raw,
        fetched_at,
        version,
    )))
}

fn input_document(args: &Args) -> Result<Outcome, BadRequest> {
    let block = args.required(0, "block")?;
    let run_ref = text(args.required(1, "run_ref")?)?;
    Ok(Outcome::Value(pr_report::input_document(block, run_ref)))
}

fn records_of(args: &Args) -> Result<Outcome, BadRequest> {
    let raw = match args.required(0, "raw")? {
        Value::Str(raw) => raw,
        _ => return Ok(Outcome::Value(Value::None)),
    };
    let records = pr_report::records_of(raw).map_err(|error| BadRequest(error.to_string()))?;
    Ok(Outcome::Value(records.map_or(Value::None, Value::List)))
}

fn selected_record(args: &Args) -> Result<Outcome, BadRequest> {
    let records = list(args.required(0, "records")?)?;
    Ok(Outcome::Value(
        pr_report::selected_record(records)
            .cloned()
            .unwrap_or(Value::None),
    ))
}

fn checks_state(args: &Args) -> Result<Outcome, BadRequest> {
    let rollup = args.required(0, "rollup")?;
    Ok(match pr_report::checks_state(rollup) {
        Ok(state) => Outcome::Value(state.map_or(Value::None, str_value)),
        Err(error) => exception(error),
    })
}

fn names_ci_green(args: &Args) -> Result<Outcome, BadRequest> {
    let reason = optional_text(args.required(0, "reason_text")?);
    Ok(Outcome::Value(Value::Bool(pr_report::names_ci_green(
        reason,
    ))))
}

fn pending_checks(args: &Args) -> Result<Outcome, BadRequest> {
    let raw = text(args.required(0, "raw")?)?;
    let row = optional_text(args.required(1, "row")?);
    let reason = text(args.required(2, "reason_text")?)?;
    let wait = pr_report::pending_checks(raw, row, reason).map_err(BadRequest)?;
    Ok(Outcome::Value(Value::Dict(vec![
        ("applies".into(), Value::Bool(wait.applies)),
        ("empty".into(), Value::Bool(wait.empty)),
    ])))
}

fn is_unchanged(args: &Args) -> Result<Outcome, BadRequest> {
    let raw = text(args.required(0, "raw")?)?;
    let reported = optional_text(args.required(1, "last_reported_sha")?);
    Ok(Outcome::Value(Value::Bool(pr_report::is_unchanged(
        raw, reported,
    ))))
}

fn pending_text(args: &Args) -> Result<Outcome, BadRequest> {
    let wait = args.required(0, "wait")?;
    let applies = wait
        .get("applies")
        .ok_or_else(|| BadRequest("wait is missing applies".into()))?;
    let wait = pr_report::Wait {
        applies: boolean(applies)?,
        empty: boolean(wait.get("empty").unwrap_or(&Value::Bool(false)))?,
    };
    let deadline_note = args.optional(1, "deadline_note").map(text).transpose()?;
    Ok(Outcome::Value(Value::Str(pr_report::pending_text(
        wait,
        deadline_note.unwrap_or_default(),
    ))))
}
