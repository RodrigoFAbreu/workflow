//! Usage figures and price calculations for controller jobs.

use std::{cmp::Ordering, path::Path, sync::LazyLock};

use workflow_core::{
    errors::WorkflowError,
    pyfmt::os::{py_normalize, read_text},
};

use crate::{
    harness::{HarnessAdapter, CLAUDE_CODE, CODEX},
    pynum::{self, Num},
    value::{self, Value},
    version::read_text_exception,
    worker_stream::session_telemetry,
};

/// The version of the usage record format.
pub const RECORD_VERSION: i64 = 1;
/// A figure supplied by the harness.
pub const REPORTED: &str = "reported";
/// A figure calculated from other figures.
pub const DERIVED: &str = "derived";
/// A figure that is unavailable.
pub const UNKNOWN: &str = "unknown";
/// The groups of token figures in a record.
pub const GROUPS: [&str; 5] = ["input", "cache_read", "cache_write", "output", "reasoning"];
const PRICED: [&str; 4] = ["input", "cache_read", "cache_write", "output"];

fn parse_prices(contents: &str) -> Result<Value, WorkflowError> {
    value::loads(contents)
        .map_err(|error| WorkflowError::builtin(error.class_name(), error.message()))
}

/// Reads a price table from a path.
pub fn load(path: &Path) -> Result<Value, WorkflowError> {
    let path = py_normalize(path);
    let contents = read_text(&path).map_err(|error| read_text_exception(&path, error))?;
    parse_prices(&contents)
}

static PRICES: LazyLock<Result<Value, WorkflowError>> =
    LazyLock::new(|| parse_prices(include_str!("prices.json")));

/// Returns the price table bundled with the controller.
pub fn prices() -> Result<&'static Value, WorkflowError> {
    PRICES.as_ref().map_err(Clone::clone)
}

/// The advisory usage record for one harness job.
#[derive(Clone, Debug)]
pub struct UsageRecord {
    adapter: &'static HarnessAdapter,
    model: Value,
    figures: [Value; GROUPS.len()],
    figure_source: &'static str,
    wall_ms: Value,
    turns: Value,
    cost: Value,
    cost_source: &'static str,
    price_table_version: Value,
    currency: Value,
    subagent_total_tokens: Value,
}

impl UsageRecord {
    /// Returns the record as an ordered dictionary.
    pub fn to_dict(&self) -> Value {
        let figures = GROUPS.into_iter().zip(&self.figures);
        let quality = figures.clone().map(|(group, value)| {
            let source = if matches!(value, Value::None) {
                UNKNOWN
            } else {
                self.figure_source
            };
            (group.into(), Value::Str(source.into()))
        });
        let mut data = vec![
            ("harness".into(), Value::Str(self.adapter.name.into())),
            ("provider".into(), Value::Str(self.adapter.family.into())),
            ("model".into(), self.model.clone()),
        ];
        data.extend(figures.map(|(group, value)| (group.into(), value.clone())));
        data.extend([
            ("quality".into(), Value::Dict(quality.collect())),
            ("wall_ms".into(), self.wall_ms.clone()),
            ("turns".into(), self.turns.clone()),
            ("cost".into(), self.cost.clone()),
            ("cost_source".into(), Value::Str(self.cost_source.into())),
            (
                "price_table_version".into(),
                self.price_table_version.clone(),
            ),
            ("currency".into(), self.currency.clone()),
            (
                "subagent_total_tokens".into(),
                self.subagent_total_tokens.clone(),
            ),
            ("version".into(), Value::int(RECORD_VERSION)),
        ]);
        Value::Dict(data)
    }
}

fn integer(value: &Value) -> Option<Num> {
    match value {
        Value::Int(n) if !n.starts_with('-') => Num::from_value(value),
        _ => None,
    }
}

fn number(value: &Value) -> Option<Num> {
    match value {
        Value::Int(_) | Value::Float(_) => Num::from_value(value),
        _ => None,
    }
}

fn integer_value(value: &Value) -> Value {
    integer(value).map_or(Value::None, Value::from)
}

fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn truth(value: &Value) -> bool {
    match value {
        Value::None => false,
        Value::Str(s) => !s.is_empty(),
        Value::List(items) => !items.is_empty(),
        Value::Dict(items) => !items.is_empty(),
        Value::Temporal(_) => true,
        _ => value != &Value::int(0),
    }
}

fn require_get(value: &Value) -> Result<(), WorkflowError> {
    if matches!(value, Value::Dict(_)) {
        Ok(())
    } else {
        Err(WorkflowError::builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'get'", value.type_name()),
        ))
    }
}

