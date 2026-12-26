use std::{cmp::Ordering, collections::BTreeMap};

use workflow_core::errors::WorkflowError;

use crate::{pynum::Num, value::Value};

/// The version of the session telemetry format.
pub const TELEMETRY_VERSION: i64 = 1;
/// No results were available for the session.
pub const PROBLEM_NO_RESULT: &str = "no_result";
/// A result omitted a telemetry field.
pub const PROBLEM_MISSING_FIELD: &str = "missing_field";
/// A result supplied an invalid telemetry field.
pub const PROBLEM_INVALID_FIELD: &str = "invalid_field";
/// A result reported usage without advancing the cumulative figures.
pub const PROBLEM_CUMULATIVE_NOT_ADVANCED: &str = "cumulative_not_advanced";

const USAGE_TOKENS: [(&str, &str); 4] = [
    ("input_tokens", "input"),
    ("output_tokens", "output"),
    ("cache_creation_input_tokens", "cache_creation"),
    ("cache_read_input_tokens", "cache_read"),
];

const MODEL_FIELDS: [(&str, &str); 5] = [
    ("inputTokens", "input"),
    ("outputTokens", "output"),
    ("cacheCreationInputTokens", "cache_creation"),
    ("cacheReadInputTokens", "cache_read"),
    ("costUSD", "cost_usd"),
];

fn finite_number(value: Option<&Value>) -> Result<Option<Num>, WorkflowError> {
    let Some(value @ (Value::Int(_) | Value::Float(_))) = value else {
        return Ok(None);
    };
    let number = Num::from_value(value);
    match number {
        Some(number) if number.is_finite()? => Ok(Some(number)),
        _ => Ok(None),
    }
}

fn result_index(index: usize) -> Value {
    Num::Int(index.to_string()).into()
}

fn problem(kind: &str, field: Option<&str>, index: Option<usize>) -> Value {
    let mut entry = vec![("kind".into(), Value::Str(kind.into()))];
    if let Some(field) = field {
        entry.push(("field".into(), Value::Str(field.into())));
    }
    if let Some(index) = index {
        entry.push(("result_index".into(), result_index(index)));
    }
    Value::Dict(entry)
}

fn field_problem(value: Option<&Value>, field: &str, index: usize) -> Value {
    let kind = if value.is_none() {
        PROBLEM_MISSING_FIELD
    } else {
        PROBLEM_INVALID_FIELD
    };
    problem(kind, Some(field), Some(index))
}

#[derive(Clone, Copy)]
enum Reduce {
    Sum,
    Max,
}

struct Figure {
    field: String,
    reduce: Reduce,
    value: Option<Num>,
    valid: bool,
}

impl Figure {
    fn new(field: impl Into<String>, reduce: Reduce) -> Self {
        Self {
            field: field.into(),
            reduce,
            value: None,
            valid: true,
        }
    }

    fn add(
        &mut self,
        value: Option<&Value>,
        index: usize,
        problems: &mut Vec<Value>,
    ) -> Result<(), WorkflowError> {
        let Some(number) = finite_number(value)? else {
            problems.push(field_problem(value, &self.field, index));
            self.valid = false;
            return Ok(());
        };
        self.value = Some(match self.value.take() {
            None => number,
            Some(previous) => match self.reduce {
                Reduce::Sum => previous.add(&number)?,
                Reduce::Max if number.compare(&previous) == Some(Ordering::Greater) => number,
                Reduce::Max => previous,
            },
        });
        Ok(())
    }

    fn finish(self) -> Value {
        self.value
            .filter(|_| self.valid)
            .map_or(Value::None, Value::from)
    }
}

struct ProjectionValue<'a>(&'a Value);

impl PartialEq for ProjectionValue<'_> {
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (self.0, other.0);
        // Python compares container members by identity before comparing by value.
        std::ptr::eq(a, b)
            || match (a, b) {
                (Value::List(a), Value::List(b)) => {
                    a.len() == b.len()
                        && a.iter()
                            .zip(b)
                            .all(|(a, b)| ProjectionValue(a) == ProjectionValue(b))
                }
                (Value::Dict(items), Value::Dict(other)) => {
                    items.len() == other.len()
                        && items.iter().all(|(key, value)| {
                            b.get(key).is_some_and(|other| {
                                ProjectionValue(value) == ProjectionValue(other)
                            })
                        })
                }
                _ => a == b,
            }
    }
}

#[derive(PartialEq)]
struct CumulativeProjection<'a> {
    cost: ProjectionValue<'a>,
    api: ProjectionValue<'a>,
    models: Option<BTreeMap<&'a str, [Option<ProjectionValue<'a>>; MODEL_FIELDS.len()]>>,
}

