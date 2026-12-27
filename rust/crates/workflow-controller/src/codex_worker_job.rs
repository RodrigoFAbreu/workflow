//! Port of `controller/codex_worker_job.py`: what the job's record keeps of a Codex worker's run.

use std::cmp::Ordering;
use std::path::Path;

use workflow_core::errors::WorkflowError;

use crate::pynum::Num;
use crate::review::OnSpawn;
use crate::routing::ResolvedRoute;
use crate::usage::WEEKLY;
use crate::usage_record::{from_codex_rollouts, UsageRecord};
use crate::value::Value;
use crate::worker::WorkerResult;

/// What a launch of Codex gets, and no more: the options that only Claude has are not here.
pub struct LaunchOptions<'a> {
    pub runtime_root: &'a Path,
    pub job_id: &'a str,
    /// The operator's Codex home, for the credential.
    pub operator_home: &'a Path,
    /// The clone.
    pub cwd: &'a Path,
    /// In seconds; `None` waits as long as it takes.
    pub timeout: Option<f64>,
    pub on_spawn: OnSpawn<'a>,
    /// The model and the effort of the route, as routed.
    pub route: &'a ResolvedRoute,
    /// For the implementer: the guard leaves out the Workflow's own folder in `.git`.
    pub workflow_metadata: bool,
}

/// The texts of the job's two stream files: standard output and standard error, as Codex wrote them.
pub fn stream_texts(result: &WorkerResult) -> (&str, &str) {
    (&result.stdout, &result.stderr)
}

/// The usage record of a run, from the session files that the launcher read; every figure is unknown when
/// there are none.
pub fn usage_record(
    result: &WorkerResult,
    route: &ResolvedRoute,
) -> Result<UsageRecord, WorkflowError> {
    let diagnosis = result.stream_diagnosis.as_ref();
    let rollouts = diagnosis.and_then(|diagnosis| diagnosis.get("usage_rollouts"));
    let rollouts: &[Value] = match rollouts {
        Some(Value::List(rollouts)) => rollouts,
        _ => &[],
    };
    let model = route.model.clone().map_or(Value::None, Value::Str);
    from_codex_rollouts(rollouts, &model, result.field("duration_ms"), &Value::None)
}

/// The limit that a run met, as the usage windows show it: a window at 100 percent or more whose end is
/// known. Of several the one that ends last counts, and the weekly one of two that end together. The type
/// of the limit is not known, because the windows do not have it.
pub fn limit_fact(readings: &[Value]) -> Option<Value> {
    let field = |reading: &'_ Value, key: &str| reading.get(key).cloned().unwrap_or(Value::None);
    let mut best: Option<(Num, bool, &Value)> = None;
    for reading in readings {
        let number = |key: &str| finite(reading.get(key)?);
        let (Some(percent), Some(resets_at)) = (number("percent"), number("resets_at")) else {
            continue;
        };
        if percent.compare(&Num::from(100)).is_none_or(Ordering::is_lt) {
            continue;
        }
        let is_weekly = matches!(reading.get("window"), Some(Value::Str(name)) if name == WEEKLY);
        let is_later = best.as_ref().is_none_or(|(known, weekly, _)| {
            let order = resets_at.compare(known);
            order.is_some_and(|order| order.then(is_weekly.cmp(weekly)).is_gt())
        });
        if is_later {
            best = Some((resets_at, is_weekly, reading));
        }
    }
    let (_, _, reading) = best?;
    Some(Value::Dict(vec![
        ("resets_at".to_owned(), field(reading, "resets_at")),
        ("window".to_owned(), field(reading, "window")),
        ("rate_limit_type".to_owned(), Value::None),
    ]))
}

/// The number, unless it is a `bool`, infinite or not a number.
fn finite(value: &Value) -> Option<Num> {
    match value {
        Value::Int(_) => Num::from_value(value),
        Value::Float(number) if number.is_finite() => Num::from_value(value),
        _ => None,
    }
}