/// Calculates the cost of the four priced token groups.
pub fn cost_of(figures: &Value, model: &Value, table: &Value) -> Result<Value, WorkflowError> {
    cost_for(model, table, |group| {
        require_get(figures)?;
        Ok(get(figures, PRICED[group]))
    })
}

fn cost_for<'a>(
    model: &Value,
    table: &Value,
    count: impl Fn(usize) -> Result<&'a Value, WorkflowError>,
) -> Result<Value, WorkflowError> {
    if matches!(model, Value::None) {
        return Ok(Value::None);
    }
    require_get(table)?;
    let models = get(table, "models");
    let empty = Value::Dict(vec![]);
    let models = if truth(models) { models } else { &empty };
    require_get(models)?;
    let model = match model {
        Value::Str(name) => name,
        Value::Dict(_) | Value::List(_) => {
            let name = model.type_name();
            return Err(WorkflowError::builtin(
                "TypeError",
                format!("cannot use '{name}' as a dict key (unhashable type: '{name}')"),
            ));
        }
        _ => return Ok(Value::None),
    };
    let prices = get(models, model);
    if !matches!(prices, Value::Dict(_)) {
        return Ok(Value::None);
    }
    let mut total = Num::Float(0.0);
    for (index, group) in PRICED.into_iter().enumerate() {
        let (Some(count), Some(price)) = (integer(count(index)?), number(get(prices, group)))
        else {
            return Ok(Value::None);
        };
        total = total.add(&count.mul(&price)?)?;
    }
    Ok(total.round_ndigits(12).into())
}

fn table_facts(table: &Value) -> Result<(Value, Value), WorkflowError> {
    require_get(table)?;
    let version = integer_value(get(table, "version"));
    let currency = match get(table, "currency") {
        text @ Value::Str(_) => text.clone(),
        _ => Value::None,
    };
    Ok((version, currency))
}

fn unknown_record(
    adapter: &'static HarnessAdapter,
    model: &Value,
    table: &Value,
    wall_ms: &Value,
    subagent_total_tokens: Value,
) -> Result<UsageRecord, WorkflowError> {
    let (price_table_version, currency) = table_facts(table)?;
    Ok(UsageRecord {
        adapter,
        model: model.clone(),
        figures: std::array::from_fn(|_| Value::None),
        figure_source: UNKNOWN,
        wall_ms: wall_ms.clone(),
        turns: Value::None,
        cost: Value::None,
        cost_source: UNKNOWN,
        price_table_version,
        currency,
        subagent_total_tokens,
    })
}

fn sum_present<'a>(values: impl IntoIterator<Item = &'a Value>) -> Result<Value, WorkflowError> {
    let mut numbers = Vec::new();
    for value in values {
        let Some(number) = integer(value) else {
            return Ok(Value::None);
        };
        numbers.push(number);
    }
    if numbers.is_empty() {
        Ok(Value::None)
    } else {
        Ok(pynum::sum(&numbers)?.into())
    }
}

/// Sums reasoning token counts when every result reports one.
pub fn reasoning_tokens(results: &[Value]) -> Result<Value, WorkflowError> {
    sum_reasoning(results.iter())
}

fn sum_reasoning<'a>(events: impl IntoIterator<Item = &'a Value>) -> Result<Value, WorkflowError> {
    sum_present(events.into_iter().map(|event| {
        get(
            get(get(event, "usage"), "output_tokens_details"),
            "thinking_tokens",
        )
    }))
}

/// Builds a Claude usage record from its result events.
pub fn from_claude_results(
    results: &[Value],
    model: &Value,
    table: &Value,
) -> Result<UsageRecord, WorkflowError> {
    let events: Vec<_> = results
        .iter()
        .filter(|event| matches!(event, Value::Dict(_)))
        .collect();
    let block = session_telemetry(events.iter().copied())?;
    let reasoning = sum_reasoning(events)?;
    from_claude_block(&block, &reasoning, model, &Value::None, table)
}

fn table_or_default(table: &Value) -> Result<&Value, WorkflowError> {
    if matches!(table, Value::None) {
        prices()
    } else {
        Ok(table)
    }
}

fn derived_cost_source(cost: &Value) -> &'static str {
    if matches!(cost, Value::None) {
        UNKNOWN
    } else {
        DERIVED
    }
}