fn cumulative_projection(event: &Value) -> CumulativeProjection<'_> {
    let models = if let Some(Value::Dict(usage)) = event.get("modelUsage") {
        Some(
            usage
                .iter()
                .map(|(model, fields)| {
                    (
                        model.as_str(),
                        MODEL_FIELDS.map(|(name, _)| fields.get(name).map(ProjectionValue)),
                    )
                })
                .collect(),
        )
    } else {
        None
    };
    CumulativeProjection {
        cost: ProjectionValue(event.get("total_cost_usd").unwrap_or(&Value::None)),
        api: ProjectionValue(event.get("duration_api_ms").unwrap_or(&Value::None)),
        models,
    }
}

fn usage_nonzero(event: &Value) -> Result<bool, WorkflowError> {
    if let Some(usage @ Value::Dict(_)) = event.get("usage") {
        for (name, _) in USAGE_TOKENS {
            if finite_number(usage.get(name))?
                .is_some_and(|number| number.compare(&Num::from(0)) != Some(Ordering::Equal))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Totals per-turn figures and keeps the maxima of cumulative figures.
pub fn session_telemetry<'a>(
    results: impl IntoIterator<Item = &'a Value>,
) -> Result<Value, WorkflowError> {
    let mut problems = Vec::new();
    let mut turns = Figure::new("num_turns", Reduce::Sum);
    let mut duration = Figure::new("duration_ms", Reduce::Sum);
    let mut api = Figure::new("duration_api_ms", Reduce::Max);
    let mut cost = Figure::new("total_cost_usd", Reduce::Max);
    let mut tokens =
        USAGE_TOKENS.map(|(name, _)| Figure::new(format!("usage.{name}"), Reduce::Sum));
    let mut models = BTreeMap::new();
    let mut models_valid = true;
    let mut previous = None;
    let mut count = 0;
    for (index, event) in results.into_iter().enumerate() {
        count = index + 1;
        for figure in [&mut turns, &mut duration, &mut api, &mut cost] {
            figure.add(event.get(&figure.field), index, &mut problems)?;
        }
        let usage = event.get("usage");
        if let Some(usage @ Value::Dict(_)) = usage {
            for ((name, _), figure) in USAGE_TOKENS.into_iter().zip(&mut tokens) {
                figure.add(usage.get(name), index, &mut problems)?;
            }
        } else {
            problems.push(field_problem(usage, "usage", index));
            for figure in &mut tokens {
                figure.valid = false;
            }
        }
        let model_usage = event.get("modelUsage");
        if let Some(Value::Dict(entries)) = model_usage {
            for (model, fields) in entries {
                let figures = models.entry(model.clone()).or_insert_with(|| {
                    MODEL_FIELDS.map(|(name, _)| {
                        Figure::new(format!("modelUsage.{model}.{name}"), Reduce::Max)
                    })
                });
                if !matches!(fields, Value::Dict(_)) {
                    problems.push(field_problem(
                        Some(fields),
                        &format!("modelUsage.{model}"),
                        index,
                    ));
                    for figure in figures {
                        figure.valid = false;
                    }
                    continue;
                }
                for ((name, _), figure) in MODEL_FIELDS.into_iter().zip(figures) {
                    figure.add(fields.get(name), index, &mut problems)?;
                }
            }
        } else {
            problems.push(field_problem(model_usage, "modelUsage", index));
            models_valid = false;
        }
        let projection = cumulative_projection(event);
        if let Some(previous) = previous {
            if usage_nonzero(event)? && projection == previous {
                problems.push(problem(PROBLEM_CUMULATIVE_NOT_ADVANCED, None, Some(index)));
            }
        }
        previous = Some(projection);
    }
    if count == 0 {
        problems.push(problem(PROBLEM_NO_RESULT, None, None));
    }
    let tokens = USAGE_TOKENS
        .into_iter()
        .zip(tokens)
        .map(|((_, key), figure)| (key.into(), figure.finish()));
    let models = if count > 0 && models_valid {
        Value::Dict(
            models
                .into_iter()
                .map(|(model, figures)| {
                    let values = MODEL_FIELDS
                        .into_iter()
                        .zip(figures)
                        .map(|((_, key), figure)| (key.into(), figure.finish()));
                    (model, Value::Dict(values.collect()))
                })
                .collect(),
        )
    } else {
        Value::None
    };
    Ok(Value::Dict(vec![
        ("version".into(), Value::int(TELEMETRY_VERSION)),
        ("results".into(), result_index(count)),
        ("turns".into(), turns.finish()),
        ("duration_ms".into(), duration.finish()),
        ("duration_api_ms".into(), api.finish()),
        ("cost_usd".into(), cost.finish()),
        ("tokens".into(), Value::Dict(tokens.collect())),
        ("models".into(), models),
        ("problems".into(), Value::List(problems)),
    ]))
}