/// Builds a Claude usage record from a telemetry block and a reasoning count.
pub fn from_claude_block(
    block: &Value,
    reasoning: &Value,
    model: &Value,
    wall_ms: &Value,
    table: &Value,
) -> Result<UsageRecord, WorkflowError> {
    let table = table_or_default(table)?;
    if !matches!(block, Value::Dict(_)) {
        return unknown_record(&CLAUDE_CODE, model, table, wall_ms, Value::None);
    }
    let tokens = get(block, "tokens");
    if truth(tokens) {
        require_get(tokens)?;
    }
    let model = match (model, get(block, "models")) {
        (Value::None, Value::Dict(models)) if models.len() == 1 => Value::Str(models[0].0.clone()),
        _ => model.clone(),
    };
    let figures = [
        get(tokens, "input"),
        get(tokens, "cache_read"),
        get(tokens, "cache_creation"),
        get(tokens, "output"),
        reasoning,
    ]
    .map(integer_value);
    let (cost, cost_source) = if let Some(reported) = number(get(block, "cost_usd")) {
        (Num::Float(reported.to_f64()?).into(), REPORTED)
    } else {
        let cost = cost_for(&model, table, |index| Ok(&figures[index]))?;
        let source = derived_cost_source(&cost);
        (cost, source)
    };
    let (price_table_version, currency) = table_facts(table)?;
    let wall = get(block, "duration_ms");
    Ok(UsageRecord {
        adapter: &CLAUDE_CODE,
        model,
        figures,
        figure_source: REPORTED,
        wall_ms: integer(wall)
            .or_else(|| integer(wall_ms))
            .map_or(Value::None, Value::from),
        turns: integer_value(get(block, "turns")),
        cost,
        cost_source,
        price_table_version,
        currency,
        subagent_total_tokens: Value::None,
    })
}

/// Extracts subagent status and the final token usage from one rollout.
pub fn parse_rollout(events: &[Value]) -> Value {
    let mut subagent = false;
    let mut usage = Value::None;
    for event in events {
        let Some(payload @ Value::Dict(_)) = event.get("payload") else {
            continue;
        };
        if matches!(event.get("type"), Some(Value::Str(kind)) if kind == "session_meta") {
            let spawn = get(get(payload, "source"), "subagent");
            subagent = truth(get(spawn, "thread_spawn"));
        } else if matches!(payload.get("type"), Some(Value::Str(kind)) if kind == "token_count") {
            if let block @ Value::Dict(_) = get(get(payload, "info"), "total_token_usage") {
                usage = block.clone();
            }
        }
    }
    Value::Dict(vec![
        ("subagent".into(), Value::Bool(subagent)),
        ("usage".into(), usage),
    ])
}

/// Builds a Codex usage record from the parsed root and subagent rollouts.
pub fn from_codex_rollouts(
    rollouts: &[Value],
    model: &Value,
    wall_ms: &Value,
    table: &Value,
) -> Result<UsageRecord, WorkflowError> {
    let table = table_or_default(table)?;
    let mut roots = Vec::new();
    let mut sub_totals = Vec::new();
    for rollout in rollouts {
        let usage = get(rollout, "usage");
        if truth(get(rollout, "subagent")) {
            let total = get(usage, "total_tokens");
            if integer(total).is_some() {
                sub_totals.push(total);
            }
        } else if matches!(usage, Value::Dict(_)) {
            roots.push(usage);
        }
    }
    let subagent_total_tokens = sum_present(sub_totals)?;
    if roots.is_empty() {
        return unknown_record(&CODEX, model, table, wall_ms, subagent_total_tokens);
    }
    let sum = |key| sum_present(roots.iter().map(|root| get(root, key)));
    let raw_in = sum("input_tokens")?;
    let cached = sum("cached_input_tokens")?;
    let written = sum("cache_write_input_tokens")?;
    let output = sum("output_tokens")?;
    let reasoning = sum("reasoning_output_tokens")?;
    let pure_input = match (integer(&raw_in), integer(&cached), &written) {
        (Some(input), Some(cache), Value::Int(n))
            if n == "0"
                && roots.iter().all(|root| {
                    let input = get(root, "input_tokens");
                    let cached = get(root, "cached_input_tokens");
                    match (integer(cached), integer(input)) {
                        (Some(cached), Some(input)) => {
                            cached.compare(&input) != Some(Ordering::Greater)
                        }
                        _ => false,
                    }
                }) =>
        {
            input.add(&cache.mul(&Num::from(-1))?)?.into()
        }
        _ => Value::None,
    };
    let figures = [pure_input, cached, written, output, reasoning];
    let cost = cost_for(model, table, |index| Ok(&figures[index]))?;
    let cost_source = derived_cost_source(&cost);
    let (price_table_version, currency) = table_facts(table)?;
    Ok(UsageRecord {
        adapter: &CODEX,
        model: model.clone(),
        figures,
        figure_source: DERIVED,
        wall_ms: integer_value(wall_ms),
        turns: Value::None,
        cost,
        cost_source,
        price_table_version,
        currency,
        subagent_total_tokens,
    })
}
